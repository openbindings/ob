//! One run of a graph (OG-025 to OG-035).
use crate::{
    Cause, Count, Ending, Gives, Nest, Node, Outcome, Report, Stop, Supplier, Takes,
    places::{Comes, Needs, Places},
};
use futures_util::{
    FutureExt, StreamExt,
    future::{AbortHandle, Fuse, abortable, poll_fn},
    stream::FuturesUnordered,
};
use openbindings::JsonValue;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, VecDeque},
    ops::ControlFlow::{self, Break, Continue},
    pin::{Pin, pin},
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    task::Poll,
    time::Duration,
};
use tokio::{
    sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, watch},
    time::Instant,
};

/// How the host makes the call of a node whose supplier is a binding.
pub trait Calls {
    /// Calls what `node` names, once, with the values of `input`, and gives `give`
    /// each output value in order. A break ends the call: it gave more than it is
    /// known to give. A value that nobody takes any more is no break. `outer` is
    /// the node of the outermost graph that leads here. Dropping this cancels the
    /// call as far as possible, and never lets its input look closed. That can take
    /// a while: a host waits for it before it says that the run has ended.
    ///
    /// # Errors
    /// How the call ended, if not in success. With [`Stop::not_begun`] it does not
    /// count as a call, and with [`Cause::NotTaken`] it left a value unread.
    fn call(
        &self,
        node: &Node,
        outer: &str,
        input: &mut Input,
        give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> impl Future<Output = Result<(), Stop>>;
}

/// What a host tells of a call that is still open, and asks about it, from whichever
/// thread.
#[derive(Debug, Default)]
pub struct Tells {
    takes_no_more: AtomicBool,
    /// A notice from the receiver, distinct from a completed handoff.
    closed: AtomicBool,
    /// Values in the graph queue, excluding anything already handed to
    /// the host. A bridge must report its own known losses separately.
    waiting: AtomicUsize,
    /// Values handed to the host, including any awaiting its next handoff.
    /// A retry reuses these values without reading them from the graph again.
    forwarded: AtomicUsize,
    lost: Option<(usize, watch::Sender<Option<usize>>)>,
    did_nothing: AtomicBool,
    asked_again: AtomicBool,
    stopped: Arc<AtomicBool>,
    /// Orders the invoker thread's synchronous handoff against a run stop.
    handoff: Mutex<()>,
}
impl Tells {
    /// Whether the supplier may be asked once more, with another sign-in, after it
    /// refused the first one and did nothing. That is allowed once in a call, and not
    /// after its run has stopped (OG-033).
    pub fn may_ask_again(&self) -> bool {
        !self.asked_again.load(SeqCst) && !self.stopped.load(SeqCst)
    }
    /// Notes that the supplier is asked a second time, if it still may be. It is one
    /// call all the same.
    pub fn asks_again(&self) -> bool {
        let may = self.may_ask_again();
        if may {
            self.asked_again.store(true, SeqCst);
        }
        may
    }
    /// Begin the host's handoff to the actual invocation. A permitted
    /// second attempt cannot inherit the first attempt's completed input.
    pub fn begin_handoff(&self) -> bool {
        let _guard = self.handoff.lock().unwrap_or_else(PoisonError::into_inner);
        if self.stopped.load(SeqCst) {
            return false;
        }
        self.closed.store(false, SeqCst);
        self.takes_no_more.store(false, SeqCst);
        true
    }
    /// Commit a synchronous close to the invocation channel. No waiting for
    /// space, external work or calls back into this object in `close`.
    pub fn hand_off_end(&self, close: impl FnOnce()) -> bool {
        let _guard = self.handoff.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.may_close_input() {
            return false;
        }
        close();
        self.takes_no_more.store(true, SeqCst);
        true
    }
    /// The run has stopped, independently of any one attempt closing input.
    pub fn stopped(&self) -> bool {
        self.stopped.load(SeqCst)
    }
    fn settle_handoff(&self) {
        let _guard = self.handoff.lock().unwrap_or_else(PoisonError::into_inner);
    }
    /// Check immediately before forwarding the clean end of input. A stop can
    /// intervene while the host is still delivering the last value.
    pub fn may_close_input(&self) -> bool {
        !self.takes_no_more.load(SeqCst) && !self.stopped.load(SeqCst)
    }
    /// The call has said it takes no more input (OG-033). Keep it open
    /// for its final reply, but a waiting value already stops the run.
    pub fn takes_no_more(&self) {
        self.decline(None);
    }
    /// The invocation explicitly closed input after accepting this many
    /// values from the bridge. Include queued values it accepted even if
    /// the host cannot yet tell whether the supplier read them.
    pub fn takes_no_more_after(&self, accepted: usize) {
        self.decline(Some(accepted));
    }
    fn decline(&self, accepted: Option<usize>) {
        self.takes_no_more.store(true, SeqCst);
        self.closed.store(true, SeqCst);
        if (self.waiting.load(SeqCst) != 0
            || accepted.is_some_and(|n| self.forwarded.load(SeqCst) > n))
            && let Some((at, lost)) = &self.lost
            && !self.stopped.swap(true, SeqCst)
        {
            lost.send_replace(Some(*at));
        }
    }
    /// The call was cut off, and it is sure that nothing was done and that nothing will
    /// be (OG-035). What only opened the way for it can still be closing.
    pub fn did_nothing(&self) {
        self.did_nothing.store(true, SeqCst);
    }
}

/// Dispatch and the final check for unread input still wait for each edge to
/// end. An already running receiver can learn sooner that its sole producer
/// has succeeded and has finished forwarding all of its output.
#[derive(Default)]
struct Incoming {
    /// The binding is known to take one value and to use it (OG-030).
    unary: bool,
    tells: Arc<Tells>,
    open: Cell<usize>,
    multiple: Cell<bool>,
    produced: Cell<bool>,
    ready: Notify,
}
impl Incoming {
    fn add(&self) {
        if self.open.get() > 0 {
            self.multiple.set(true);
        }
        self.open.update(|n| n + 1);
    }

    fn produced(&self) {
        // In the draft runner a join still shares a queue. Never infer a
        // single origin from the number of edges that happen to remain.
        if !self.multiple.get() {
            self.produced.set(true);
            self.ready.notify_one();
        }
    }
}

/// The input of one call.
pub struct Input {
    first: VecDeque<(JsonValue, Size)>,
    /// What else can come. None where all of it had come before the call began.
    more: Option<mpsc::Receiver<Waiting>>,
    incoming: Rc<Incoming>,
    tells: Arc<Tells>,
}
impl Input {
    /// The next value, or none once the input has closed.
    pub async fn next(&mut self) -> Option<JsonValue> {
        let value = self.next_for_forwarding().await;
        // Here the supplier itself receives the end, or the entire
        // remaining value in a call dispatched with complete input.
        if value.is_none() || self.is_whole() {
            self.tells.takes_no_more.store(true, SeqCst);
        }
        value
    }

    /// A bridge has a further handoff. Its read of the end does not establish
    /// receiver completion. Check Tells::may_close_input before forwarding it.
    pub async fn next_for_forwarding(&mut self) -> Option<JsonValue> {
        let value = self.read().await;
        if value.is_some() {
            // A concurrent decline checks the queue first. Make the host's
            // receipt visible before the value leaves the queue count.
            self.tells.forwarded.fetch_add(1, SeqCst);
            self.tells.waiting.fetch_sub(1, SeqCst);
        }
        if self.tells.stopped()
            && (!self.tells.takes_no_more.load(SeqCst)
                || (value.is_some() && self.tells.closed.load(SeqCst)))
        {
            std::future::pending::<()>().await;
        }
        value
    }

    async fn read(&mut self) -> Option<JsonValue> {
        let incoming = self.incoming.clone();
        if !incoming.produced.get() {
            tokio::select! { biased;
                value = self.take() => return value.map(|(value, _)| value),
                () = incoming.ready.notified() => {}
            }
        }
        // Success was recorded after the last send. Drain any values that
        // raced the notification, even if a recv yielded for scheduling.
        if let Some((value, _)) = self.first.pop_front() {
            return Some(value);
        }
        self.more.as_mut()?.try_recv().ok().map(|item| item.value)
    }
    /// The next value, which still counts as one that waits.
    async fn take(&mut self) -> Option<(JsonValue, Size)> {
        if let Some(first) = self.first.pop_front() {
            return Some(first);
        }
        let next = self.more.as_mut()?.recv().await;
        if next.is_none() && self.incoming.open.get() > 0 {
            // Something went wrong. That does not close the input (OG-033).
            std::future::pending::<()>().await;
        }
        next.map(|waiting| (waiting.value, waiting.size))
    }
    /// The call succeeded. An unread value already here stops the run.
    /// Drop the receiver now so that even while its answer is blocked a
    /// later sender sees that this call cannot take another value.
    fn finish(self) -> Result<Rc<Incoming>, Stop> {
        if !self.first.is_empty() || self.more.is_some_and(|more| !more.is_empty()) {
            return Err(Stop::not_taken());
        }
        Ok(self.incoming)
    }
    /// Whether it is known now that no other value comes.
    pub fn is_whole(&self) -> bool {
        self.more.is_none() && self.first.is_empty()
    }
    /// Where the host tells of the call that this is the input of.
    pub fn tells(&self) -> Arc<Tells> {
        self.tells.clone()
    }
}

/// What a host allows a run.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// How many calls can be open at a time, in all the graphs together, as
    /// [`look`](crate::look) had it. A call whose values can all wait for it waits
    /// for its turn.
    pub at_once: usize,
    /// How long a run may take, and what is said when that is over. A call that
    /// never ends could otherwise hold for ever what others wait for. None where the
    /// host drops the run itself then.
    pub time: Option<(Duration, &'static str)>,
    /// How long calls may go on after the run has stopped, in all the graphs
    /// together. A call that never ends is dropped then.
    pub patience: Duration,
    /// How many bytes the values can have that wait for a node or for the caller, in
    /// all the graphs together, and what is said when another one would be too much.
    pub size: (usize, &'static str),
}
/// How many values wait on the way to a node, and to the caller. A reader that is
/// slower holds back whoever gives them, and only then.
const HELD: usize = 64;
/// How many bytes they have there. A value that has more waits alone.
const HELD_BYTES: usize = 1 << 20;

/// The way to a node, or to the caller.
#[derive(Clone)]
struct Way {
    values: mpsc::Sender<Waiting>,
    room: Arc<Semaphore>,
}
impl Way {
    fn new() -> (Self, mpsc::Receiver<Waiting>) {
        let (values, comes) = mpsc::channel(HELD);
        let room = Arc::new(Semaphore::new(HELD_BYTES));
        (Self { values, room }, comes)
    }
    /// Waits for room, and says whether somebody is there who takes the value.
    async fn send(&self, value: &JsonValue, size: usize, waits: &Waits<'_>) -> Result<bool, Stop> {
        // In this order: whoever has the bytes then waits for nothing else.
        let Ok(place) = self.values.reserve().await else {
            return Ok(false);
        };
        let bytes = u32::try_from(size.min(HELD_BYTES)).expect("a way has less");
        let room = self.room.clone().acquire_many_owned(bytes).await;
        let room = room.expect("nobody closes it");
        if self.values.is_closed() {
            return Ok(false);
        }
        place.send(Waiting {
            value: value.clone(),
            size: waits.add(size)?,
            _room: room,
        });
        Ok(true)
    }
}
/// A value on its way.
struct Waiting {
    value: JsonValue,
    size: Size,
    _room: OwnedSemaphorePermit,
}
/// How many bytes wait.
struct Waits<'a> {
    now: &'a Rc<Cell<usize>>,
    most: (usize, &'static str),
}
impl Waits<'_> {
    fn add(&self, size: usize) -> Result<Size, Stop> {
        let (most, why) = self.most;
        let now = self.now.get().saturating_add(size);
        if now > most {
            return Err(Stop::said(Cause::Host, why));
        }
        self.now.set(now);
        Ok(Size(size, self.now.clone()))
    }
}
/// The bytes of a value that waits, until it is dropped.
struct Size(usize, Rc<Cell<usize>>);
impl Drop for Size {
    fn drop(&mut self) {
        self.1.update(|now| now - self.0);
    }
}

/// What became of the calls of a run. It outlives a run that is cut off.
#[derive(Debug, Default)]
pub struct Ledger {
    /// What the calls of each node counted as, and the one that is open.
    counts: RefCell<Vec<(Count, Option<Arc<Tells>>)>>,
    /// The caller has got a value.
    given: Cell<bool>,
    /// The nodes whose suppliers are graphs, once they were called.
    within: RefCell<BTreeMap<usize, Within>>,
    /// The nodes that were asked a second time, in calls that are over.
    asked_again: RefCell<BTreeSet<String>>,
    /// How many runs of a graph with `each` ended in success, once one has begun.
    runs: Cell<Option<usize>>,
}
#[derive(Clone, Debug, Default)]
struct Within {
    ledger: Rc<Ledger>,
    /// What its run ended with, if not in success.
    report: Option<Box<Report>>,
}
impl Ledger {
    fn change(&self, node: usize, change: impl FnOnce(&mut Count, &mut Option<Arc<Tells>>)) {
        let mut counts = self.counts.borrow_mut();
        let places = counts.len().max(node + 1);
        counts.resize(places, Default::default());
        let (count, open) = &mut counts[node];
        change(count, open);
    }
    fn open(&self, node: usize) -> Option<Arc<Tells>> {
        self.counts.borrow().get(node)?.1.clone()
    }
    fn is_open(&self, node: usize) -> bool {
        self.open(node).is_some()
    }
    /// Once the common stop has been published, let any synchronous close
    /// already in flight finish before deciding which calls need cancelling.
    fn settle_handoffs(&self) {
        for (_, open) in &*self.counts.borrow() {
            if let Some(tells) = open {
                tells.settle_handoff();
            }
        }
        for within in self.within.borrow().values() {
            within.ledger.settle_handoffs();
        }
    }
    /// What the caller hears of a run of `nest` that was dropped.
    pub fn cancelled(&self, nest: &Nest) -> Box<Report> {
        self.tell(nest, None, Stop::said(Cause::Cancelled, "it was cancelled"))
    }
    /// Whatever stopped a run, it has failed if anything was or may have been done
    /// (OG-035).
    fn ending(&self, stop: &Stop) -> Ending {
        match (stop.cause, self.is_clean(), stop.outcome) {
            (Cause::Cancelled, _, _) => Ending::Cancelled,
            (_, false, _) => Ending::Failed,
            (_, true, Some(Outcome::ContextRequired)) => Ending::ContextRequired,
            (_, true, _) => Ending::Refused,
        }
    }
    fn tell(&self, nest: &Nest, node: Option<usize>, stop: Stop) -> Box<Report> {
        let nodes = &nest.graph.nodes;
        let mut report = stop.at(node.map(|node| &*nodes[node].name));
        report.finished_runs = self.runs.get();
        for (at, node) in nodes.iter().enumerate() {
            let count = self.count(at);
            if count != Count::default() {
                report.calls.push((node.name.clone(), count));
            }
        }
        let mut told = BTreeSet::new();
        for (at, within) in &*self.within.borrow() {
            let inner = match (&within.report, &nest.suppliers[*at]) {
                // It is in the stop already.
                _ if node == Some(*at) => {
                    told.extend(report.stop.report.is_some().then_some(*at));
                    None
                }
                (Some(report), _) => Some((**report).clone()),
                (None, Supplier::Graph(nest)) if self.is_open(*at) => {
                    Some(*within.ledger.cancelled(nest))
                }
                _ => None,
            };
            told.extend(inner.is_some().then_some(*at));
            report
                .within
                .extend(inner.map(|inner| (nodes[*at].name.clone(), inner)));
        }
        report.asked_again = self.asked_again(nest, &told).into_iter().collect();
        report
    }
    /// The nodes, here and within, that were asked a second time, without those in the
    /// graphs at the places `told`.
    fn asked_again(&self, nest: &Nest, told: &BTreeSet<usize>) -> BTreeSet<String> {
        let mut all = self.asked_again.borrow().clone();
        let nodes = nest.graph.nodes.iter().zip(&nest.suppliers).enumerate();
        for (at, (node, supplier)) in nodes {
            let open = self.open(at);
            if open.is_some_and(|tells| tells.asked_again.load(SeqCst)) {
                all.insert(node.name.clone());
            }
            if let (Supplier::Graph(inner), Some(within)) =
                (supplier, self.within.borrow().get(&at))
                && !told.contains(&at)
            {
                let within = within.ledger.asked_again(inner, &BTreeSet::new());
                all.extend(within.into_iter().map(|it| format!("{}/{it}", node.name)));
            }
        }
        all
    }
    /// What the calls of a node count as if those that are open are cut off now.
    fn count(&self, node: usize) -> Count {
        let counts = self.counts.borrow();
        let (mut count, open) = counts.get(node).cloned().unwrap_or_default();
        let Some(open) = open else {
            return count;
        };
        let within = self.within.borrow();
        let within_did_nothing = within.get(&node).is_some_and(|it| it.ledger.is_clean());
        match within_did_nothing || open.did_nothing.load(SeqCst) {
            true => count.no_effect += 1,
            false => count.may_have_acted += 1,
        }
        count
    }
    /// Whether it is sure that nothing was done, and the caller got nothing.
    pub fn is_clean(&self) -> bool {
        let nodes = self.counts.borrow().len();
        let mut counts = (0..nodes).map(|node| self.count(node));
        !self.given.get() && counts.all(|count| count.completed + count.may_have_acted == 0)
    }
}

/// Counts a call, also one that is dropped before its end.
struct Open<'a>(&'a Ledger, usize);
impl<'a> Open<'a> {
    fn new(ledger: &'a Ledger, node: usize, tells: Arc<Tells>) -> Self {
        ledger.change(node, |_, open| *open = Some(tells));
        Self(ledger, node)
    }
    fn ended(self, how: impl FnOnce(&mut Count)) {
        self.0.change(self.1, |count, open| {
            *open = None;
            how(count);
        });
    }
}

/// What stopped a run, and at which node.
#[derive(Clone)]
struct Fault(Option<usize>, Stop);

/// Retain the cause while the final report is pending. A host deadline
/// can interrupt the wait, in which case use the counts known at cutoff.
enum Origin {
    Here(Box<Fault>),
    Within(PendingReport),
}
#[derive(Clone)]
struct PendingReport {
    at: usize,
    origin: Rc<Origin>,
}
impl PendingReport {
    fn fault(&self, nest: &Nest, ledger: &Ledger) -> Fault {
        let Supplier::Graph(inner) = &nest.suppliers[self.at] else {
            unreachable!("only graph calls have nested reports")
        };
        let within = ledger.within.borrow();
        let child = &within[&self.at];
        let report = child.report.clone().unwrap_or_else(|| {
            let fault = match &*self.origin {
                Origin::Here(fault) => fault.as_ref().clone(),
                Origin::Within(next) => next.fault(inner, &child.ledger),
            };
            child.ledger.tell(inner, fault.0, fault.1)
        });
        let ending = child.ledger.ending(&report.stop);
        let mut stop = report.into_stop(ending);
        stop.no_effect = child.ledger.is_clean();
        Fault(Some(self.at), stop)
    }
}
/// How a run ended, if not in success, and its report.
type Ended = Result<(), (Ending, Box<Report>)>;

/// Carries out the graph of `nest`, once, or for each value where its author wrote
/// `each`. `input` gives the caller's values, then none. An error of it says that
/// the input broke off. `out` takes the output, and a break of it cancels the run.
///
/// A node is called at most once in a run. One whose binding takes one value
/// waits until everything that leads to it has ended in success: a program can
/// write an answer and fail after that. One of which that is not known waits in the
/// same way, except for what comes straight from the caller. What a call gives waits
/// for its end too, unless it is known to be a series or goes straight to the caller.
/// The first thing that goes wrong stops
/// the run: nothing begins, and nothing is repeated. An open call whose input has
/// closed may already act, so it is left to end if it does so in time, and then
/// the report knows its end. Every other open call is dropped.
///
/// Dropping this cancels the run and every call. `ledger` then has the
/// [report](Ledger::cancelled) of that.
///
/// # Errors
/// The report of a run that did not end in success, and what the caller can rely on.
pub async fn run<C: Calls>(
    nest: &Nest,
    calls: &C,
    pace: Pace,
    ledger: &Ledger,
    input: impl AsyncFnMut() -> Result<Option<JsonValue>, Stop>,
    out: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
) -> Ended {
    let needs = nest.needs(Comes::CALLER);
    let (places, one) = (Places::new(needs.not_kept(pace.at_once)), Cell::default());
    let waiting = Rc::default();
    let whole = Whole {
        nest,
        needs,
        calls,
        pace,
        until: pace.time.map(|(time, _)| Instant::now() + time),
        places: &places,
        waiting: &waiting,
        own: nest.keeps_one(Comes::CALLER).then_some(&one),
        repeats: nest.graph.each,
        ledger,
        stopped: Arc::default(),
        reported: Rc::default(),
        to_caller: true,
        outer: None,
        around: None,
        parent: None,
    };
    whole.run(input, out).await
}

/// A nested failure can precede its report while completed calls drain.
/// Wake each enclosing run with the place that will supply that report.
struct Parent {
    at: usize,
    first_failure: watch::Sender<Option<Rc<Origin>>>,
    parent: Option<Rc<Parent>>,
}

/// All of what one call of a graph does.
struct Whole<'a, C> {
    nest: &'a Nest,
    needs: Needs,
    calls: &'a C,
    pace: Pace,
    /// When the time of the outermost run is up.
    until: Option<Instant>,
    places: &'a Places,
    /// How many bytes the values have that wait in all the graphs.
    waiting: &'a Rc<Cell<usize>>,
    /// The place that is kept for a run at work, and whether it is taken.
    own: Option<&'a Cell<bool>>,
    /// Another run may need the places that are kept for this one.
    repeats: bool,
    ledger: &'a Ledger,
    /// One stop shared by all workers and nested graphs in this invocation.
    stopped: Arc<AtomicBool>,
    /// Dropping a nested future can signal stop before the delivery error
    /// which caused the drop is handed to the enclosing runner.
    reported: Rc<Cell<bool>>,
    /// Whether its output goes to the caller and through nothing but graphs, so that no
    /// other call can act on it (OG-031).
    to_caller: bool,
    /// The node of the outermost graph that this one is in.
    outer: Option<&'a str>,
    /// Tells whether the run stopped that this one is a part of.
    around: Option<watch::Receiver<bool>>,
    parent: Option<Rc<Parent>>,
}
impl<C: Calls> Whole<'_, C> {
    async fn run(
        &self,
        input: impl AsyncFnMut() -> Result<Option<JsonValue>, Stop>,
        out: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Ended {
        let ended = match self.nest.graph.each {
            false => Once::new(self).until_it_ends(input, out).await,
            true => self.each(input, out).await,
        };
        let Err(Fault(node, stop)) = ended else {
            return Ok(());
        };
        let ending = self.ledger.ending(&stop);
        Err((ending, self.ledger.tell(self.nest, node, stop)))
    }

    /// One run for each value, one after another (OG-027).
    async fn each(
        &self,
        mut input: impl AsyncFnMut() -> Result<Option<JsonValue>, Stop>,
        mut out: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Fault> {
        loop {
            let value = tokio::select! { biased;
                value = input() => value.map_err(|stop| Fault(None, stop))?,
                () = self.around_stops() => return Err(Fault::around()),
                () = self.time_is_up() => return Err(self.too_long()),
            };
            let Some(value) = value else {
                return Ok(());
            };
            if self
                .around
                .as_ref()
                .is_some_and(|stopped| *stopped.borrow())
            {
                return Err(Fault::around());
            }
            let runs = self.ledger.runs.get().unwrap_or(0);
            self.ledger.runs.set(Some(runs));
            let mut value = Some(value);
            let one = async || Ok(value.take());
            Once::new(self).until_it_ends(one, &mut out).await?;
            self.ledger.runs.set(Some(runs + 1));
        }
    }

    async fn time_is_up(&self) {
        match self.until {
            Some(until) => tokio::time::sleep_until(until).await,
            None => std::future::pending().await,
        }
    }
    fn too_long(&self) -> Fault {
        let why = self.pace.time.map_or("its time is up", |(_, why)| why);
        Fault(None, Stop::said(Cause::Host, why))
    }
    /// These were kept for a call that has ended, or never comes.
    fn give_back(&self, places: usize) {
        if !self.repeats {
            self.places.add(places);
        }
    }

    /// Ends when the run around this one has stopped.
    async fn around_stops(&self) {
        let Some(mut around) = self.around.clone() else {
            return std::future::pending().await;
        };
        // An error says that it is over.
        let _ = around.wait_for(|stopped| *stopped).await;
    }
}
impl Fault {
    fn declined(at: usize) -> Self {
        Self(
            Some(at),
            Stop::said(
                Cause::NotTaken,
                "it said it took no more input before taking all of its values",
            ),
        )
    }
    fn around() -> Self {
        let why = "the run that it is a part of has stopped";
        Self(None, Stop::said(Cause::Cancelled, why))
    }
}

/// One run.
struct Once<'a, C> {
    whole: &'a Whole<'a, C>,
    nest: &'a Nest,
    ledger: &'a Ledger,
    incoming: Vec<Rc<Incoming>>,
    lost: watch::Sender<Option<usize>>,
    stopped: watch::Sender<bool>,
    first_failure: watch::Sender<Option<Rc<Origin>>>,
}
/// Where the values of an output go. If this is gone without its [end](Self::end),
/// something went wrong.
struct Edges<'a> {
    nodes: Vec<(usize, Way)>,
    answers: Option<Way>,
    /// A value did not go to the caller, so no later one goes there without it.
    left_out: Cell<bool>,
    waits: Waits<'a>,
    incoming: &'a [Rc<Incoming>],
    stopped: &'a watch::Sender<bool>,
}
impl Edges<'_> {
    fn produced(&self) {
        if !*self.stopped.borrow() {
            for (node, _) in &self.nodes {
                self.incoming[*node].produced();
            }
        }
    }

    /// No value can come any more, and that is no failure (OG-028).
    fn end(self) {
        if !*self.stopped.borrow() {
            for (node, _) in &self.nodes {
                let incoming = &self.incoming[*node];
                incoming.open.update(|open| open - 1);
                if incoming.open.get() == 0 {
                    incoming.ready.notify_one();
                }
            }
        }
    }
    async fn carry(&self, value: JsonValue) -> Result<(), Fault> {
        // The caller first: what a slow node holds up is given already.
        self.answer(&value).await?;
        self.feed(&value).await
    }
    /// Counts a value that waits here until its call has ended.
    fn hold(&self, value: &JsonValue) -> Result<Size, Stop> {
        self.waits.add(value.text().len())
    }
    async fn answer(&self, value: &JsonValue) -> Result<(), Fault> {
        if let Some(answers) = &self.answers
            && !self.left_out.get()
        {
            // Without a caller the run stops anyway. After a stop, one who does not
            // read keeps no call from its end.
            let mut stopped = self.stopped.subscribe();
            tokio::select! { biased;
                sent = answers.send(value, value.text().len(), &self.waits) => {
                    sent.map_err(|stop| {
                        self.left_out.set(true);
                        Fault(None, stop)
                    })?;
                }
                _ = stopped.wait_for(|stopped| *stopped) => self.left_out.set(true),
            }
        }
        Ok(())
    }
    async fn send(&self, node: usize, way: &Way, value: &JsonValue) -> Result<(), Fault> {
        let mut stopped = self.stopped.subscribe();
        // What a call still gives after a stop begins nothing (OG-053).
        let taken = tokio::select! { biased;
            _ = stopped.wait_for(|stopped| *stopped) => return Ok(()),
            sent = way.send(value, value.text().len(), &self.waits) => {
                sent.map_err(|stop| Fault(Some(node), stop))?
            }
        };
        if !taken {
            return Err(Fault(Some(node), Stop::not_taken()));
        }
        // Only a successful enqueue counts. A reservation may still be
        // waiting for room. Match the opposite order in takes_no_more.
        let tells = &self.incoming[node].tells;
        let prior = tells.waiting.fetch_add(1, SeqCst);
        // A call of one value reads nothing until all its edges have ended,
        // so its first value still counts here. The second one stops the
        // run now, before another call or input poll overtakes it (OG-030).
        if prior != 0 && self.incoming[node].unary {
            return Err(Fault(Some(node), Stop::several()));
        }
        if tells.closed.load(SeqCst) {
            return Err(Fault::declined(node));
        }
        Ok(())
    }
    async fn feed(&self, value: &JsonValue) -> Result<(), Fault> {
        for (node, way) in &self.nodes {
            self.send(*node, way, value).await?;
        }
        Ok(())
    }
    /// The producer succeeded before these held outputs were released.
    /// Each place can finish as soon as its own final delivery succeeds.
    async fn last(&self, value: &JsonValue) -> Result<(), Fault> {
        let sends = self.nodes.iter().map(|(node, way)| async move {
            self.send(*node, way, value).await?;
            if !*self.stopped.borrow() {
                self.incoming[*node].produced();
            }
            Ok::<(), Fault>(())
        });
        // A failure stops the run even if an earlier edge is still waiting.
        // Ordered collection can keep that error behind a blocked delivery.
        let mut pending: FuturesUnordered<_> = sends.collect();
        while let Some(sent) = pending.next().await {
            sent?;
        }
        Ok(())
    }
}

impl<'a, C: Calls> Once<'a, C> {
    fn new(whole: &'a Whole<'a, C>) -> Self {
        let lost = watch::Sender::new(None);
        Self {
            whole,
            nest: whole.nest,
            ledger: whole.ledger,
            incoming: whole
                .nest
                .graph
                .nodes
                .iter()
                .enumerate()
                .map(|(at, _)| {
                    Rc::new(Incoming {
                        unary: whole.nest.suppliers[at].takes() == Takes::One,
                        tells: Arc::new(Tells {
                            stopped: whole.stopped.clone(),
                            lost: Some((at, lost.clone())),
                            ..Tells::default()
                        }),
                        ..Incoming::default()
                    })
                })
                .collect(),
            lost,
            stopped: watch::Sender::new(false),
            first_failure: watch::Sender::new(None),
        }
    }

    async fn until_it_ends(
        &self,
        mut input: impl AsyncFnMut() -> Result<Option<JsonValue>, Stop>,
        mut out: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Fault> {
        let graph = &self.nest.graph;
        let (answers, mut answered) = Way::new();
        let (ways, receivers): (Vec<_>, Vec<_>) = graph.nodes.iter().map(|_| Way::new()).unzip();
        let edges = |nodes: &[usize], answer: bool| {
            for to in nodes {
                self.incoming[*to].add();
            }
            Edges {
                nodes: nodes.iter().map(|to| (*to, ways[*to].clone())).collect(),
                answers: answer.then(|| answers.clone()),
                left_out: Cell::default(),
                waits: Waits {
                    now: self.whole.waiting,
                    most: self.whole.pace.size,
                },
                incoming: &self.incoming,
                stopped: &self.stopped,
            }
        };
        let from_caller = edges(&graph.first, graph.passes);
        let caller = async move {
            while let Some(value) = input().await.map_err(|stop| Fault(None, stop))? {
                if self.whole.stopped.load(SeqCst) {
                    std::future::pending::<()>().await;
                }
                from_caller.carry(value).await?;
            }
            from_caller.end();
            Ok(())
        };
        // By itself, so that a slow caller holds back nothing but its own values.
        let ledger = self.ledger;
        let caller_gets = async move {
            // What the caller has in hand no longer waits.
            while let Some(value) = answered.recv().await.map(|waiting| waiting.value) {
                ledger.given.set(true);
                out(value).await?;
            }
            Continue(())
        };
        let nodes = receivers.into_iter().enumerate().map(|(at, values)| {
            let node = &graph.nodes[at];
            let node = self.node(at, values, edges(&node.feeds, node.answers));
            let (node, cut) = abortable(async move { (at, node.await) });
            (node, Some(cut))
        });
        let (mut nodes, mut cuts): (FuturesUnordered<_>, Vec<_>) = nodes.unzip();
        // Dropping the run is also a stop. Notify workers before dropping
        // the calls, including those that still have input to forward.
        struct StopOnDrop<'a, C: Calls>(Option<&'a Once<'a, C>>);
        impl<C: Calls> Drop for StopOnDrop<'_, C> {
            fn drop(&mut self) {
                if let Some(run) = self.0 {
                    run.stops();
                }
            }
        }
        let mut on_drop = StopOnDrop(Some(self));
        // From here only what goes on holds the edges open.
        drop((ways, answers));
        let mut around = pin!(self.whole.around_stops().fuse());
        let mut time = pin!(self.whole.time_is_up().fuse());
        let (mut caller, mut caller_gets) = (pin!(caller.fuse()), pin!(caller_gets));
        let (mut came, mut given) = (false, false);
        let (mut fault, mut until) = (None, Instant::now());
        let mut failure = self.first_failure.subscribe();
        let mut lost = self.lost.subscribe();
        let mut awaiting = None;
        while !(nodes.is_empty() && came && given) {
            let waits = fault.is_some() || awaiting.is_some();
            let mut returned_by = None;
            let mut cancelled = false;
            let found = tokio::select! { biased;
                _ = failure.wait_for(Option::is_some), if !waits => None,
                _ = lost.wait_for(Option::is_some), if !waits => None,
                () = &mut around, if self.first_failure.borrow().is_none() => {
                    let left = |(at, cut): (usize, &Option<_>)| cut.is_some() && !self.is_at_work(at);
                    // Its own input is what it waits for too.
                    let nothing_left = came && !cuts.iter().enumerate().any(left);
                    if nothing_left {
                        // It ends as it would have. A graph within hears of it too.
                        self.stops();
                    }
                    (!nothing_left).then(Fault::around)
                }
                ended = &mut caller_gets, if !given => {
                    given = true;
                    ended.is_break().then(|| {
                        // Without a word, that is how a caller cancels (OG-039).
                        cancelled = true;
                        self.stops();
                        nodes.clear();
                        Fault(None, Stop::said(Cause::Cancelled, "nobody takes its output"))
                    })
                }
                Some(ended) = nodes.next() => ended.ok().and_then(|(at, ended)| {
                    cuts[at] = None;
                    returned_by = Some(at);
                    let within_stopped = |Fault(_, stop): &Fault| {
                        let report = stop.report.as_ref();
                        report.is_some_and(|report| report.stop.cause == Cause::Cancelled)
                    };
                    ended.err().map(|fault| match within_stopped(&fault) {
                        true => Fault::around(),
                        false => fault,
                    })
                }),
                // The stop can come in this very turn. Nothing is read after it.
                ended = poll_fn(|cx| match self.whole.stopped.load(SeqCst) {
                    true => Poll::Pending,
                    false => caller.as_mut().poll(cx),
                }), if !came => {
                    came = true;
                    ended.err()
                }
                () = &mut time, if !waits => Some(self.whole.too_long()),
                () = tokio::time::sleep_until(until), if waits => {
                    // Not for a caller who does not read either.
                    nodes.clear();
                    given = true;
                    None
                }
            };
            // A delivery or child can fail while a different node returns
            // in the same poll. Keep the first cause and, for a child, wait
            // for its report while completed calls drain.
            if fault.is_none() {
                let pending = self.first_failure.borrow().clone();
                let found = if cancelled {
                    found
                } else {
                    (*self.lost.borrow()).map(Fault::declined).or(found)
                };
                let (within, found) = match pending.as_deref() {
                    Some(Origin::Within(child)) => (Some(child.at), found),
                    Some(Origin::Here(cause)) if !cancelled => (None, Some(cause.as_ref().clone())),
                    _ => (None, found),
                };
                if awaiting.is_none() && (within.is_some() || found.is_some()) {
                    until = Instant::now() + self.whole.pace.patience;
                    if within.is_none()
                        && let Some(cause) = &found
                    {
                        self.publish(cause);
                    }
                    self.stops();
                    self.not_going_on(&cuts).for_each(AbortHandle::abort);
                    caller.set(Fuse::terminated());
                    came = true;
                    awaiting = within;
                }
                if let Some(found) = found
                    && (awaiting.is_none() || returned_by == awaiting || cancelled)
                {
                    fault = Some(found);
                }
            }
        }
        on_drop.0 = None;
        if fault.is_none()
            && let Some(Origin::Within(child)) = self.first_failure.borrow().as_deref()
        {
            return Err(child.fault(self.nest, self.ledger));
        }
        fault.map_or(Ok(()), Err)
    }

    /// Only a real fault can originate a report. Dropping a child because
    /// forwarding its output failed must not replace the forwarding fault.
    fn publish(&self, cause: &Fault) {
        self.whole.stopped.store(true, SeqCst);
        if self.whole.reported.replace(true) {
            return;
        }
        let mut next = self.whole.parent.as_deref();
        let mut origin = Rc::new(Origin::Here(Box::new(cause.clone())));
        self.first_failure.send_replace(Some(origin.clone()));
        while let Some(parent) = next {
            let report = PendingReport {
                at: parent.at,
                origin,
            };
            origin = Rc::new(Origin::Within(report));
            parent.first_failure.send_replace(Some(origin.clone()));
            next = parent.parent.as_deref();
        }
    }

    /// Nothing begins any more, and no supplier is asked again.
    fn stops(&self) {
        self.whole.stopped.store(true, SeqCst);
        self.stopped.send_replace(true);
        self.ledger.settle_handoffs();
    }
    /// The receiver has its complete input or has ended input itself.
    /// Values and an end can still be queued after all edges have ended.
    fn is_at_work(&self, at: usize) -> bool {
        self.ledger
            .open(at)
            .is_some_and(|tells| tells.takes_no_more.load(SeqCst))
    }
    /// The nodes that a stop ends: those that have not begun, and those that wait for
    /// further values. What is not here is a call that may act already, or a graph,
    /// which stops by itself.
    fn not_going_on<'n>(
        &self,
        nodes: &'n [Option<AbortHandle>],
    ) -> impl Iterator<Item = &'n AbortHandle> {
        let goes_on = |at: usize| {
            let is_graph = matches!(self.nest.suppliers[at], Supplier::Graph(_));
            self.is_at_work(at) || is_graph && self.ledger.is_open(at)
        };
        let nodes = nodes.iter().enumerate();
        nodes.filter_map(move |(at, cut)| cut.as_ref().filter(|_| !goes_on(at)))
    }

    async fn node(
        &self,
        at: usize,
        values: mpsc::Receiver<Waiting>,
        edges: Edges<'_>,
    ) -> Result<(), Fault> {
        let node = &self.nest.graph.nodes[at];
        let supplier = &self.nest.suppliers[at];
        let (takes, gives) = (supplier.takes(), supplier.gives());
        let mut input = Input {
            first: VecDeque::new(),
            more: Some(values),
            incoming: self.incoming[at].clone(),
            tells: self.incoming[at].tells.clone(),
        };
        let (whole, kept) = (self.whole, self.whole.needs.kept[at]);
        let first = input.take().await;
        if first.is_none() && node.fed_by_node {
            whole.give_back(kept);
            edges.end();
            return Ok(());
        }
        let unused = matches!(takes, Takes::Nothing | Takes::Objects);
        let can_be_sent = |value: &JsonValue| match takes {
            Takes::Objects if value.view().members().is_none() => {
                Err(Fault(Some(at), Stop::no_object()))
            }
            _ => Ok(()),
        };
        if let Some((value, _)) = &first {
            can_be_sent(value)?;
        }
        let mut held: VecDeque<_> = first.into_iter().collect();
        let mut turn = None;
        if kept == 0 && matches!(supplier, Supplier::Binding(..)) {
            // Whoever gave it a value has ended well. One that takes several begins
            // with the first, if there is room for it beside those that still give.
            let several = whole.needs.comes[at].begins(takes);
            while turn.is_none() && input.more.is_some() {
                tokio::select! { biased;
                    value = input.take() => match value {
                        Some(_) if takes == Takes::One => {
                            return Err(Fault(Some(at), Stop::several()));
                        }
                        // Nobody uses it, so it waits for nothing.
                        Some((value, _)) if unused => can_be_sent(&value)?,
                        Some(value) => held.push_back(value),
                        None => input.more = None,
                    },
                    early = whole.places.early_turn(), if several => turn = Some(early),
                }
            }
            if turn.is_none() {
                turn = Some(whole.places.turn(whole.own).await);
            }
        }
        if unused {
            held.clear();
            input.tells.waiting.store(0, SeqCst);
        }
        input.first = held;
        if whole.stopped.load(SeqCst) {
            // A failure in another visible graph is still being reported.
            // No new dispatch. Let that original failure stop this task.
            std::future::pending::<()>().await;
        }
        let open = Open::new(self.ledger, at, input.tells());
        let (mut held_back, mut gave, mut broken) = (Vec::new(), false, None);
        // The caller does not wait for what is not known, as no call acts on that.
        let early = gives == Gives::NotSaid && whole.to_caller;
        let give = async |value| {
            if whole.stopped.load(SeqCst) {
                // Its values wait for nobody now. One that gives without a pause
                // must not keep the run from cutting it off.
                tokio::task::yield_now().await;
            }
            if gives == Gives::One && std::mem::replace(&mut gave, true) {
                // It is not what it is known to be, so it does not go on.
                let why = "it gave several values, and is known to give one";
                let why = Fault(Some(at), Stop::said(Cause::Host, why));
                self.publish(&why);
                self.stops();
                broken = Some(why);
                return Break(());
            }
            let given = async {
                if gives == Gives::Several {
                    return edges.carry(value).await;
                }
                if early {
                    edges.answer(&value).await?;
                }
                let keeps = match whole.stopped.load(SeqCst) {
                    // No step gets it any more. The caller can still get the answer
                    // of a call that gives one.
                    true => gives == Gives::One && edges.answers.is_some(),
                    false => !early || !edges.nodes.is_empty(),
                };
                if keeps {
                    let size = edges.hold(&value).map_err(|stop| Fault(Some(at), stop))?;
                    held_back.push((value, size));
                }
                Ok(())
            };
            if let Err(why) = given.await {
                // That a receiver takes no more, or that there is no room, does not
                // lie in this call. A break would cut it off, or everything open in
                // a nested graph, even if its input is complete and it may act
                // (OG-033). The run hears of it here. It drops what still waits for
                // input, and what this call still gives begins nothing.
                self.publish(&why);
                self.stops();
            }
            Continue(())
        };
        let ended = match supplier {
            Supplier::Binding(..) => {
                let outer = self.whole.outer.unwrap_or(&node.name);
                self.whole.calls.call(node, outer, &mut input, give).await
            }
            Supplier::Graph(nest) => self.graph(at, nest, &mut input, give).await,
        };
        drop(turn);
        if input.tells.asked_again.load(SeqCst) {
            let mut again = self.ledger.asked_again.borrow_mut();
            again.insert(node.name.clone());
        }
        match supplier {
            // Those of its nodes, which gave them back.
            Supplier::Graph(inner) if !inner.graph.each => {}
            _ => whole.give_back(kept),
        }
        match (broken, ended) {
            (Some(why), _) => return Err(why),
            (None, Ok(())) => open.ended(|count| count.completed += 1),
            (None, Err(mut stop)) => {
                if stop.no_effect && stop.outcome == Some(Outcome::Failed) {
                    // Whatever word its supplier has for it (OG-035).
                    stop.outcome = Some(Outcome::Refused);
                }
                match (stop.cause, stop.no_effect) {
                    (Cause::Host, true) => open.ended(|_| ()),
                    (_, true) => open.ended(|count| count.no_effect += 1),
                    (Cause::NotTaken, _) => open.ended(|count| count.completed += 1),
                    _ => open.ended(|count| count.may_have_acted += 1),
                }
                return Err(Fault(Some(at), stop));
            }
        }
        // An active receiver need not wait for this call's own input source
        // to finish. A later rejection still fails the run, even after a receipt.
        let incoming = input.finish().map_err(|stop| Fault(Some(at), stop))?;
        if held_back.is_empty() {
            edges.produced();
        }
        let mut held = held_back.into_iter();
        while let Some((value, size)) = held.next() {
            // It is counted anew at each place where it waits next.
            drop(size);
            if held.len() == 0 {
                if early {
                    edges.last(&value).await?;
                } else {
                    tokio::try_join!(biased; edges.answer(&value), edges.last(&value))?;
                }
            } else if early {
                edges.feed(&value).await?;
            } else {
                edges.carry(value).await?;
            }
        }
        // A producer's success alone does not end its outgoing edges.
        // Its own upstream edges must still have ended normally. After a stop
        // they no longer do, and nobody waits for the end of these.
        let mut stopped = self.stopped.subscribe();
        while incoming.open.get() > 0 {
            tokio::select! { biased;
                _ = stopped.wait_for(|stopped| *stopped) => return Ok(()),
                () = incoming.ready.notified() => {}
            }
        }
        edges.end();
        Ok(())
    }

    /// Runs the graph that carries out the node at this place.
    async fn graph(
        &self,
        at: usize,
        nest: &Nest,
        input: &mut Input,
        mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        // With `each`, there can have been a call before this one.
        let before = self.ledger.asked_again(self.nest, &BTreeSet::new());
        self.ledger.asked_again.replace(before);
        let within = Within::default();
        let ledger = within.ledger.clone();
        self.ledger.within.borrow_mut().insert(at, within);
        let (one, comes) = (Cell::default(), self.whole.needs.comes[at]);
        let own = nest.keeps_one(comes).then_some(&one);
        let whole = Whole {
            nest,
            needs: nest.needs(comes),
            calls: self.whole.calls,
            pace: self.whole.pace,
            until: None,
            places: self.whole.places,
            waiting: self.whole.waiting,
            own: own.or(self.whole.own),
            repeats: self.whole.repeats || nest.graph.each,
            ledger: &ledger,
            stopped: self.whole.stopped.clone(),
            reported: self.whole.reported.clone(),
            to_caller: self.whole.to_caller && self.nest.graph.nodes[at].feeds.is_empty(),
            outer: (self.whole.outer).or(Some(&self.nest.graph.nodes[at].name)),
            around: Some(self.stopped.subscribe()),
            parent: Some(Rc::new(Parent {
                at,
                first_failure: self.first_failure.clone(),
                parent: self.whole.parent.clone(),
            })),
        };
        let (sender, mut values) = mpsc::channel(1);
        let run = whole.within(input, sender);
        let give = async {
            while let Some(value) = values.recv().await {
                // A graph can give any number of values, so none ends it.
                let _ = give(value).await;
            }
        };
        let (ended, ()) = tokio::join!(run, give);
        ended.map_err(|(ending, report)| {
            let mut within = self.ledger.within.borrow_mut();
            within.entry(at).or_default().report = Some(report.clone());
            let mut stop = report.into_stop(ending);
            stop.no_effect = ledger.is_clean();
            stop
        })
    }
}
impl<C: Calls> Whole<'_, C> {
    /// In a box, as a graph can have others inside. Its values go through a channel,
    /// so that the type of a run does not have itself inside either.
    fn within<'r>(
        &'r self,
        input: &'r mut Input,
        out: mpsc::Sender<JsonValue>,
    ) -> Pin<Box<dyn Future<Output = Ended> + 'r>> {
        Box::pin(async move {
            let input = async || Ok(input.next().await);
            let out = async |value| match out.send(value).await {
                Ok(()) => Continue(()),
                Err(_) => Break(()),
            };
            self.run(input, out).await
        })
    }
}
