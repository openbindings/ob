//! How many calls have to be open at the same time, and who may open one (OG-032).
use crate::{Gives, Nest, Supplier, Takes};
use std::cell::Cell;
use tokio::sync::Notify;

/// What can come to a node, or to a graph.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Comes {
    any: bool,
    many: bool,
    /// A value can come whose giver is still open.
    open: bool,
    /// A call that can wait for a place leads to it.
    waits: bool,
    /// Only the caller's own values come, through nothing but graphs. So whoever takes
    /// them can begin, also where nobody knows how many it takes (OG-029).
    pub(crate) straight: bool,
}
impl Comes {
    /// The caller is open until their input has closed.
    pub(crate) const CALLER: Self = Self {
        any: true,
        many: true,
        open: true,
        waits: false,
        straight: true,
    };
    fn and(&mut self, other: Self) {
        self.straight = other.straight && !self.any;
        self.many |= other.many || self.any && other.any;
        self.any |= other.any;
        self.open |= other.open;
        self.waits |= other.waits;
    }
    /// Whether a call that takes this begins with the first value, and not only once
    /// everything that leads to it has ended (OG-029).
    pub(crate) fn begins(self, takes: Takes) -> bool {
        takes == Takes::Several || takes == Takes::NotSaid && self.straight
    }
}

/// What the calls of a graph, and of those within it, need at its place.
#[derive(Debug, Default)]
pub(crate) struct Needs {
    /// What comes to each node.
    pub(crate) comes: Vec<Comes>,
    /// How many places are kept for each node, and for what is within it.
    pub(crate) kept: Vec<usize>,
    all_kept: usize,
    /// Whether a call that has a place kept can wait for one that has none.
    beside: bool,
    gives: Comes,
}
impl Needs {
    /// With so many places, every call gets one in the end.
    pub(crate) fn least(&self) -> usize {
        self.all_kept
            .saturating_add(usize::from(self.beside))
            .max(1)
    }
    pub(crate) fn not_kept(&self, at_once: usize) -> usize {
        at_once.max(self.least()) - self.all_kept
    }
}

impl Nest {
    /// Whether whoever gives the values for the runs of this graph can still be open
    /// during one. A place is kept for that run then.
    pub(crate) fn keeps_one(&self, comes: Comes) -> bool {
        self.graph.each && comes.open
    }

    /// The graphs within count as if they were written out here.
    pub(crate) fn needs(&self, comes: Comes) -> Needs {
        let graph = &self.graph;
        let keeps_one = self.keeps_one(comes);
        let start = Comes {
            any: true,
            // Each run gets one value, and then its input has closed.
            many: comes.many && !graph.each,
            open: comes.open && !graph.each,
            waits: comes.waits && !keeps_one,
            straight: comes.straight,
        };
        let mut needs = Needs {
            comes: vec![Comes::default(); graph.nodes.len()],
            kept: vec![0; graph.nodes.len()],
            ..Needs::default()
        };
        for first in &graph.first {
            needs.comes[*first].and(start);
        }
        if graph.passes {
            needs.gives.and(start);
        }
        for at in &graph.order {
            let (node, comes) = (&graph.nodes[*at], needs.comes[*at]);
            let supplier = &self.suppliers[*at];
            let (kept, beside, gives) = match supplier {
                Supplier::Binding(takes, _) => {
                    let kept = comes.open && comes.begins(*takes);
                    let gives = Comes {
                        any: true,
                        many: supplier.gives() != Gives::One,
                        // Only a series moves on before its call is over.
                        open: supplier.gives() == Gives::Several,
                        waits: comes.waits || !kept,
                        straight: false,
                    };
                    (usize::from(kept), kept && comes.waits, gives)
                }
                Supplier::Graph(inner) => {
                    let inner = inner.needs(comes);
                    let gives = Comes {
                        straight: false,
                        ..inner.gives
                    };
                    (inner.all_kept, inner.beside, gives)
                }
            };
            needs.kept[*at] = kept;
            needs.all_kept = needs.all_kept.saturating_add(kept);
            needs.beside |= beside;
            for next in &node.feeds {
                needs.comes[*next].and(gives);
            }
            if node.answers {
                needs.gives.and(gives);
            }
        }
        if graph.each && comes.many {
            // One run gives while the next is still to come.
            needs.gives.many = true;
            needs.gives.open = true;
        }
        if keeps_one {
            // Whatever waits in a run has that place.
            needs.all_kept = needs.all_kept.saturating_add(1);
            needs.beside = comes.waits;
            needs.gives.waits = comes.waits;
        }
        needs
    }
}

/// The places that are kept for no one.
#[derive(Debug)]
pub(crate) struct Places {
    all: Cell<usize>,
    free: Cell<usize>,
    /// How many are held by calls whose input has not closed.
    early: Cell<usize>,
    changed: Notify,
}
impl Places {
    pub(crate) fn new(all: usize) -> Self {
        Self {
            all: all.into(),
            free: all.into(),
            early: 0.into(),
            changed: Notify::new(),
        }
    }
    /// These were kept, and nobody needs them any more.
    pub(crate) fn add(&self, places: usize) {
        self.all.update(|all| all + places);
        self.free.update(|free| free + places);
        self.changed.notify_waiters();
    }
    /// For a call that has all of its input. `own` is the place that is kept for the
    /// runs of the graph that it is in.
    pub(crate) async fn turn<'a>(&'a self, own: Option<&'a Cell<bool>>) -> Turn<'a> {
        self.first(|| {
            if self.free.get() > 0 {
                return Some(Held::Free);
            }
            own.filter(|taken| !taken.get()).map(Held::Own)
        })
        .await
    }
    /// For a call that waits for more. Whoever gives that needs a place too, so one
    /// always stays for the others.
    pub(crate) async fn early_turn(&self) -> Turn<'_> {
        let enough = || self.free.get() > 0 && self.early.get() + 1 < self.all.get();
        self.first(|| enough().then_some(Held::Early)).await
    }
    async fn first<'a>(&'a self, get: impl Fn() -> Option<Held<'a>>) -> Turn<'a> {
        loop {
            let changed = self.changed.notified();
            if let Some(held) = get() {
                match held {
                    Held::Own(taken) => taken.set(true),
                    Held::Free => self.free.update(|free| free - 1),
                    Held::Early => {
                        self.free.update(|free| free - 1);
                        self.early.update(|early| early + 1);
                    }
                }
                return Turn { places: self, held };
            }
            changed.await;
        }
    }
}
/// A place, until it is dropped.
pub(crate) struct Turn<'a> {
    places: &'a Places,
    held: Held<'a>,
}
#[derive(Clone, Copy)]
enum Held<'a> {
    Free,
    Early,
    Own(&'a Cell<bool>),
}
impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let places = self.places;
        match self.held {
            Held::Own(taken) => taken.set(false),
            Held::Free => places.free.update(|free| free + 1),
            Held::Early => {
                places.free.update(|free| free + 1);
                places.early.update(|early| early - 1);
            }
        }
        places.changed.notify_waiters();
    }
}
