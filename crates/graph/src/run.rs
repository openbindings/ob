//! One run of a graph (OG-025 to OG-035).
use crate::{
    Cause, Count, Ending, Gives, Nest, Node, Outcome, Report, Stop, Supplier, Takes,
    places::{Comes, Held, Needs, Places},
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

/// Optional local clock for time spent waiting, distinct from the
/// deadline on the run as a whole. Share one clock within a single run.
pub struct WaitLimit {
    limit: Duration,
    active: RefCell<BTreeMap<Instant, usize>>,
    expired: Cell<bool>,
    changed: Notify,
}
impl WaitLimit {
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            active: RefCell::default(),
            expired: Cell::new(false),
            changed: Notify::new(),
        }
    }
    /// Hold until the value is taken or the answer wait ends. Several
    /// values may have begun waiting at the very same instant.
    pub fn begin(self: &Rc<Self>) -> impl Drop + use<> {
        self.track()
    }
    fn track(self: &Rc<Self>) -> WaitingSince {
        let now = Instant::now();
        *self.active.borrow_mut().entry(now).or_default() += 1;
        self.changed.notify_one();
        WaitingSince(self.clone(), now)
    }
    async fn elapsed(&self) {
        loop {
            if self.expired.get() {
                return;
            }
            let first = self.active.borrow().first_key_value().map(|(at, _)| *at);
            match first {
                Some(at) if at.elapsed() >= self.limit => return,
                Some(at) => tokio::select! {
                    () = tokio::time::sleep_until(at+self.limit)=>{},
                    () = self.changed.notified()=>{},
                },
                None => self.changed.notified().await,
            }
        }
    }
}
struct WaitingSince(Rc<WaitLimit>, Instant);
impl Drop for WaitingSince {
    fn drop(&mut self) {
        // A late poll can release the last guard before its sleep is
        // polled. Preserve expiry even if there is no active wait left.
        if self.1.elapsed() >= self.0.limit {
            self.0.expired.set(true);
        }
        let mut active = self.0.active.borrow_mut();
        let count = active.get_mut(&self.1).unwrap();
        *count -= 1;
        if *count == 0 {
            active.remove(&self.1);
        }
        self.0.changed.notify_one();
    }
}

/// How the host makes the call of a node whose supplier is a binding.
pub trait Calls {
    /// When present, the runner times pending values and the host tracks
    /// response waits using the same clock and its knowledge of the binding.
    fn wait_limit(&self) -> Option<&Rc<WaitLimit>> {
        None
    }

    /// A direct receiver of [`Takes::Nothing`] or [`Takes::UniqueNames`]
    /// has complete input at dispatch, even if it never polls the input.
    /// A bridge must return true and use [`Tells::begin_handoff`] and
    /// [`Tells::hand_off_end`] for each actual invocation instead.
    fn forwards_input(&self) -> bool {
        false
    }

    /// Calls what `node` names, once, with the values of `input`, and gives `give`
    /// each output value in order. The graph binding and node identify
    /// the same slot passed to [`crate::Suppliers::find`] before execution.
    /// A break ends the call: it gave more than it is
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
        graph: &str,
        node: &Node,
        outer: &str,
        input: &mut Input,
        give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> impl Future<Output = Result<(), Stop>>;

    /// Ends when the host knows that the caller's input has broken off, also while
    /// values that came before still wait. Reading the input says the same later.
    fn input_breaks_off(&self) -> impl Future<Output = Stop> {
        std::future::pending()
    }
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
    /// The call, and where its run hears of it.
    run: Option<(Call, watch::Sender<Option<Heard>>)>,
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
            && let Some((at, run)) = &self.run
            && !self.stopped.swap(true, SeqCst)
        {
            run.send_replace(Some(Heard::Declined(*at)));
        }
    }
    /// The call has failed. What it gave before can still wait for room, and nothing
    /// begins in the meantime (OG-033). The call then returns why.
    pub fn failed(&self) {
        if let Some((at, run)) = &self.run
            && !self.stopped.swap(true, SeqCst)
        {
            run.send_replace(Some(Heard::Failed(*at)));
        }
    }
    /// The call was cut off, and it is sure that nothing was done and that nothing will
    /// be (OG-035). What only opened the way for it can still be closing.
    pub fn did_nothing(&self) {
        self.did_nothing.store(true, SeqCst);
    }
}

/// What stops a run before the call returns.
#[derive(Clone, Copy, Debug)]
enum Heard {
    /// It took no more, and a value for it was there.
    Declined(Call),
    Failed(Call),
}

/// What a call and those that give it values share.
#[derive(Default)]
struct Incoming {
    tells: Arc<Tells>,
    /// Everything that can come to this call has been handed over. Its input closes
    /// then, whatever else is at work before its node.
    whole: Cell<bool>,
    ready: Notify,
}
impl Incoming {
    fn is_whole(&self) {
        self.whole.set(true);
        self.ready.notify_one();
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
        self.take().await.map(|(value, _)| value)
    }
    /// The next value, which still counts as one that waits.
    async fn take(&mut self) -> Option<(JsonValue, Size)> {
        if let Some(first) = self.first.pop_front() {
            return Some(first);
        }
        let more = self.more.as_mut()?;
        if !self.incoming.whole.get() {
            tokio::select! { biased;
                next = more.recv() => match next {
                    Some(next) => return Some((next.value, next.size)),
                    None if self.incoming.whole.get() => {}
                    // Something went wrong. That does not close the input (OG-033).
                    None => std::future::pending().await,
                },
                () = self.incoming.ready.notified() => {}
            }
        }
        // This was noted after the last value was sent. What raced it is there.
        let next = more.try_recv().ok();
        if next.is_none() {
            self.more = None;
        }
        next.map(|next| (next.value, next.size))
    }
    /// The call succeeded. An unread value already here stops the run.
    /// Drop the receiver now so that even while its answer is blocked a
    /// later sender sees that this call cannot take another value.
    fn finish(self) -> Result<(), Stop> {
        if !self.first.is_empty() || self.more.is_some_and(|more| !more.is_empty()) {
            return Err(Stop::not_taken());
        }
        Ok(())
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
    /// for its turn. Zero retains the minimum required by this graph.
    pub at_once: usize,
    /// How long a run may take, and what is said when that is over. A call that
    /// never ends could otherwise hold for ever what others wait for. None where the
    /// host drops the run itself then.
    pub time: Option<(Duration, &'static str)>,
    /// How long calls may go on after the run has stopped, in all the graphs
    /// together. A call that never ends is dropped then.
    pub patience: Duration,
    /// How many values wait on the way to a node, and to the caller. A reader that is
    /// slower holds back whoever gives them, and only then.
    pub ahead: usize,
    /// How many bytes the values can have that wait for a node or for the caller, in
    /// all the graphs together, and what is said when another one would be too much.
    pub size: (usize, &'static str),
    /// How many calls one run can make, and what is said when it would be more. The
    /// graphs within count into the run that calls them.
    pub calls: (usize, &'static str),
}
/// How many bytes the values have on the way to one node. One that has more waits alone.
const HELD_BYTES: usize = 1 << 20;

/// The way to a node, or to the caller.
#[derive(Clone)]
struct Way {
    values: mpsc::Sender<Waiting>,
    room: Arc<Semaphore>,
}
impl Way {
    fn new(ahead: usize) -> (Self, mpsc::Receiver<Waiting>) {
        let (values, comes) = mpsc::channel(ahead);
        let room = Arc::new(Semaphore::new(HELD_BYTES));
        (Self { values, room }, comes)
    }
    /// Waits for room, and says whether somebody is there who takes the value.
    async fn send(&self, value: &JsonValue, size: usize, waits: &Waits<'_>) -> Result<bool, Stop> {
        let since = waits.limit.map(WaitLimit::track);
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
            size: waits.add_since(size, since)?,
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
    limit: Option<&'a Rc<WaitLimit>>,
    now: &'a Rc<Cell<usize>>,
    most: (usize, &'static str),
}
impl Waits<'_> {
    fn add(&self, size: usize) -> Result<Size, Stop> {
        self.add_since(size, self.limit.map(WaitLimit::track))
    }
    fn add_since(&self, size: usize, since: Option<WaitingSince>) -> Result<Size, Stop> {
        let (most, why) = self.most;
        let now = self.now.get().saturating_add(size);
        if now > most {
            return Err(Stop::said(Cause::Host, why));
        }
        self.now.set(now);
        Ok(Size {
            bytes: size,
            now: self.now.clone(),
            _since: since,
        })
    }
}
/// The bytes of a value that waits, until it is dropped.
struct Size {
    bytes: usize,
    now: Rc<Cell<usize>>,
    _since: Option<WaitingSince>,
}
impl Drop for Size {
    fn drop(&mut self) {
        self.now.update(|now| now - self.bytes);
    }
}

/// One call: the place of its node, and a number that no other call of the graph has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Call {
    node: usize,
    number: usize,
}

/// What became of the calls of a run. It outlives a run that is cut off.
#[derive(Debug, Default)]
pub struct Ledger {
    /// What the calls of each node counted as that are over.
    counts: RefCell<Vec<Count>>,
    open: RefCell<BTreeMap<Call, Arc<Tells>>>,
    /// How many calls have a number.
    numbers: Cell<usize>,
    /// The caller has got a value.
    given: Cell<bool>,
    /// The calls whose suppliers are graphs, but for those that ended in success.
    within: RefCell<BTreeMap<Call, Within>>,
    /// The nodes that were asked a second time, in calls that are over.
    asked_again: RefCell<BTreeSet<String>>,
}
#[derive(Clone, Debug, Default)]
struct Within {
    ledger: Rc<Ledger>,
    /// What its run ended with, if not in success.
    report: Option<Box<Report>>,
}
impl Ledger {
    fn number(&self, node: usize) -> Call {
        let number = self.numbers.get();
        self.numbers.set(number + 1);
        Call { node, number }
    }
    /// Once the common stop has been published, let any synchronous close
    /// already in flight finish before deciding which calls need cancelling.
    fn settle_handoffs(&self) {
        for tells in self.open.borrow().values() {
            tells.settle_handoff();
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
    fn tell(&self, nest: &Nest, call: Option<Call>, stop: Stop) -> Box<Report> {
        let nodes = &nest.graph.nodes;
        let mut report = stop.at(call.map(|call| &*nodes[call.node].name));
        for (at, node) in nodes.iter().enumerate() {
            let count = self.count(at);
            if count != Count::default() {
                report.calls.push((node.name.clone(), count));
            }
        }
        let mut told = BTreeSet::new();
        for (at, within) in &*self.within.borrow() {
            let inner = match (&within.report, &nest.suppliers[at.node]) {
                // It is in the stop already.
                _ if call == Some(*at) => {
                    told.extend(report.stop.report.is_some().then_some(*at));
                    None
                }
                (Some(report), _) => Some((**report).clone()),
                (None, Supplier::Graph(nest)) if self.open.borrow().contains_key(at) => {
                    Some(*within.ledger.cancelled(nest))
                }
                _ => None,
            };
            told.extend(inner.is_some().then_some(*at));
            report
                .within
                .extend(inner.map(|inner| (nodes[at.node].name.clone(), inner)));
        }
        report.asked_again = self.asked_again(nest, &told).into_iter().collect();
        report
    }
    /// The nodes, here and within, that were asked a second time, without those in the
    /// graphs of the calls `told`.
    fn asked_again(&self, nest: &Nest, told: &BTreeSet<Call>) -> BTreeSet<String> {
        let mut all = self.asked_again.borrow().clone();
        let name = |call: &Call| &nest.graph.nodes[call.node].name;
        let open = self.open.borrow();
        let again = open
            .iter()
            .filter(|(_, tells)| tells.asked_again.load(SeqCst));
        all.extend(again.map(|(call, _)| name(call).clone()));
        for (call, within) in &*self.within.borrow() {
            if let Supplier::Graph(inner) = &nest.suppliers[call.node]
                && !told.contains(call)
            {
                all.extend(within.ledger.asked_again_in(inner, name(call)));
            }
        }
        all
    }
    /// The same of the graph that carries out the node of this name.
    fn asked_again_in(&self, nest: &Nest, name: &str) -> impl Iterator<Item = String> {
        let within = self.asked_again(nest, &BTreeSet::new()).into_iter();
        within.map(move |it| format!("{name}/{it}"))
    }
    /// What the calls of a node count as if those that are open are cut off now.
    fn count(&self, node: usize) -> Count {
        let mut count = self.counts.borrow().get(node).copied().unwrap_or_default();
        let within = self.within.borrow();
        let of_node = Call { node, number: 0 }..=Call {
            node,
            number: usize::MAX,
        };
        for (call, tells) in self.open.borrow().range(of_node) {
            let within_did_nothing = within.get(call).is_some_and(|it| it.ledger.is_clean());
            match within_did_nothing || tells.did_nothing.load(SeqCst) {
                true => count.no_effect += 1,
                false => count.may_have_acted += 1,
            }
        }
        count
    }
    /// Whether it is sure that nothing was done, and the caller got nothing.
    pub fn is_clean(&self) -> bool {
        let last_open = self.open.borrow().keys().last().map_or(0, |it| it.node + 1);
        let nodes = self.counts.borrow().len().max(last_open);
        let mut counts = (0..nodes).map(|node| self.count(node));
        !self.given.get() && counts.all(|count| count.completed + count.may_have_acted == 0)
    }
}

/// Counts a call, also one that is dropped before its end.
struct Open<'a>(&'a Ledger, Call);
impl<'a> Open<'a> {
    fn new(ledger: &'a Ledger, call: Call, tells: Arc<Tells>) -> Self {
        ledger.open.borrow_mut().insert(call, tells);
        Self(ledger, call)
    }
    fn ended(self, how: impl FnOnce(&mut Count)) {
        let Self(ledger, call) = self;
        ledger.open.borrow_mut().remove(&call);
        let mut counts = ledger.counts.borrow_mut();
        let nodes = counts.len().max(call.node + 1);
        counts.resize(nodes, Count::default());
        how(&mut counts[call.node]);
    }
}

/// What stopped a run, and at which call.
#[derive(Clone)]
struct Fault(Option<Call>, Box<Stop>);

/// Retain the cause while the final report is pending. A host deadline
/// can interrupt the wait, in which case use the counts known at cutoff.
enum Origin {
    Here(Fault),
    // A call can announce failure before it can return a diagnostic.
    // Keep that return available while its siblings finish draining.
    Announced(Call, Rc<std::cell::OnceCell<Fault>>),
    Within(PendingReport),
}
#[derive(Clone)]
struct PendingReport {
    call: Call,
    origin: Rc<Origin>,
}
impl PendingReport {
    fn fault(&self, nest: &Nest, ledger: &Ledger) -> Fault {
        let Supplier::Graph(inner) = &nest.suppliers[self.call.node] else {
            unreachable!("only graph calls have nested reports")
        };
        let within = ledger.within.borrow();
        let child = &within[&self.call];
        let report = child.report.clone().unwrap_or_else(|| {
            let fault = match &*self.origin {
                Origin::Here(fault) => fault.clone(),
                Origin::Announced(call, details) => details
                    .get()
                    .cloned()
                    .unwrap_or_else(|| Fault::new(Some(*call), Stop::of(Cause::Call))),
                Origin::Within(next) => next.fault(inner, &child.ledger),
            };
            child.ledger.tell(inner, fault.0, *fault.1)
        });
        let ending = child.ledger.ending(&report.stop);
        let mut stop = report.into_stop(ending);
        stop.no_effect = child.ledger.is_clean();
        Fault::new(Some(self.call), stop)
    }
}
/// How a run ended, if not in success, and its report.
type Ended = Result<(), (Ending, Box<Report>)>;

/// Carries out the graph of `nest` once. `input` gives the caller's values, then none.
/// An error says that the input broke off. `out` takes the output and can cancel the run.
///
/// By default each producing invocation gets one receiving invocation. An independent
/// node takes each occurrence in a fresh call. A shared node uses one call across all
/// sources. A corresponding or shared call whose binding takes one value
/// waits until everything that leads to its node has ended in success. A program can
/// write an answer and fail after that. One of which that is not known waits in the
/// same way, except for what comes straight from the caller. What a call gives waits
/// for its end too, unless it is known to be a series or goes straight to the caller.
/// A call in a graph within also waits for what leads to that graph. The first
/// failure stops the run. Nothing begins or repeats. An open call whose input has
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
    if nest.complete_only {
        return Err((
            Ending::Refused,
            Report::refused(Stop::said(
                Cause::Host,
                "this graph was checked with complete input and must use those values",
            )),
        ));
    }
    run_from(nest, calls, pace, ledger, Comes::CALLER, input, out).await
}

struct InputRoom {
    bytes: usize,
    // Minimum simultaneous retention after each complete prefix, before
    // closing the caller. Indexed from the empty prefix.
    held: Vec<usize>,
}

// One graph call reads an occurrence, carries it to every receiver, then
// reads the next. If i occurrences have arrived and j have been carried,
// at most one more can be between read and carry. The remaining occurrences
// still wait at the entrance. Minimize over possible splits to avoid adding
// charges for queues that need not be full at the same time.
fn add_child(held: &mut [usize], child: &[usize], prefix: &[usize], ahead: usize) {
    let total = prefix[held.len() - 1];
    let mut options = VecDeque::<(usize, usize)>::new();
    for i in 1..held.len() {
        // j=i-1 also bounds j=i since child retention never decreases.
        // The cost at i for j is child[j] + prefix[i] - prefix[j+1].
        // Add the unread suffix to compare candidates at different i.
        let suffix = total - prefix[i];
        let cost = child[i - 1].saturating_add(suffix);
        while options.back().is_some_and(|&(_, old)| old >= cost) {
            options.pop_back();
        }
        options.push_back((i, cost));
        while options[0].0 < i.saturating_sub(ahead) {
            options.pop_front();
        }
        held[i] = held[i].saturating_add(options[0].1.saturating_sub(suffix));
    }
}

#[test]
fn nested_queues_charge_each_occurrence_at_most_once_per_path() {
    for prefix in [[0usize, 1, 2, 3, 4, 5], [0, 6, 7, 19, 20, 22]] {
        for copies in 0..=3 {
            let child = prefix.map(|n| n * copies);
            for ahead in [1, 2, 4, usize::MAX] {
                let mut got = prefix;
                add_child(&mut got, &child, &prefix, ahead);
                for i in 1..got.len() {
                    let least = (0..i)
                        .filter(|j| i - j - 1 <= ahead)
                        .map(|j| child[j] + prefix[i] - prefix[j + 1])
                        .min()
                        .unwrap();
                    assert_eq!(got[i], prefix[i] + least);
                }
            }
        }
    }
}

fn waits_for_input(nest: &Nest, needs: &Needs, spare: usize, at: usize) -> bool {
    let graph = &nest.graph;
    let takes = nest.suppliers[at].takes();
    let places = needs.call[at];
    !graph.nodes[at].independent()
        && places != 0
        && needs.kept(graph, at) == 0
        && !matches!(takes, Takes::Nothing | Takes::UniqueNames)
        && (!needs.comes[at].begins(takes) || spare < places)
}

#[derive(Clone, Copy, Default)]
struct Forwarded {
    // Copies of the enclosing input across all producing invocations.
    copies: usize,
    // Largest guaranteed batch from one producing invocation in bytes.
    largest: usize,
}

// A graph can guarantee deliveries even when no ordinary binding
// gives anything. Track a batch through graph outputs without expanding
// the paths or assuming that different producers' queues overlap.
// Return (copies of each input at the output, largest required queue).
fn forwarded_room(
    nest: &Nest,
    needs: &Needs,
    spare: usize,
    bytes: usize,
    largest_value: usize,
) -> (usize, usize) {
    let graph = &nest.graph;
    let mut due = vec![Forwarded::default(); graph.nodes.len()];
    let mut copies = usize::from(graph.passes);
    // All deliveries from the same producer precede the closing of
    // any of its feeds. Add only queues that must wait for that close.
    let retaining = |from: Option<usize>, to: usize| {
        needs.part(graph, from, to) == 0 && waits_for_input(nest, needs, spare, to)
    };
    let held = graph
        .first
        .iter()
        .filter(|&&at| retaining(None, at))
        .count();
    let mut peak = bytes.saturating_mul(held);
    for &at in &graph.first {
        due[at] = Forwarded {
            copies: 1,
            largest: bytes,
        };
    }
    for &at in &graph.order {
        let incoming = due[at];
        if incoming.copies == 0 {
            continue;
        }
        let node = &graph.nodes[at];
        let batch = if node.independent() {
            largest_value
        } else if node.shared() {
            bytes.saturating_mul(incoming.copies)
        } else {
            incoming.largest
        };
        if node.shared() && waits_for_input(nest, needs, spare, at) {
            // A shared invocation also retains arrivals from other sources.
            peak = peak.max(batch);
        }
        let Supplier::Graph(child) = &nest.suppliers[at] else {
            continue;
        };
        let inner = child.needs(needs.comes[at]);
        let local = needs.call[at].saturating_sub(inner.others());
        let (factor, room) = forwarded_room(child, &inner, spare.max(local), batch, largest_value);
        peak = peak.max(room);
        if factor == 0 {
            continue;
        }
        let total = incoming.copies.saturating_mul(factor);
        let given = batch.saturating_mul(factor);
        if node.answers {
            copies = copies.saturating_add(total);
        }
        let mut waiting = 0;
        for &to in &node.feeds {
            let next = &mut due[to];
            next.copies = next.copies.saturating_add(total);
            next.largest = next.largest.max(given);
            waiting += usize::from(retaining(Some(at), to));
        }
        // Even if the last receiver can drain immediately, the last
        // guaranteed occurrence must first be enqueued beside the other
        // copies. Its order is unknown. Every JSON value takes a byte.
        let extra = given > 0
            && node
                .feeds
                .last()
                .is_some_and(|&to| !retaining(Some(at), to));
        peak = peak.max(
            given
                .saturating_mul(waiting)
                .saturating_add(usize::from(extra)),
        );
    }
    (copies, peak)
}

// OG-024. A lower bound from direct input alone. A receiver that
// cannot get a turn until closure holds the entire prefix. A graph
// can also pass those very same values to such a receiver inside it.
fn room_for_input(
    nest: &Nest,
    required: &Needs,
    spare: usize,
    values: &[JsonValue],
    ahead: usize,
) -> InputRoom {
    let graph = &nest.graph;
    let retains = |at: usize| {
        required.part(graph, None, at) == 0 && waits_for_input(nest, required, spare, at)
    };
    let held = graph.first.iter().filter(|&&at| retains(at)).count();
    // carry sends to the caller first, then feeds in order. If the
    // last edge retains nothing it still needs room for its enqueue
    // alongside every earlier copy that cannot yet be released.
    let extra = usize::from(graph.first.last().map_or(graph.passes, |&at| !retains(at)));
    let mut prefix = vec![0usize];
    for value in values {
        prefix.push(prefix.last().unwrap().saturating_add(value.text().len()));
    }
    let mut retained: Vec<_> = prefix
        .iter()
        .map(|bytes| bytes.saturating_mul(held))
        .collect();
    let mut unavoidable = 0;
    for &at in &graph.first {
        let Supplier::Graph(child) = &nest.suppliers[at] else {
            continue;
        };
        // An independent invocation sees one occurrence, even for an array.
        let inputs = if graph.nodes[at].independent() {
            let Some(largest) = values.iter().max_by_key(|v| v.text().len()) else {
                continue;
            };
            std::slice::from_ref(largest)
        } else {
            values
        };
        let inner = child.needs(required.comes[at]);
        // A turn fits either inside this reservation or in an enclosing
        // graph (Places::get). Do not assume that peaks coincide.
        let local = required.call[at].saturating_sub(inner.others());
        let room = room_for_input(child, &inner, spare.max(local), inputs, ahead);
        unavoidable = unavoidable.max(room.bytes);
        if !graph.nodes[at].independent() && !retains(at) {
            // Without a reserved turn the receiver may drain its channel
            // into a local backlog of arbitrary length while it waits.
            let ready = required.call[at] == 0
                || required.kept(graph, at) > 0
                || required.part(graph, None, at) > 0;
            let bound = if ready { ahead } else { usize::MAX };
            add_child(&mut retained, &room.held, &prefix, bound);
        }
    }
    for (i, value) in values.iter().enumerate() {
        let enqueue = value.text().len().saturating_mul(held + extra);
        unavoidable = unavoidable.max(retained[i].saturating_add(enqueue));
    }
    InputRoom {
        bytes: unavoidable.max(retained[values.len()]),
        held: retained,
    }
}

impl crate::Complete {
    /// Execute with the values used for planning in their original order.
    ///
    /// # Errors
    /// As for [run].
    pub async fn run<C: Calls>(
        &self,
        calls: &C,
        pace: Pace,
        ledger: &Ledger,
        out: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Ended {
        let required = self.nest.needs(Comes::COMPLETE);
        let capacity = if pace.at_once == 0 {
            required.least()
        } else {
            pace.at_once
        };
        let spare = capacity.saturating_sub(required.others());
        let unavoidable = room_for_input(&self.nest, &required, spare, &self.values, pace.ahead);
        let bytes = self.values.iter().map(|v| v.text().len());
        let total = bytes.clone().fold(0usize, usize::saturating_add);
        let (_, forwarded) = forwarded_room(
            &self.nest,
            &required,
            spare,
            total,
            bytes.max().unwrap_or_default(),
        );
        if unavoidable.bytes.max(forwarded) > pace.size.0 {
            return Err((
                Ending::Refused,
                Report::refused(Stop::said(Cause::Host, pace.size.1)),
            ));
        }
        let mut values = self.values.iter();
        run_from(
            &self.nest,
            calls,
            pace,
            ledger,
            Comes::COMPLETE,
            async || Ok(values.next().cloned()),
            out,
        )
        .await
    }
}

async fn run_from<C: Calls>(
    nest: &Nest,
    calls: &C,
    pace: Pace,
    ledger: &Ledger,
    comes: Comes,
    input: impl AsyncFnMut() -> Result<Option<JsonValue>, Stop>,
    out: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
) -> Ended {
    nest.check_calls(pace.calls)
        .map_err(|report| (Ending::Refused, report))?;
    let needs = nest.needs(comes);
    let capacity = if pace.at_once == 0 {
        needs.least()
    } else {
        pace.at_once
    };
    if capacity < needs.least() {
        return Err((
            Ending::Refused,
            Report::refused(Stop::said(
                Cause::Host,
                "there are too few places for the open calls of this graph",
            )),
        ));
    }
    let places = Places::new(capacity, &needs);
    let waiting = Rc::default();
    let whole = Whole {
        nest,
        needs,
        calls,
        pace,
        until: pace.time.map(|(time, _)| Instant::now() + time),
        places,
        waiting: &waiting,
        made: Rc::default(),
        ledger,
        stopped: Arc::default(),
        reported: Rc::default(),
        to_caller: true,
        outer: None,
        waits_with: None,
        around: None,
        parent: None,
        reads_until: Rc::default(),
    };
    whole.run(input, out).await
}

/// A nested failure can precede its report while completed calls drain.
/// Wake each enclosing run with the call that will supply that report.
struct Parent {
    call: Call,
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
    places: Rc<Places>,
    /// How many bytes the values have that wait in all the graphs.
    waiting: &'a Rc<Cell<usize>>,
    /// How many calls the run has made that this is a part of.
    made: Rc<Cell<usize>>,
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
    /// The enclosing node whose incoming edges the calls within must wait for (OG-029).
    waits_with: Option<(&'a Flow<'a>, usize)>,
    /// Tells whether the run stopped that this one is a part of.
    around: Option<watch::Receiver<bool>>,
    parent: Option<Rc<Parent>>,
    /// In all the graphs together: the caller can still take until then what a call
    /// gave that has failed since.
    reads_until: Rc<Cell<Option<Instant>>>,
}
impl<C: Calls> Whole<'_, C> {
    async fn run(
        &self,
        input: impl AsyncFnMut() -> Result<Option<JsonValue>, Stop>,
        out: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Ended {
        let ended = Once::new(self).until_it_ends(input, out).await;
        let Err(Fault(call, stop)) = ended else {
            return Ok(());
        };
        let ending = self.ledger.ending(&stop);
        Err((ending, self.ledger.tell(self.nest, call, *stop)))
    }

    async fn time_is_up(&self) {
        match self.until {
            Some(until) => tokio::time::sleep_until(until).await,
            None => std::future::pending().await,
        }
    }
    async fn waiting_too_long(&self) {
        if self.parent.is_none()
            && let Some(clock) = self.calls.wait_limit()
        {
            clock.elapsed().await;
        } else {
            std::future::pending().await
        }
    }
    fn too_long(&self) -> Fault {
        let why = self.pace.time.map_or("its time is up", |(_, why)| why);
        Fault::new(None, Stop::said(Cause::Host, why))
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
    fn new(call: Option<Call>, stop: Stop) -> Self {
        Self(call, Box::new(stop))
    }
    fn declined(call: Call) -> Self {
        Self::new(
            Some(call),
            Stop::said(
                Cause::NotTaken,
                "it said it took no more input before taking all of its values",
            ),
        )
    }
    fn around() -> Self {
        let why = "the run that it is a part of has stopped";
        Self::new(None, Stop::said(Cause::Cancelled, why))
    }
}

/// What a run knows of one node. Everything else is of one call.
#[derive(Default)]
struct State {
    /// The edges to it that have not ended (OG-028). A call that needs all of its
    /// input waits for them.
    edges: Cell<usize>,
    ended: Notify,
    /// Who can still make a call here, or give one of a shared node a value: the
    /// caller, nodes that can have another call, and calls that have not handed over
    /// everything. An edge can stay open for longer.
    givers: Cell<usize>,
    /// Its own calls that are not over.
    calls: Cell<usize>,
    /// It has had a call.
    called: Cell<bool>,
    /// It gets no other call.
    settled: Cell<bool>,
    /// The one call of a shared node, while something can come to it.
    shared: RefCell<Option<Rc<Receiver>>>,
    /// The places that are kept for that call.
    kept: RefCell<Option<Held>>,
    /// Its calls that wait for a place, one after another.
    line: tokio::sync::Mutex<()>,
}
/// A call that values can be given to.
struct Receiver {
    call: Call,
    /// Its binding is known to take one value and to use it (OG-030).
    unary: bool,
    way: Way,
    incoming: Rc<Incoming>,
}
impl Nest {
    pub(crate) fn can_open(&self, at: usize) -> bool {
        let node = &self.graph.nodes[at];
        !node.independent() && !node.fed_by_node && self.suppliers[at].can_open()
    }
}

/// A call ready for scheduling. An open stream can still be waiting for its first value.
struct Due {
    first_pending: bool,
    call: Call,
    values: mpsc::Receiver<Waiting>,
    incoming: Rc<Incoming>,
    held: Option<Held>,
}

/// How values go from call to call in one run.
struct Flow<'a> {
    nest: &'a Nest,
    needs: &'a Needs,
    ledger: &'a Ledger,
    around: Option<(&'a Flow<'a>, usize)>,
    nodes: Vec<State>,
    /// Those that have not begun.
    due: RefCell<VecDeque<Due>>,
    answers: RefCell<Option<Way>>,
    waits: Waits<'a>,
    ahead: usize,
    /// How many calls the run has made, and how many it can make.
    made: &'a Cell<usize>,
    most: (usize, &'static str),
    /// One stop for all graphs of this invocation.
    all_stopped: Arc<AtomicBool>,
    stopped: watch::Sender<bool>,
    heard: watch::Sender<Option<Heard>>,
    reads_until: &'a Cell<Option<Instant>>,
}
impl Flow<'_> {
    fn edges(&self, from: Option<usize>) -> Edges<'_> {
        let graph = &self.nest.graph;
        let (feeds, answers) = match from {
            None => (&graph.first, graph.passes),
            Some(at) => (&graph.nodes[at].feeds, graph.nodes[at].answers),
        };
        let feed = |to: &usize| Feed {
            to: *to,
            call: RefCell::default(),
            held: RefCell::default(),
            counts: Cell::new(true),
        };
        Edges {
            flow: self,
            from,
            feeds: feeds.iter().map(feed).collect(),
            answers: self.answers.borrow().clone().filter(|_| answers),
            left_out: Cell::default(),
        }
    }

    /// Makes a call due. Only the run begins it.
    fn make(
        &self,
        node: usize,
        held: Option<Held>,
        first_pending: bool,
    ) -> Result<Rc<Receiver>, Fault> {
        let call = self.ledger.number(node);
        let (most, why) = self.most;
        if self.made.get() >= most {
            return Err(Fault::new(Some(call), Stop::said(Cause::Host, why)));
        }
        self.made.update(|made| made + 1);
        let state = &self.nodes[node];
        state.called.set(true);
        state.calls.update(|calls| calls + 1);
        for to in &self.nest.graph.nodes[node].feeds {
            self.nodes[*to].givers.update(|givers| givers + 1);
        }
        let incoming = Rc::new(Incoming {
            tells: Arc::new(Tells {
                stopped: self.all_stopped.clone(),
                run: Some((call, self.heard.clone())),
                ..Tells::default()
            }),
            ..Incoming::default()
        });
        let (way, values) = Way::new(self.ahead);
        self.due.borrow_mut().push_back(Due {
            first_pending,
            call,
            values,
            incoming: incoming.clone(),
            held,
        });
        Ok(Rc::new(Receiver {
            call,
            unary: self.nest.suppliers[node].takes() == Takes::One,
            way,
            incoming,
        }))
    }

    /// The call that a value on this edge belongs to.
    fn receiver(&self, feed: &Feed, first_pending: bool) -> Result<Rc<Receiver>, Fault> {
        let state = &self.nodes[feed.to];
        let node = &self.nest.graph.nodes[feed.to];
        if node.independent() {
            // The producer can still create more calls after this one.
            return self.make(feed.to, feed.held.take(), false);
        }
        if node.shared() {
            if let Some(call) = &*state.shared.borrow() {
                return Ok(call.clone());
            }
            let call = self.make(feed.to, state.kept.take(), first_pending)?;
            state.shared.replace(Some(call.clone()));
            self.settle(feed.to)?;
            return Ok(call);
        }
        if let Some(call) = &*feed.call.borrow() {
            return Ok(call.clone());
        }
        let call = self.make(feed.to, feed.held.take(), first_pending)?;
        feed.call.replace(Some(call.clone()));
        // Whatever else it gives goes there.
        self.gives_no_more(feed)?;
        Ok(call)
    }
    fn gives_no_more(&self, feed: &Feed) -> Result<(), Fault> {
        match feed.counts.replace(false) {
            true => self.one_giver_less(feed.to),
            false => Ok(()),
        }
    }
    fn one_giver_less(&self, at: usize) -> Result<(), Fault> {
        let state = &self.nodes[at];
        state.givers.update(|givers| givers - 1);
        if state.givers.get() > 0 {
            return Ok(());
        }
        if !state.called.get() && self.nest.graph.nodes[at].called_on_empty() {
            // As if the caller had called it directly, and given nothing (OG-026).
            self.make(at, state.kept.take(), false)?.incoming.is_whole();
        }
        if let Some(call) = state.shared.take() {
            call.incoming.is_whole();
        }
        self.settle(at)
    }
    /// The node gets no other call, so it makes none at the nodes that it feeds, but
    /// for those of its calls that are not over.
    fn settle(&self, at: usize) -> Result<(), Fault> {
        let state = &self.nodes[at];
        if state.settled.replace(true) {
            return Ok(());
        }
        state.kept.take();
        let mut feeds = self.nest.graph.nodes[at].feeds.iter();
        feeds.try_for_each(|to| self.one_giver_less(*to))
    }

    /// One edge to this node has ended, and that is no failure (OG-028).
    fn edge_ended(&self, at: usize) {
        self.nodes[at].edges.update(|edges| edges - 1);
        self.look_for_end(at);
    }
    fn look_for_end(&self, at: usize) {
        let state = &self.nodes[at];
        if state.edges.get() > 0 {
            return;
        }
        state.ended.notify_waiters();
        if state.calls.get() == 0 {
            let feeds = self.nest.graph.nodes[at].feeds.iter();
            feeds.for_each(|to| self.edge_ended(*to));
        }
    }
    /// Every edge to this node has ended, and to the graphs that it is in. Their input
    /// can have closed long before.
    async fn edges_end(&self, at: usize) {
        let mut next: Option<(&Flow<'_>, usize)> = Some((self, at));
        while let Some((flow, at)) = next {
            let state = &flow.nodes[at];
            while state.edges.get() > 0 {
                state.ended.notified().await;
            }
            next = flow.around;
        }
    }
}

/// One edge, for the values of one call or of the caller.
struct Feed {
    to: usize,
    /// The corresponding call for this producing invocation.
    call: RefCell<Option<Rc<Receiver>>>,
    /// The places for that call.
    held: RefCell<Option<Held>>,
    /// Whether it still counts as one of the givers there.
    counts: Cell<bool>,
}
/// Where the values of an output go. If this is gone and not everything was
/// [delivered](Self::delivered), something went wrong.
struct Edges<'a> {
    flow: &'a Flow<'a>,
    from: Option<usize>,
    feeds: Vec<Feed>,
    answers: Option<Way>,
    /// A value did not go to the caller, so no later one goes there without it.
    left_out: Cell<bool>,
}
impl Edges<'_> {
    fn stopped(&self) -> bool {
        *self.flow.stopped.borrow()
    }
    /// Takes from `held` what is for the calls that have to be open beside this one.
    fn hold_places(&self, held: &mut Held) {
        let Flow { nest, needs, .. } = self.flow;
        for feed in &self.feeds {
            let part = needs.part(&nest.graph, self.from, feed.to);
            feed.held.replace((part > 0).then(|| held.part(part)));
        }
    }
    /// Gives back those of calls that were not made.
    fn give_back(&self) {
        for feed in &self.feeds {
            feed.held.take();
        }
    }
    /// The producer has succeeded, and this place has all of its values.
    fn delivered(&self, feed: &Feed) -> Result<(), Fault> {
        if self.stopped() {
            return Ok(());
        }
        if let Some(call) = feed.call.take() {
            call.incoming.is_whole();
        }
        feed.held.take();
        self.flow.gives_no_more(feed)
    }
    fn all_delivered(&self) -> Result<(), Fault> {
        self.feeds.iter().try_for_each(|feed| self.delivered(feed))
    }
    /// Nothing more comes from here, and that is no failure.
    fn end(self) {
        if self.stopped() {
            return;
        }
        match self.from {
            None => (self.feeds.iter()).for_each(|feed| self.flow.edge_ended(feed.to)),
            Some(at) => {
                self.flow.nodes[at].calls.update(|calls| calls - 1);
                self.flow.look_for_end(at);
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
        self.flow.waits.add(value.text().len())
    }
    async fn answer(&self, value: &JsonValue) -> Result<(), Fault> {
        if let Some(answers) = &self.answers
            && !self.left_out.get()
        {
            // Without a caller the run stops anyway. After a stop, one who does not
            // read keeps no call from its end.
            let mut stopped = self.flow.stopped.subscribe();
            let gives_up = async {
                let _ = stopped.wait_for(|stopped| *stopped).await;
                if let Some(until) = self.flow.reads_until.get() {
                    tokio::time::sleep_until(until).await;
                }
            };
            tokio::select! { biased;
                sent = answers.send(value, value.text().len(), &self.flow.waits) => {
                    sent.map_err(|stop| {
                        self.left_out.set(true);
                        Fault::new(None, stop)
                    })?;
                }
                () = gives_up => self.left_out.set(true),
            }
        }
        Ok(())
    }
    async fn send(&self, feed: &Feed, value: &JsonValue) -> Result<(), Fault> {
        // What a call still gives after a stop begins nothing (OG-053).
        if self.stopped() {
            return Ok(());
        }
        let to = self.flow.receiver(feed, false)?;
        let mut stopped = self.flow.stopped.subscribe();
        let taken = tokio::select! { biased;
            _ = stopped.wait_for(|stopped| *stopped) => return Ok(()),
            sent = to.way.send(value, value.text().len(), &self.flow.waits) => {
                sent.map_err(|stop| Fault::new(Some(to.call), stop))?
            }
        };
        if !taken {
            return Err(Fault::new(Some(to.call), Stop::not_taken()));
        }
        // Only a successful enqueue counts. A reservation may still be
        // waiting for room. Match the opposite order in takes_no_more.
        let tells = &to.incoming.tells;
        let prior = tells.waiting.fetch_add(1, SeqCst);
        // A unary call with a possible second arrival waits for all edges.
        // Its first value still counts here. A second one stops the
        // run now, before another call or input poll overtakes it (OG-030).
        if prior != 0 && to.unary {
            return Err(Fault::new(Some(to.call), Stop::several()));
        }
        if tells.closed.load(SeqCst) {
            return Err(Fault::declined(to.call));
        }
        if self.flow.nest.graph.nodes[feed.to].independent() {
            // Only after the enqueue succeeds. Completion of this input
            // neither ends this edge nor allows other groups to close.
            to.incoming.is_whole();
        }
        Ok(())
    }
    async fn feed(&self, value: &JsonValue) -> Result<(), Fault> {
        for feed in &self.feeds {
            self.send(feed, value).await?;
        }
        Ok(())
    }
    /// The producer succeeded before these held outputs were released.
    /// Each place can finish as soon as its own final delivery succeeds.
    async fn last(&self, value: &JsonValue) -> Result<(), Fault> {
        let sends = self.feeds.iter().map(|feed| async move {
            self.send(feed, value).await?;
            self.delivered(feed)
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

/// One run.
struct Once<'a, C> {
    whole: &'a Whole<'a, C>,
    nest: &'a Nest,
    ledger: &'a Ledger,
    flow: Flow<'a>,
    first_failure: watch::Sender<Option<Rc<Origin>>>,
}
impl<'a, C: Calls> Once<'a, C> {
    fn new(whole: &'a Whole<'a, C>) -> Self {
        let graph = &whole.nest.graph;
        let nodes: Vec<_> = graph.nodes.iter().map(|_| State::default()).collect();
        let feeds = graph.nodes.iter().flat_map(|node| &node.feeds);
        for to in graph.first.iter().chain(feeds) {
            nodes[*to].edges.update(|edges| edges + 1);
            nodes[*to].givers.update(|givers| givers + 1);
        }
        Self {
            whole,
            nest: whole.nest,
            ledger: whole.ledger,
            flow: Flow {
                nest: whole.nest,
                needs: &whole.needs,
                ledger: whole.ledger,
                around: whole.waits_with,
                nodes,
                due: RefCell::default(),
                answers: RefCell::default(),
                waits: Waits {
                    limit: whole.calls.wait_limit(),
                    now: whole.waiting,
                    most: whole.pace.size,
                },
                ahead: whole.pace.ahead,
                made: &whole.made,
                most: whole.pace.calls,
                all_stopped: whole.stopped.clone(),
                stopped: watch::Sender::new(false),
                heard: watch::Sender::new(None),
                reads_until: &whole.reads_until,
            },
            first_failure: watch::Sender::new(None),
        }
    }

    async fn until_it_ends(
        &self,
        mut input: impl AsyncFnMut() -> Result<Option<JsonValue>, Stop>,
        mut out: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Fault> {
        let graph = &self.nest.graph;
        let (answers, mut answered) = Way::new(self.whole.pace.ahead);
        self.flow.answers.replace(Some(answers));
        let needs = &self.whole.needs;
        // A place that holds enough was chosen for this run before.
        let mut held = self.whole.places.turn(needs.start()).await;
        for (at, node) in self.flow.nodes.iter().enumerate() {
            // A reservation also authorizes early dispatch. A shared
            // unary call has none and must still wait for every edge.
            let count = needs.kept(graph, at);
            if count > 0 {
                node.kept.replace(Some(held.part(count)));
            }
        }
        let from_caller = self.flow.edges(None);
        from_caller.hold_places(&mut held);
        let caller = async move {
            // Poll the caller first so a ready failure or cancellation wins.
            // Keep the same read pending while eligible suppliers can speak.
            let mut first = true;
            loop {
                let mut read = pin!(input());
                let next = poll_fn(|cx| {
                    let value = read.as_mut().poll(cx);
                    if first && value.is_pending() && !self.whole.stopped.load(SeqCst) {
                        first = false;
                        for feed in &from_caller.feeds {
                            if self.flow.needs.comes[feed.to].open_caller()
                                && self.flow.nest.can_open(feed.to)
                            {
                                // Use the ordinary receiver. Later values reach
                                // this very call and only OG-057 closes it.
                                self.flow.receiver(feed, true)?;
                            }
                        }
                    }
                    value.map_err(|stop| Fault::new(None, stop))
                })
                .await?;
                first = false;
                let Some(value) = next else { break };
                if self.whole.stopped.load(SeqCst) {
                    std::future::pending::<()>().await;
                }
                from_caller.carry(value).await?;
            }
            from_caller.all_delivered()?;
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
        let mut calls = FuturesUnordered::new();
        let mut cuts = BTreeMap::new();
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
        let mut around = pin!(self.whole.around_stops().fuse());
        let mut time = pin!(self.whole.time_is_up().fuse());
        let mut expired = pin!(self.whole.waiting_too_long().fuse());
        let (mut caller, mut caller_gets) = (pin!(caller.fuse()), pin!(caller_gets));
        let (mut came, mut given) = (false, false);
        let (mut fault, mut until) = (None, Instant::now());
        let mut failure = self.first_failure.subscribe();
        let mut heard = self.flow.heard.subscribe();
        let mut awaiting = None;
        let details = Rc::new(std::cell::OnceCell::new());
        // An upstream break can be known before the next read resolves,
        // including while a previous value still waits for room (OG-038).
        let mut broken = pin!(self.input_breaks_off());
        loop {
            if came && calls.is_empty() && self.flow.due.borrow().is_empty() {
                // Nothing else can come to the caller.
                self.flow.answers.take();
                if given {
                    if self.whole.parent.is_none()
                        && fault.is_none()
                        && awaiting.is_none()
                        && self
                            .whole
                            .calls
                            .wait_limit()
                            .is_some_and(|clock| clock.expired.get())
                    {
                        return Err(Fault::new(
                            None,
                            Stop::said(Cause::Host, "the allowed wait has elapsed"),
                        ));
                    }
                    break;
                }
            }
            let waits = fault.is_some() || awaiting.is_some();
            let mut returned_by = None;
            let mut cancelled = false;
            let found = tokio::select! { biased;
                _ = failure.wait_for(Option::is_some), if !waits => None,
                _ = heard.wait_for(Option::is_some), if !waits => None,
                () = &mut around, if self.first_failure.borrow().is_none() => {
                    // Its own input is what it waits for too, and a call that a value of
                    // another one can still make.
                    let nothing_left = came
                        && self.flow.nodes.iter().all(|node| node.settled.get())
                        && self.flow.due.borrow().is_empty()
                        && cuts.keys().all(|call| self.is_at_work(*call));
                    if nothing_left {
                        // It ends as it would have. A graph within hears of it too.
                        self.stops();
                    }
                    (!nothing_left).then(Fault::around)
                }
                stop = &mut broken, if !came && !waits => Some(Fault::new(None, stop)),
                // Check an expired wait before another delivery or dispatch
                // can remove the evidence, after already reported failures.
                () = &mut expired, if !waits => Some(Fault::new(None,Stop::said(Cause::Host,
                    "the allowed wait has elapsed"))),
                ended = &mut caller_gets, if !given => {
                    given = true;
                    ended.is_break().then(|| {
                        // Without a word, that is how a caller cancels (OG-039).
                        cancelled = true;
                        self.stops();
                        calls.clear();
                        Fault::new(None, Stop::said(Cause::Cancelled, "nobody takes its output"))
                    })
                }
                Some(ended) = calls.next() => Result::ok(ended).and_then(|(call, ended): (Call, Result<(), Fault>)| {
                    cuts.remove(&call);
                    returned_by = Some(call);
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
                // Only what was asked above can have made one, so nobody has to wake this.
                due = poll_fn(|_| match self.flow.due.borrow_mut().pop_front() {
                    Some(due) => Poll::Ready(due),
                    None => Poll::Pending,
                }), if !waits => {
                    let (call, edges) = (due.call, self.flow.edges(Some(due.call.node)));
                    let (made, cut) = abortable(async move { (call, self.call(due, edges).await) });
                    cuts.insert(call, cut);
                    calls.push(made);
                    None
                }
                () = &mut time, if !waits => Some(self.whole.too_long()),
                () = tokio::time::sleep_until(until), if waits => {
                    // Not for a caller who does not read either.
                    calls.clear();
                    given = true;
                    None
                }
            };
            // A delivery or child can fail while a different node returns
            // in the same poll. Keep the first cause and, for a child, wait
            // for its report while completed calls drain.
            if fault.is_none() {
                let pending = self.first_failure.borrow().clone();
                let heard = (*self.flow.heard.borrow()).filter(|_| !cancelled);
                let found = match heard {
                    Some(Heard::Declined(call)) => Some(Fault::declined(call)),
                    _ => found,
                };
                let (within, found) = match (pending.as_deref(), heard) {
                    (Some(Origin::Within(child)), _) => (Some(child.call), found),
                    (Some(Origin::Here(cause)), _) if !cancelled => (None, Some(cause.clone())),
                    // It returns why, now that nobody waits for its values.
                    (_, Some(Heard::Failed(call))) => (Some(call), found),
                    _ => (None, found),
                };
                if awaiting.is_none() && (within.is_some() || found.is_some()) {
                    until = Instant::now() + self.whole.pace.patience;
                    if let Some(Heard::Failed(call)) = heard {
                        // The call still has to return, and to say why.
                        let half = self.whole.pace.patience / 2;
                        self.flow.reads_until.set(Some(Instant::now() + half));
                        self.tell_around(Origin::Announced(call, details.clone()));
                    }
                    if within.is_none()
                        && let Some(cause) = &found
                    {
                        self.publish(cause);
                    }
                    self.stops();
                    // What has not begun does not begin any more.
                    self.flow.due.borrow_mut().clear();
                    self.not_going_on(&cuts).for_each(AbortHandle::abort);
                    caller.set(Fuse::terminated());
                    came = true;
                    awaiting = within;
                }
                if let Some(found) = found
                    && (awaiting.is_none() || returned_by == awaiting || cancelled)
                {
                    if returned_by.is_some()
                        && returned_by == awaiting
                        && matches!(heard, Some(Heard::Failed(_)))
                    {
                        let _ = details.set(found.clone());
                    }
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
        if fault.is_none()
            && let Some(Heard::Failed(call)) = *self.flow.heard.borrow()
        {
            // It said so, and did not return in time.
            return Err(Fault::new(Some(call), Stop::of(Cause::Call)));
        }
        fault.map_or(Ok(()), Err)
    }

    /// Only the outer graph listens to the host. Inner graphs share the stop.
    async fn input_breaks_off(&self) -> Stop {
        match self.whole.outer.is_none() {
            true => self.whole.calls.input_breaks_off().await,
            false => std::future::pending().await,
        }
    }

    /// Only a real fault can originate a report. Dropping a child because
    /// forwarding its output failed must not replace the forwarding fault.
    fn publish(&self, cause: &Fault) {
        self.whole.stopped.store(true, SeqCst);
        if !self.whole.reported.get() {
            let origin = Origin::Here(cause.clone());
            self.first_failure.send_replace(Some(Rc::new(origin)));
            self.tell_around(Origin::Here(cause.clone()));
        }
    }
    /// All runs around hear of it now, so that they have one time to end. Each waits for
    /// the report of its call. `cause` is what it has if that does not come in time.
    fn tell_around(&self, cause: Origin) {
        if self.whole.reported.replace(true) {
            return;
        }
        let mut next = self.whole.parent.as_deref();
        let mut origin = Rc::new(cause);
        while let Some(parent) = next {
            let report = PendingReport {
                call: parent.call,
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
        self.flow.stopped.send_replace(true);
        self.ledger.settle_handoffs();
    }
    /// The receiver has its complete input or has ended input itself.
    /// Values and an end can still be queued after all edges have ended.
    fn is_at_work(&self, call: Call) -> bool {
        let open = self.ledger.open.borrow();
        open.get(&call)
            .is_some_and(|tells| tells.takes_no_more.load(SeqCst))
    }
    /// The calls that a stop ends: those that have not begun, and those that wait for
    /// further values. What is not here is a call that may act already, or a graph,
    /// which stops by itself.
    fn not_going_on<'n>(
        &self,
        calls: &'n BTreeMap<Call, AbortHandle>,
    ) -> impl Iterator<Item = &'n AbortHandle> {
        let goes_on = |call: &Call| {
            let is_graph = matches!(self.nest.suppliers[call.node], Supplier::Graph(_));
            let heard = *self.flow.heard.borrow();
            let returns = matches!(heard, Some(Heard::Failed(failed)) if failed == *call);
            let is_open = || self.ledger.open.borrow().contains_key(call);
            self.is_at_work(*call) || returns || is_graph && is_open()
        };
        let calls = calls.iter();
        calls.filter_map(move |(call, cut)| (!goes_on(call)).then_some(cut))
    }

    async fn call(&self, due: Due, edges: Edges<'_>) -> Result<(), Fault> {
        let (call, at) = (due.call, due.call.node);
        let node = &self.nest.graph.nodes[at];
        let supplier = &self.nest.suppliers[at];
        let (takes, gives) = (supplier.takes(), supplier.gives());
        let mut input = Input {
            first: VecDeque::new(),
            more: Some(due.values),
            tells: due.incoming.tells.clone(),
            incoming: due.incoming,
        };
        let whole = self.whole;
        let unused = matches!(takes, Takes::Nothing | Takes::UniqueNames);
        let mut held = VecDeque::new();
        let mut comes = |(value, size): (JsonValue, Size)| match takes {
            Takes::One if !held.is_empty() => Err(Fault::new(Some(call), Stop::several())),
            Takes::UniqueNames if value.has_duplicate_names() => {
                Err(Fault::new(Some(call), Stop::duplicate_names()))
            }
            // Nobody uses it, so it waits for nothing.
            _ if unused => Ok(()),
            _ => {
                held.push_back((value, size));
                Ok(())
            }
        };
        if !due.first_pending
            && let Some(first) = input.take().await
        {
            comes(first)?;
            if node.independent() {
                // The sender enqueues exactly one occurrence and drops its way.
                input.more = None;
            }
        }
        let (places, mut turn) = (whole.needs.call[at], due.held);
        if places == 0 {
            turn = Some(whole.places.turn(0).await);
        }
        if turn.is_none() && !node.independent() {
            // One that takes several begins with the first, if there is room for it
            // beside those that still give. Every other one waits until whoever leads
            // to its node has ended well.
            let begins = whole.needs.comes[at].begins(takes);
            while turn.is_none() && input.more.is_some() {
                tokio::select! { biased;
                    value = input.take() => value.map_or(Ok(()), &mut comes)?,
                    early = whole.places.early_turn(places), if begins => turn = Some(early),
                }
            }
            if !begins {
                self.flow.edges_end(at).await;
            } else if matches!(supplier, Supplier::Graph(_)) && turn.is_none() {
                // A call in it can wait for the others that lead here. So it leaves room
                // for them.
                turn = tokio::select! { biased;
                    early = whole.places.early_turn(places) => Some(early),
                    () = self.flow.edges_end(at) => None,
                };
            }
        }
        let mut turn = match turn {
            Some(turn) => turn,
            None => {
                // Even a call with no values can be waiting for a place.
                let _waiting = whole.calls.wait_limit().map(WaitLimit::track);
                let _first = self.flow.nodes[at].line.lock().await;
                whole.places.turn(places).await
            }
        };
        if unused {
            input.tells.waiting.store(0, SeqCst);
        }
        input.first = held;
        if whole.stopped.load(SeqCst) {
            // A failure in another visible graph is still being reported.
            // No new dispatch. Let that original failure stop this task.
            std::future::pending::<()>().await;
        }
        edges.hold_places(&mut turn);
        let open = Open::new(self.ledger, call, input.tells());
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
                let why = Fault::new(Some(call), Stop::said(Cause::Host, why));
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
                    false => !early || !edges.feeds.is_empty(),
                };
                if keeps {
                    let size = edges
                        .hold(&value)
                        .map_err(|stop| Fault::new(Some(call), stop))?;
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
                if unused && !self.whole.calls.forwards_input() {
                    // No input is used. The direct receiver need not
                    // read EOF to receive the ordinary stop grace period.
                    input.tells.takes_no_more.store(true, SeqCst);
                }
                let outer = self.whole.outer.unwrap_or(&node.name);
                let ended = self
                    .whole
                    .calls
                    .call(&self.nest.binding, node, outer, &mut input, give)
                    .await;
                drop(turn);
                ended
            }
            Supplier::Graph(nest) => self.graph(call, nest, turn, &mut input, give).await,
        };
        edges.give_back();
        if input.tells.asked_again.load(SeqCst) {
            let mut again = self.ledger.asked_again.borrow_mut();
            again.insert(node.name.clone());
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
                return Err(Fault::new(Some(call), stop));
            }
        }
        input
            .finish()
            .map_err(|stop| Fault::new(Some(call), stop))?;
        if held_back.is_empty() {
            edges.all_delivered()?;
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
        edges.end();
        Ok(())
    }

    /// Runs the graph that carries out this call, with the places that it has.
    async fn graph(
        &self,
        call: Call,
        nest: &Nest,
        held: Held,
        input: &mut Input,
        mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        let within = Within::default();
        let ledger = within.ledger.clone();
        self.ledger.within.borrow_mut().insert(call, within);
        let node = &self.nest.graph.nodes[call.node];
        let needs = nest.needs(self.whole.needs.comes[call.node]);
        let whole = Whole {
            nest,
            places: self.whole.places.within(held, &needs),
            needs,
            calls: self.whole.calls,
            pace: self.whole.pace,
            until: None,
            waiting: self.whole.waiting,
            made: self.whole.made.clone(),
            ledger: &ledger,
            stopped: self.whole.stopped.clone(),
            reported: self.whole.reported.clone(),
            to_caller: self.whole.to_caller && node.feeds.is_empty(),
            outer: (self.whole.outer).or(Some(&node.name)),
            // A nested operation receives its independent input in full.
            // It still shares the parent's failure and stop signals.
            waits_with: (!node.independent()).then_some((&self.flow, call.node)),
            around: Some(self.flow.stopped.subscribe()),
            parent: Some(Rc::new(Parent {
                call,
                first_failure: self.first_failure.clone(),
                parent: self.whole.parent.clone(),
            })),
            reads_until: self.whole.reads_until.clone(),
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
        let mut within = self.ledger.within.borrow_mut();
        ended.map_err(|(ending, report)| {
            within.entry(call).or_default().report = Some(report.clone());
            let mut stop = report.into_stop(ending);
            stop.no_effect = ledger.is_clean();
            stop
        })?;
        // There can be many of them, and nothing else of it is told any more.
        within.remove(&call);
        let mut again = self.ledger.asked_again.borrow_mut();
        again.extend(ledger.asked_again_in(nest, &node.name));
        Ok(())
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
