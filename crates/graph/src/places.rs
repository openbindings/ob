//! How many calls have to be open at the same time, and who may open one (OG-032).
use crate::{Gives, Graph, Nest, Supplier, Takes};
use std::{cell::Cell, rc::Rc};
use tokio::sync::Notify;

/// What can come to a call, or to a graph.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Comes {
    any: bool,
    /// A value can come whose giver is still open.
    open: bool,
    /// Only the caller's own values come, through nothing but graphs. So whoever takes
    /// them can begin, also where nobody knows how many it takes (OG-029).
    straight: bool,
}
impl Comes {
    /// The caller is open until their input has closed.
    pub(crate) const CALLER: Self = Self {
        any: true,
        open: true,
        straight: true,
    };
    // The host already has the entire input. No open producer needs
    // progress from these receivers while it supplies more values.
    pub(crate) const COMPLETE: Self = Self {
        open: false,
        ..Self::CALLER
    };
    /// Only the open caller feeds this node, through zero or more graphs.
    pub(crate) fn open_caller(self) -> bool {
        self.straight && self.open
    }
    fn and(&mut self, other: Self) {
        self.straight = other.straight && !self.any;
        self.any |= other.any;
        self.open |= other.open;
    }
    /// Whether a call that takes this begins with the first value, and not only once
    /// every edge to its node has ended (OG-029).
    pub(crate) fn begins(self, takes: Takes) -> bool {
        takes == Takes::Several || takes == Takes::NotSaid && self.straight
    }
}

/// What the calls of a graph, and of those within it, need at its place. A call that
/// gives a series takes, as it begins, also the places of the calls that have to be
/// open beside it. So none of them waits for a place while its giver waits for it.
#[derive(Debug, Default)]
pub(crate) struct Needs {
    /// What comes to each node.
    pub(crate) comes: Vec<Comes>,
    /// How many places a call of each node takes, with those beside it.
    pub(crate) call: Vec<usize>,
    /// The nodes whose calls can begin while their giver is open.
    beside: Vec<bool>,
    /// The nodes that can give a value while they are open.
    gives: Vec<bool>,
    /// Whether the caller can.
    caller: bool,
    /// The places of the calls beside the caller.
    callers: usize,
    /// Those of shared calls, which can wait for any other call of the run.
    shared: usize,
    /// The most that one of the other calls takes.
    most: usize,
    /// Whether a call here waits for every edge that leads to it, and to the graphs
    /// that it is in (OG-029).
    waits: bool,
    /// What the calls of graphs hold in which one waits: for all of them, and for the
    /// last at each node, for which no other call has to end.
    waiting: (usize, usize),
    /// What the graph gives.
    out: Comes,
}
impl Needs {
    /// With so many places, every call gets one in the end. Those beside the caller
    /// end by themselves once the input has closed.
    pub(crate) fn least(&self) -> usize {
        let beside = self.callers.max(self.most);
        self.idle().saturating_add(beside).max(1)
    }
    /// How many can be held by calls that wait for others.
    fn idle(&self) -> usize {
        let (all, last) = self.waiting;
        self.shared.saturating_add(all - last)
    }
    /// What a run takes as it begins.
    pub(crate) fn start(&self) -> usize {
        self.callers.saturating_add(self.shared)
    }
    /// How many always have to be left for those that have all of their input.
    pub(crate) fn others(&self) -> usize {
        self.idle().saturating_add(self.most)
    }
    /// How many of the places of a call at `from`, or of the caller, are for the call
    /// that its values make at `to`.
    pub(crate) fn part(&self, graph: &Graph, from: Option<usize>, to: usize) -> usize {
        let gives = from.map_or(self.caller, |from| self.gives[from]);
        match gives && self.beside[to] && !graph.nodes[to].shared() {
            true => self.call[to],
            false => 0,
        }
    }
    /// What the one call of a shared node has kept for it from the beginning.
    pub(crate) fn kept(&self, graph: &Graph, at: usize) -> usize {
        match graph.nodes[at].shared() && self.beside[at] {
            true => self.call[at],
            false => 0,
        }
    }
}

impl Nest {
    /// The graphs within count as if they were written out here.
    pub(crate) fn needs(&self, comes: Comes) -> Needs {
        let graph = &self.graph;
        let start = Comes { any: true, ..comes };
        let (nodes, calls) = (graph.nodes.len(), self.most_calls());
        // For each graph in which a call waits, what the graphs in it hold.
        let mut within = vec![None; nodes];
        let mut needs = Needs {
            comes: vec![Comes::default(); nodes],
            call: vec![0; nodes],
            beside: vec![false; nodes],
            gives: vec![false; nodes],
            caller: start.open,
            ..Needs::default()
        };
        for first in &graph.first {
            needs.comes[*first].and(start);
        }
        if graph.passes {
            needs.out.and(start);
        }
        for at in &graph.order {
            let (node, supplier) = (&graph.nodes[*at], &self.suppliers[*at]);
            let comes = needs.comes[*at];
            needs.beside[*at] =
                comes.open && (node.independent() || comes.begins(supplier.takes()));
            // A single occurrence is complete at handoff. Inner graphs
            // can plan with closed input even when the producer stays open.
            if node.independent() {
                needs.comes[*at].open = false;
            }
            let gives = match supplier {
                Supplier::Binding(..) => {
                    needs.waits |= !node.independent() && !comes.begins(supplier.takes());
                    needs.call[*at] = 1;
                    Comes {
                        any: true,
                        // Only a series moves on before its call is over.
                        open: supplier.gives() == Gives::Several,
                        straight: false,
                    }
                }
                Supplier::Graph(inner) => {
                    let inner_needs = inner.needs(needs.comes[*at]);
                    if inner_needs.waits && !node.independent() {
                        needs.waits = true;
                        within[*at] = Some(inner_needs.waiting);
                    }
                    needs.call[*at] =
                        if !(node.independent() && comes.open) && inner_needs.start() == 0 {
                            0
                        } else {
                            inner_needs.least()
                        };
                    if needs.call[*at] == 0 {
                        // Its calls take theirs by themselves.
                        needs.most = needs.most.max(inner_needs.most);
                    }
                    Comes {
                        straight: false,
                        // It holds its places until its last value is taken.
                        open: inner_needs.out.open || needs.call[*at] > 0,
                        ..inner_needs.out
                    }
                }
            };
            needs.gives[*at] = gives.open;
            for next in &node.feeds {
                needs.comes[*next].and(gives);
            }
            if node.answers {
                needs.out.and(gives);
            }
        }
        for at in graph.order.iter().rev() {
            let feeds = graph.nodes[*at].feeds.iter();
            let parts = feeds.map(|to| needs.part(graph, Some(*at), *to));
            let beside = parts.fold(0, usize::saturating_add);
            if beside > 0
                && needs.call[*at] == 0
                && let Supplier::Graph(inner) = &self.suppliers[*at]
            {
                // While it holds places for others, its own calls wait for nobody's.
                needs.call[*at] = inner.needs(needs.comes[*at]).least();
            }
            needs.call[*at] = needs.call[*at].saturating_add(beside);
            // Only a graph with a reservation or one sharing the outer
            // pool can tie up places before the edges end. Otherwise
            // early_turn already protects the room for ordinary turns.
            if let Some(inner) = within[*at]
                && (needs.beside[*at] || needs.call[*at] == 0)
            {
                // With no places of its own, those in it take theirs here.
                let (all, last) = match needs.call[*at] {
                    0 => inner,
                    places => (places, places),
                };
                let (here, one) = &mut needs.waiting;
                *here = here.saturating_add(all.saturating_mul(calls[*at]));
                *one = one.saturating_add(last);
            }
            let kept = needs.kept(graph, *at);
            needs.shared = needs.shared.saturating_add(kept);
            if kept == 0 {
                needs.most = needs.most.max(needs.call[*at]);
            }
        }
        let parts = graph.first.iter().map(|to| needs.part(graph, None, *to));
        needs.callers = parts.fold(0, usize::saturating_add);
        needs
    }
}

/// The places that nobody has. Those that a call of a graph holds are a set of their
/// own, for what is in it.
#[derive(Debug)]
pub(crate) struct Places {
    all: usize,
    free: Cell<usize>,
    /// How many are held by calls that began while more could come from calls that
    /// need a place too.
    early: Cell<usize>,
    others: usize,
    around: Option<(Rc<Self>, Held)>,
    changed: Rc<Notify>,
}
impl Places {
    pub(crate) fn new(all: usize, needs: &Needs) -> Rc<Self> {
        Rc::new(Self {
            all,
            free: all.into(),
            early: 0.into(),
            others: needs.others(),
            around: None,
            changed: Rc::default(),
        })
    }
    /// Those of a call that is a graph.
    pub(crate) fn within(self: &Rc<Self>, held: Held, needs: &Needs) -> Rc<Self> {
        Rc::new(Self {
            all: held.count,
            free: held.count.into(),
            early: 0.into(),
            others: needs.others(),
            around: Some((self.clone(), held)),
            changed: self.changed.clone(),
        })
    }
    /// For a call that has all of its input.
    pub(crate) async fn turn(self: &Rc<Self>, count: usize) -> Held {
        self.first(count, false).await
    }
    /// For a call that waits for more. Whoever gives that needs a place too, so there
    /// is always room for one of the others.
    pub(crate) async fn early_turn(self: &Rc<Self>, count: usize) -> Held {
        self.first(count, true).await
    }
    async fn first(self: &Rc<Self>, count: usize, early: bool) -> Held {
        loop {
            let changed = self.changed.notified();
            if let Some(held) = self.get(count, early) {
                return held;
            }
            changed.await;
        }
    }
    fn get(self: &Rc<Self>, count: usize, early: bool) -> Option<Held> {
        let left = self.all.checked_sub(self.early.get().saturating_add(count));
        let enough = !early || count == 0 || left.is_some_and(|left| left >= self.others);
        if enough && self.free.get() >= count {
            self.free.update(|free| free - count);
            if early {
                self.early.update(|all| all + count);
            }
            return Some(Held {
                places: self.clone(),
                count,
                early,
            });
        }
        // One that has places of its own can do without those around it.
        self.around.as_ref()?.0.get(count, early || self.all > 0)
    }
}
/// So many places, until it is dropped.
#[derive(Debug)]
pub(crate) struct Held {
    places: Rc<Places>,
    count: usize,
    early: bool,
}
impl Held {
    /// These are given back by themselves.
    pub(crate) fn part(&mut self, count: usize) -> Self {
        debug_assert!(count <= self.count);
        self.count -= count;
        Self {
            places: self.places.clone(),
            count,
            early: self.early,
        }
    }
}
impl Drop for Held {
    fn drop(&mut self) {
        if self.count == 0 {
            return;
        }
        let places = &self.places;
        places.free.update(|free| free + self.count);
        if self.early {
            places.early.update(|early| early - self.count);
        }
        places.changed.notify_waiters();
    }
}
