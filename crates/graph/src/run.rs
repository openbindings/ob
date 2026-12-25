//! One run of a graph (OG-025 to OG-035).
use crate::{Cause, Count, Ending, Gives, Graph, Nest, Outcome, Report, Stop, Supplier, Takes};
use futures_util::{FutureExt, StreamExt, stream::FuturesUnordered};
use openbindings::JsonValue;
use std::{
    cell::{Cell, RefCell},
    ops::ControlFlow::{self, Break, Continue},
};
use tokio::sync::{Semaphore, mpsc};

/// How the host makes the call of a node.
pub trait Calls {
    /// Calls what the node at this place of the graph names, once, with the
    /// values of `input`, and gives `give` each output value in order. A break
    /// means that no more is wanted. Dropping this cancels the call as far as
    /// possible, and never lets its input look closed.
    ///
    /// # Errors
    /// How the call ended, if not in success. With [`Cause::Host`] it has not
    /// begun, and with [`Cause::NotTaken`] it left a value unread.
    fn call(
        &self,
        node: usize,
        input: &mut Input,
        give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> impl Future<Output = Result<(), Stop>>;
}

/// The input of one call.
pub struct Input {
    first: Option<JsonValue>,
    /// What else can come. None where the node takes one value.
    more: Option<mpsc::Receiver<JsonValue>>,
}
impl Input {
    /// The next value, or none once the input has closed.
    pub async fn next(&mut self) -> Option<JsonValue> {
        match (self.first.take(), &mut self.more) {
            (Some(first), _) => Some(first),
            (None, Some(more)) => more.recv().await,
            (None, None) => None,
        }
    }
    /// Whether it is known now that it has no more than one value.
    pub fn is_whole(&self) -> bool {
        self.more.is_none()
    }
}

/// What became of the calls of a run, for the report and for a host whose run is
/// cut off: a call that is open may have acted.
#[derive(Debug, Default)]
pub struct Ledger {
    counts: RefCell<Vec<(Count, usize)>>,
    /// The caller has got a value.
    given: Cell<bool>,
}
impl Ledger {
    fn change(&self, node: usize, change: impl FnOnce(&mut Count, &mut usize)) {
        let mut counts = self.counts.borrow_mut();
        let places = counts.len().max(node + 1);
        counts.resize(places, Default::default());
        let (count, open) = &mut counts[node];
        change(count, open);
    }
    /// The nodes of `graph` that were called.
    pub fn calls(&self, graph: &Graph) -> Vec<(String, Count)> {
        let counts = self.counts.borrow();
        (graph.nodes.iter().zip(counts.iter()))
            .map(|(node, (count, open))| {
                let may_have_acted = count.may_have_acted + open;
                (
                    node.name.clone(),
                    Count {
                        may_have_acted,
                        ..*count
                    },
                )
            })
            .filter(|(_, count)| *count != Count::default())
            .collect()
    }
    /// Whether it is sure that nothing was done, and the caller got nothing.
    pub fn is_clean(&self) -> bool {
        let clean =
            |(count, open): &(Count, usize)| count.completed + count.may_have_acted + open == 0;
        !self.given.get() && self.counts.borrow().iter().all(clean)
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

/// Carries out the graph of `nest`. `input` gives the caller's values, then none. `out`
/// takes the output, and a break of it stops the run. `at_once` calls that take
/// one value can be open at a time, and the others wait for their turn.
///
/// A node is called at most once in a run. One whose binding takes one value
/// waits until everything that leads to it has ended in success: a program can
/// write an answer and fail after that. The first thing that goes wrong stops
/// the run: every open call is dropped, nothing begins, nothing is repeated.
///
/// # Errors
/// The report of a run that did not end in success, and what the caller can rely on.
pub async fn run<C: Calls>(
    nest: &Nest,
    calls: &C,
    at_once: usize,
    ledger: &Ledger,
    input: impl AsyncFnMut() -> Option<JsonValue>,
    mut out: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
) -> Result<(), (Ending, Report)> {
    let graph = &nest.graph;
    let turns = Semaphore::new(at_once.max(1));
    let once = Once {
        nest,
        calls,
        turns: &turns,
        ledger,
    };
    let Err(Fault(node, stop)) = once.run(input, &mut out).await else {
        return Ok(());
    };
    let ending = match (ledger.is_clean(), stop.outcome) {
        (false, _) => Ending::Failed,
        (true, Some(Outcome::ContextRequired)) => Ending::ContextRequired,
        (true, _) => Ending::Refused,
    };
    let mut report = stop.at(node.map(|node| &*graph.nodes[node].name));
    report.calls = ledger.calls(graph);
    Err((ending, report))
}

struct Once<'a, C> {
    nest: &'a Nest,
    calls: &'a C,
    turns: &'a Semaphore,
    ledger: &'a Ledger,
}
/// Where the values of an output go. An edge ends once this is gone.
struct Edges {
    nodes: Vec<(usize, mpsc::Sender<JsonValue>)>,
    answers: Option<mpsc::Sender<JsonValue>>,
}
impl Edges {
    async fn carry(&self, value: JsonValue) -> Result<(), Fault> {
        // The caller first: what a slow node holds up is given already.
        if let Some(answers) = &self.answers {
            // It is gone only when the run is over.
            let _ = answers.send(value.clone()).await;
        }
        for (node, sender) in &self.nodes {
            if sender.send(value.clone()).await.is_err() {
                return Err(Fault(Some(*node), Stop::of(Cause::NotTaken)));
            }
        }
        Ok(())
    }
}

impl<C: Calls> Once<'_, C> {
    async fn run(
        &self,
        mut input: impl AsyncFnMut() -> Option<JsonValue>,
        out: &mut impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Fault> {
        let graph = &self.nest.graph;
        let (answers, mut answered) = mpsc::channel(1);
        let (senders, receivers): (Vec<_>, Vec<_>) =
            graph.nodes.iter().map(|_| mpsc::channel(1)).unzip();
        let edges = |nodes: &[usize], answer: bool| Edges {
            nodes: nodes.iter().map(|to| (*to, senders[*to].clone())).collect(),
            answers: answer.then(|| answers.clone()),
        };
        let from_caller = edges(&graph.first, graph.passes);
        let caller = async move {
            while let Some(value) = input().await {
                from_caller.carry(value).await?;
            }
            Ok(())
        };
        let mut caller = std::pin::pin!(caller.fuse());
        let nodes = receivers.into_iter().enumerate().map(|(at, values)| {
            let node = &graph.nodes[at];
            self.node(at, values, edges(&node.feeds, node.answers))
        });
        let mut nodes: FuturesUnordered<_> = nodes.collect();
        // From here only calls that go on hold the edges open.
        drop((senders, answers));
        let mut came = false;
        let ended = loop {
            tokio::select! { biased;
                Some(value) = answered.recv() => {
                    self.ledger.given.set(true);
                    if out(value).await.is_break() {
                        break Err(Fault(None, Stop::of(Cause::Host)));
                    }
                }
                ended = nodes.next(), if !nodes.is_empty() => {
                    if let Some(Err(fault)) = ended {
                        break Err(fault);
                    }
                }
                ended = &mut caller, if !came => {
                    came = true;
                    if let Err(fault) = ended {
                        break Err(fault);
                    }
                }
                else => break Ok(()),
            }
        };
        // Nothing of the run goes on, before anyone hears of its end.
        drop(nodes);
        // What a call gave before it failed is output all the same.
        while ended.is_err()
            && let Ok(value) = answered.try_recv()
        {
            self.ledger.given.set(true);
            if out(value).await.is_break() {
                break;
            }
        }
        ended
    }

    async fn node(
        &self,
        at: usize,
        mut values: mpsc::Receiver<JsonValue>,
        edges: Edges,
    ) -> Result<(), Fault> {
        let node = &self.nest.graph.nodes[at];
        let (takes, gives) = match &self.nest.suppliers[at] {
            Supplier::Binding(takes, gives) => (*takes, *gives),
            Supplier::Graph(_) => (Takes::NotSaid, Gives::NotSaid),
        };
        let first = values.recv().await;
        if first.is_none() && node.fed_by_node {
            return Ok(());
        }
        let mut turn = None;
        let mut input = if takes == Takes::One {
            if values.recv().await.is_some() {
                return Err(Fault(Some(at), Stop::of(Cause::Several)));
            }
            turn = self.turns.acquire().await.ok();
            Input { first, more: None }
        } else {
            Input {
                first,
                more: Some(values),
            }
        };
        let open = Open::new(self.ledger, at);
        let (mut kept, mut fault) = (Vec::new(), None);
        let ended = self.calls.call(at, &mut input, async |value| {
            if gives == Gives::One {
                kept.push(value);
            } else if let Err(why) = edges.carry(value).await {
                fault = Some(why);
                return Break(());
            }
            Continue(())
        });
        let ended = ended.await;
        drop(turn);
        match (fault, ended) {
            (Some(fault), _) => return Err(fault),
            (None, Ok(())) => open.ended(|count| count.completed += 1),
            (None, Err(stop)) => {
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
            Some(_) => Err(Fault(Some(at), Stop::of(Cause::NotTaken))),
            None => Ok(()),
        }
    }
}
