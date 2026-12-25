//! One run of a graph (OG-025 to OG-035).
use crate::{Cause, Count, Ending, Nest, Node, Outcome, Report, Stop, Supplier, Takes};
use futures_util::{
    FutureExt, StreamExt,
    future::{AbortHandle, Fuse, abortable},
    stream::FuturesUnordered,
};
use openbindings::JsonValue;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    ops::ControlFlow::{self, Break, Continue},
    pin::{Pin, pin},
    rc::Rc,
    time::Duration,
};
use tokio::{
    sync::{Semaphore, SemaphorePermit, mpsc, watch},
    time::Instant,
};

/// How the host makes the call of a node whose supplier is a binding.
pub trait Calls {
    /// Calls what `node` names, once, with the values of `input`, and gives `give`
    /// each output value in order. A break means that no more is wanted. `outer` is
    /// the node of the outermost graph that leads here. Dropping this cancels the
    /// call as far as possible, and never lets its input look closed. That can take
    /// a while: a host waits for it before it says that the run has ended.
    ///
    /// # Errors
    /// How the call ended, if not in success. With [`Cause::Host`] it has not
    /// begun, and with [`Cause::NotTaken`] it left a value unread.
    fn call(
        &self,
        node: &Node,
        outer: &str,
        input: &mut Input,
        give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> impl Future<Output = Result<(), Stop>>;
}

/// The input of one call.
pub struct Input {
    first: VecDeque<JsonValue>,
    /// What else can come. None where all of it had come before the call began.
    more: Option<mpsc::Receiver<JsonValue>>,
    /// How many edges to the node have not ended.
    open: Rc<Cell<usize>>,
}
impl Input {
    /// The next value, or none once the input has closed.
    pub async fn next(&mut self) -> Option<JsonValue> {
        if let Some(first) = self.first.pop_front() {
            return Some(first);
        }
        let next = self.more.as_mut()?.recv().await;
        if next.is_none() && self.open.get() > 0 {
            // Something went wrong. That does not close the input (OG-033).
            std::future::pending::<()>().await;
        }
        next
    }
    /// Whether it is known now that no other value comes.
    pub fn is_whole(&self) -> bool {
        self.more.is_none() && self.first.is_empty()
    }
}

/// What a host allows a run.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// How many calls can be open at a time, in all the graphs together, as
    /// [`look`](crate::look) had it. A call whose values can all wait for it waits
    /// for its turn.
    pub at_once: usize,
    /// How long calls may go on after the run has stopped.
    pub patience: Duration,
}
/// How many values wait on the way to a node, and to the caller. A reader that is
/// slower holds back whoever gives them, and only then.
const HELD: usize = 64;

/// What became of the calls of a run. It outlives a run that is cut off.
#[derive(Debug, Default)]
pub struct Ledger {
    /// What the calls of each node counted as, and how many are open.
    counts: RefCell<Vec<(Count, usize)>>,
    /// The caller has got a value.
    given: Cell<bool>,
    /// The nodes whose suppliers are graphs, once they were called.
    within: RefCell<BTreeMap<usize, Within>>,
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
    fn change(&self, node: usize, change: impl FnOnce(&mut Count, &mut usize)) {
        let mut counts = self.counts.borrow_mut();
        let places = counts.len().max(node + 1);
        counts.resize(places, Default::default());
        let (count, open) = &mut counts[node];
        change(count, open);
    }
    fn is_open(&self, node: usize) -> bool {
        let counts = self.counts.borrow();
        counts.get(node).is_some_and(|(_, open)| *open > 0)
    }
    /// What the caller hears of a run of `nest` that was dropped.
    pub fn cancelled(&self, nest: &Nest) -> Box<Report> {
        self.stopped(nest, Stop::said(Cause::Cancelled, "it was cancelled"))
            .1
    }
    /// The same of a run that the host ended for a reason of its own, as its time.
    pub fn stopped(&self, nest: &Nest, stop: Stop) -> (Ending, Box<Report>) {
        (self.ending(&stop), self.tell(nest, None, stop))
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
        for (at, within) in &*self.within.borrow() {
            let inner = match (&within.report, &nest.suppliers[*at]) {
                // It is in the stop already.
                _ if node == Some(*at) => None,
                (Some(report), _) => Some((**report).clone()),
                (None, Supplier::Graph(nest)) if self.is_open(*at) => {
                    Some(*within.ledger.cancelled(nest))
                }
                _ => None,
            };
            report
                .within
                .extend(inner.map(|inner| (nodes[*at].name.clone(), inner)));
        }
        report
    }
    /// What the calls of a node count as if those that are open are cut off now.
    fn count(&self, node: usize) -> Count {
        let counts = self.counts.borrow();
        let (mut count, open) = counts.get(node).copied().unwrap_or_default();
        let within = self.within.borrow();
        match within.get(&node).is_some_and(|it| it.ledger.is_clean()) {
            true => count.no_effect += open,
            false => count.may_have_acted += open,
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
    fn new(ledger: &'a Ledger, node: usize) -> Self {
        ledger.change(node, |_, open| *open += 1);
        Self(ledger, node)
    }
    fn ended(self, how: impl FnOnce(&mut Count)) {
        self.0.change(self.1, |count, open| {
            *open -= 1;
            how(count);
        });
    }
}

/// What stopped a run, and at which node.
struct Fault(Option<usize>, Stop);
/// How a run ended, if not in success, and its report.
type Ended = Result<(), (Ending, Box<Report>)>;

/// Carries out the graph of `nest`, once, or for each value where its author wrote
/// `each`. `input` gives the caller's values, then none. An error of it says that
/// the input broke off. `out` takes the output, and a break of it cancels the run.
///
/// A node is called at most once in a run. One whose binding takes one value
/// waits until everything that leads to it has ended in success: a program can
/// write an answer and fail after that. The first thing that goes wrong stops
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
    let others = pace.at_once.saturating_sub(nest.reserved);
    let all = Semaphore::new(others.max(1));
    let whole = Whole {
        nest,
        calls,
        pace,
        turns: Turns {
            all: &all,
            own: None,
        },
        ledger,
        outer: None,
        around: None,
    };
    whole.run(input, out).await
}

/// The turns of calls that can wait.
#[derive(Clone, Copy)]
struct Turns<'a> {
    all: &'a Semaphore,
    /// One for the calls of a graph with `each` within another. All others can be
    /// taken, by those who wait for these calls.
    own: Option<&'a Semaphore>,
}
impl<'a> Turns<'a> {
    async fn next(&self) -> SemaphorePermit<'a> {
        let own = async {
            match self.own {
                Some(own) => own.acquire().await,
                None => std::future::pending().await,
            }
        };
        let turn = tokio::select! { biased; turn = self.all.acquire() => turn, turn = own => turn };
        turn.expect("nobody closes it")
    }
}

/// All of what one call of a graph does.
struct Whole<'a, C> {
    nest: &'a Nest,
    calls: &'a C,
    pace: Pace,
    turns: Turns<'a>,
    ledger: &'a Ledger,
    /// The node of the outermost graph that this one is in.
    outer: Option<&'a str>,
    /// Tells whether the run stopped that this one is a part of.
    around: Option<watch::Receiver<bool>>,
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
    /// How many edges to each node have not ended.
    open: Vec<Rc<Cell<usize>>>,
    stopped: watch::Sender<bool>,
}
/// Where the values of an output go. If this is gone without its [end](Self::end),
/// something went wrong.
struct Edges<'a> {
    nodes: Vec<(usize, mpsc::Sender<JsonValue>)>,
    answers: Option<mpsc::Sender<JsonValue>>,
    open: &'a [Rc<Cell<usize>>],
    stopped: &'a watch::Sender<bool>,
}
impl Edges<'_> {
    /// No value can come any more, and that is no failure (OG-028).
    fn end(self) {
        if !*self.stopped.borrow() {
            for (node, _) in &self.nodes {
                self.open[*node].update(|open| open - 1);
            }
        }
    }
    async fn carry(&self, value: JsonValue) -> Result<(), Fault> {
        // The caller first: what a slow node holds up is given already.
        if let Some(answers) = &self.answers {
            // Without a caller the run stops anyway.
            let _ = answers.send(value.clone()).await;
        }
        for (node, sender) in &self.nodes {
            let mut stopped = self.stopped.subscribe();
            // What a call still gives after a stop begins nothing (OG-053).
            let taken = tokio::select! { biased;
                _ = stopped.wait_for(|stopped| *stopped) => return Ok(()),
                sent = sender.send(value.clone()) => sent.is_ok(),
            };
            if !taken {
                return Err(Fault(Some(*node), Stop::not_taken()));
            }
        }
        Ok(())
    }
}

impl<'a, C: Calls> Once<'a, C> {
    fn new(whole: &'a Whole<'a, C>) -> Self {
        Self {
            whole,
            nest: whole.nest,
            ledger: whole.ledger,
            open: whole
                .nest
                .graph
                .nodes
                .iter()
                .map(|_| Rc::default())
                .collect(),
            stopped: watch::Sender::new(false),
        }
    }

    async fn until_it_ends(
        &self,
        mut input: impl AsyncFnMut() -> Result<Option<JsonValue>, Stop>,
        mut out: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Fault> {
        let graph = &self.nest.graph;
        let (answers, mut answered) = mpsc::channel(HELD);
        let (senders, receivers): (Vec<_>, Vec<_>) =
            graph.nodes.iter().map(|_| mpsc::channel(HELD)).unzip();
        let edges = |nodes: &[usize], answer: bool| {
            for to in nodes {
                self.open[*to].update(|open| open + 1);
            }
            Edges {
                nodes: nodes.iter().map(|to| (*to, senders[*to].clone())).collect(),
                answers: answer.then(|| answers.clone()),
                open: &self.open,
                stopped: &self.stopped,
            }
        };
        let from_caller = edges(&graph.first, graph.passes);
        let caller = async move {
            while let Some(value) = input().await.map_err(|stop| Fault(None, stop))? {
                from_caller.carry(value).await?;
            }
            from_caller.end();
            Ok(())
        };
        // By itself, so that a slow caller holds back nothing but its own values.
        let ledger = self.ledger;
        let caller_gets = async move {
            while let Some(value) = answered.recv().await {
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
        // From here only what goes on holds the edges open.
        drop((senders, answers));
        let mut around = pin!(self.whole.around_stops().fuse());
        let (mut caller, mut caller_gets) = (pin!(caller.fuse()), pin!(caller_gets));
        let (mut came, mut given) = (false, false);
        let (mut fault, mut until) = (None, Instant::now());
        while !(nodes.is_empty() && came && given) {
            let waits = fault.is_some() && !nodes.is_empty();
            let found = tokio::select! { biased;
                () = &mut around => {
                    let left = |(at, cut): (usize, &Option<_>)| cut.is_some() && !self.is_at_work(at);
                    let nothing_left = !cuts.iter().enumerate().any(left);
                    if nothing_left {
                        // It ends as it would have. A graph within hears of it too.
                        self.stopped.send_replace(true);
                    }
                    (!nothing_left).then(Fault::around)
                }
                ended = &mut caller_gets, if !given => {
                    given = true;
                    ended.is_break().then(|| {
                        // Without a word, that is how a caller cancels (OG-039).
                        nodes.clear();
                        Fault(None, Stop::said(Cause::Cancelled, "nobody takes its output"))
                    })
                }
                Some(ended) = nodes.next() => ended.ok().and_then(|(at, ended)| {
                    cuts[at] = None;
                    let within_stopped = |Fault(_, stop): &Fault| {
                        let report = stop.report.as_ref();
                        report.is_some_and(|report| report.stop.cause == Cause::Cancelled)
                    };
                    ended.err().map(|fault| match within_stopped(&fault) {
                        true => Fault::around(),
                        false => fault,
                    })
                }),
                ended = &mut caller, if !came => {
                    came = true;
                    ended.err()
                }
                () = tokio::time::sleep_until(until), if waits => {
                    nodes.clear();
                    None
                }
            };
            if let Some(found) = found
                && fault.is_none()
            {
                // Before anything is dropped: that must not look like an end.
                self.stopped.send_replace(true);
                self.not_going_on(&cuts).for_each(AbortHandle::abort);
                caller.set(Fuse::terminated());
                came = true;
                until = Instant::now() + self.whole.pace.patience;
                fault = Some(found);
            }
        }
        fault.map_or(Ok(()), Err)
    }

    /// Whether the node has all that it can get, and is called.
    fn is_at_work(&self, at: usize) -> bool {
        self.ledger.is_open(at) && self.open[at].get() == 0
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
        values: mpsc::Receiver<JsonValue>,
        edges: Edges<'_>,
    ) -> Result<(), Fault> {
        let node = &self.nest.graph.nodes[at];
        let supplier = &self.nest.suppliers[at];
        let takes = match supplier {
            Supplier::Binding(takes, _) => *takes,
            // Whatever its nodes give (OG-019).
            Supplier::Graph(_) => Takes::Several,
        };
        let gives_one = supplier.gives_one();
        let mut input = Input {
            first: VecDeque::new(),
            more: Some(values),
            open: self.open[at].clone(),
        };
        let first = input.next().await;
        if first.is_none() && node.fed_by_node {
            edges.end();
            return Ok(());
        }
        let mut held: VecDeque<_> = first.into_iter().collect();
        let mut turn = None;
        if !self.nest.live[at] {
            // Nobody who gives it a value is open then, so it holds up no one, and
            // it does not begin on the word of a call that then fails.
            while let Some(value) = input.next().await {
                if takes == Takes::One {
                    return Err(Fault(Some(at), Stop::several()));
                }
                held.push_back(value);
            }
            input.more = None;
            turn = Some(self.whole.turns.next().await);
        }
        if takes == Takes::Nothing {
            held.clear();
        }
        input.first = held;
        let open = Open::new(self.ledger, at);
        let (mut kept, mut fault) = (Vec::new(), None);
        let give = async |value| {
            if gives_one {
                if !kept.is_empty() {
                    let why = "it gave several values, and is known to give one";
                    fault = Some(Fault(Some(at), Stop::said(Cause::Host, why)));
                    return Break(());
                }
                kept.push(value);
            } else if let Err(why) = edges.carry(value).await {
                fault = Some(why);
                return Break(());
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
        match (fault, ended) {
            (Some(fault), _) => return Err(fault),
            (None, Ok(())) => open.ended(|count| count.completed += 1),
            (None, Err(mut stop)) => {
                if stop.no_effect && stop.outcome == Some(Outcome::Failed) {
                    // Whatever word its supplier has for it (OG-035).
                    stop.outcome = Some(Outcome::Refused);
                }
                match (stop.cause, stop.no_effect) {
                    (Cause::Host, _) => open.ended(|_| ()),
                    (_, true) => open.ended(|count| count.no_effect += 1),
                    (Cause::NotTaken, _) => open.ended(|count| count.completed += 1),
                    _ => open.ended(|count| count.may_have_acted += 1),
                }
                return Err(Fault(Some(at), stop));
            }
        }
        for value in kept {
            edges.carry(value).await?;
        }
        // Its own output has ended only when nothing can come for it any more.
        match input.next().await {
            Some(_) => Err(Fault(Some(at), Stop::not_taken())),
            None => {
                edges.end();
                Ok(())
            }
        }
    }

    /// Runs the graph that carries out the node at this place.
    async fn graph(
        &self,
        at: usize,
        nest: &Nest,
        input: &mut Input,
        mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        let within = Within::default();
        let ledger = within.ledger.clone();
        self.ledger.within.borrow_mut().insert(at, within);
        let one = Semaphore::new(1);
        let own = nest.graph.each.then_some(&one);
        let whole = Whole {
            nest,
            calls: self.whole.calls,
            pace: self.whole.pace,
            turns: Turns {
                own: own.or(self.whole.turns.own),
                ..self.whole.turns
            },
            ledger: &ledger,
            outer: (self.whole.outer).or(Some(&self.nest.graph.nodes[at].name)),
            around: Some(self.stopped.subscribe()),
        };
        let (sender, mut values) = mpsc::channel(1);
        let run = whole.within(input, sender);
        let give = async {
            while let Some(value) = values.recv().await {
                if give(value).await.is_break() {
                    return Err(Stop::of(Cause::Host));
                }
            }
            Ok(())
        };
        let (ended, ()) = tokio::try_join!(async { Ok(run.await) }, give)?;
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
