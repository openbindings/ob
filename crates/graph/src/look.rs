//! What is looked through before the first call (OG-016 to OG-023).
use crate::{Cause, Graph, Names, Outcome, Report, Stop, places::Comes};
use std::{collections::HashMap, pin::Pin, rc::Rc};

/// How many input values a binding takes in one call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Takes {
    /// At most one.
    One,
    /// Several, each as it comes.
    Several,
    /// It uses no input, so that whatever comes to it counts as taken.
    Nothing,
    /// The same, but only objects: another value cannot be sent.
    Objects,
    /// Its kind does not say.
    NotSaid,
}
/// How many output values it gives in one call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gives {
    /// At most one.
    One,
    /// At most one for each value that it takes.
    Each,
    /// A series, however many turn out to be in it.
    Several,
    /// Its kind does not say, or only the answer decides.
    NotSaid,
}

/// What is known of the caller's values before the first call.
#[derive(Clone, Copy, Debug, Default)]
pub struct Known {
    /// So many come at least.
    pub count: u8,
    /// One of them is no object.
    pub no_object: bool,
}
impl From<u8> for Known {
    fn from(count: u8) -> Self {
        Self {
            count,
            no_object: false,
        }
    }
}

/// The binding that the host has for an operation.
#[derive(Debug)]
pub enum Found {
    /// What is known of it, and why a call would not do, if the host knows that
    /// already.
    Binding(Takes, Gives, Option<Stop>),
    /// A graph, by the key of its binding.
    Graph(String, Graph),
}
/// Who carries out what a node names.
pub trait Suppliers {
    /// # Errors
    /// Why the host has none for it. With [`Cause::Graph`] the document has no
    /// such operation or dependency.
    fn find(&self, names: &Names) -> impl Future<Output = Result<Found, Stop>>;
}

/// A supplier with all that is within it.
#[derive(Clone, Debug)]
pub enum Supplier {
    Binding(Takes, Gives),
    Graph(Rc<Nest>),
}
impl Supplier {
    /// How many values one call can give. Only a series moves on before its call has
    /// ended well (OG-031).
    pub(crate) fn gives(&self) -> Gives {
        match self {
            // Whatever its nodes give (OG-019).
            Self::Graph(_) => Gives::Several,
            Self::Binding(takes, Gives::Each) => match takes {
                Takes::One | Takes::Nothing | Takes::Objects => Gives::One,
                Takes::Several => Gives::Several,
                Takes::NotSaid => Gives::NotSaid,
            },
            Self::Binding(_, gives) => *gives,
        }
    }
    pub(crate) fn takes(&self) -> Takes {
        match self {
            Self::Graph(_) => Takes::Several,
            Self::Binding(takes, _) => *takes,
        }
    }
}
/// A graph with the suppliers of its nodes.
#[derive(Debug)]
pub struct Nest {
    pub graph: Graph,
    /// In the order of the graph's nodes.
    pub suppliers: Vec<Supplier>,
    /// Its nodes and those of the graphs within it, each as often as it is used.
    pub nodes: usize,
    /// How many graphs are inside one another, this one included.
    pub levels: usize,
    /// The nodes whose calls would not do, and why.
    troubles: Vec<(usize, Stop)>,
}

/// The host's limits.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub nodes: usize,
    pub levels: usize,
    /// How many calls may be open at a time, in all the graphs together.
    pub calls: usize,
}

/// A node of which something is not known, so that values wait there (OG-051).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsaid {
    /// The nodes that lead to it, from the outside in, and itself.
    pub nodes: Vec<String>,
    pub takes: bool,
    pub gives: bool,
}

/// Looks through the graph of `binding` and every graph within it.
///
/// # Errors
/// The report of a run that is refused before its first call.
pub async fn look<S: Suppliers>(
    binding: &str,
    graph: Graph,
    suppliers: &S,
    limits: Limits,
) -> Result<Nest, Box<Report>> {
    look_with_input(binding, graph, suppliers, limits, 0).await
}

/// As [look], with what is known of the values already prepared for
/// this call. Use zero when unknown. Never read more to obtain a count.
///
/// # Errors
/// As for [look], including a step known to require multiple values
/// in a single call when its selected supplier accepts at most one, or
/// one that is no object when it accepts only objects.
pub async fn look_with_input<S: Suppliers>(
    binding: &str,
    graph: Graph,
    suppliers: &S,
    limits: Limits,
    known: impl Into<Known>,
) -> Result<Nest, Box<Report>> {
    let mut walk = Walk {
        suppliers,
        limits,
        path: vec![binding.to_owned()],
        seen: HashMap::new(),
    };
    let nest = walk.graph(graph).await?;
    // First what is wrong with the graph, then what the host does not allow. A
    // missing context comes last, as with it a new run can go on (OG-024).
    nest.flow(false)?;
    let known = known.into();
    if known.count != 0 {
        nest.returns(Known {
            count: known.count.min(2),
            ..known
        })?;
    }
    let calls = nest.needs(Comes::CALLER).least();
    if calls > limits.calls {
        let why = format!(
            "it needs {calls} calls that are open at the same time, and {} are allowed",
            limits.calls
        );
        return Err(Stop::said(Cause::Host, why).at(None));
    }
    let needs = |stop: &Stop| stop.outcome == Some(Outcome::ContextRequired);
    let not_allowed = nest.trouble(&|stop| !needs(stop));
    match not_allowed.or_else(|| nest.trouble(&needs)) {
        Some(report) => Err(report),
        None => Ok(nest),
    }
}

struct Walk<'a, S> {
    suppliers: &'a S,
    limits: Limits,
    /// The bindings of the graphs that lead to the one that is looked at.
    path: Vec<String>,
    /// Every node that names the same has the same supplier (OG-017).
    seen: HashMap<Names, (Supplier, Option<Stop>)>,
}
impl<S: Suppliers> Walk<'_, S> {
    fn graph<'a>(
        &'a mut self,
        graph: Graph,
    ) -> Pin<Box<dyn Future<Output = Result<Nest, Box<Report>>> + 'a>> {
        Box::pin(async move {
            let (mut suppliers, mut nodes, mut levels) = (Vec::new(), graph.nodes.len(), 1);
            let mut troubles = Vec::new();
            for (at, node) in graph.nodes.iter().enumerate() {
                let (supplier, trouble) = self.supplier(node).await?;
                troubles.extend(trouble.map(|stop| (at, stop)));
                if let Supplier::Graph(inner) = &supplier {
                    // One that was found at another place can lead too deep at this one.
                    self.fits(inner.levels, Some(inner), &node.name)?;
                    nodes = nodes.saturating_add(inner.nodes);
                    levels = levels.max(inner.levels + 1);
                }
                let limit = self.limits.nodes;
                if nodes > limit {
                    let why = format!("with it there are more than {limit} steps");
                    return Err(Stop::said(Cause::Host, why).at(Some(&node.name)));
                }
                suppliers.push(supplier);
            }
            Ok(Nest {
                graph,
                suppliers,
                nodes,
                levels,
                troubles,
            })
        })
    }

    /// Whether a graph at this node can have so many levels (OG-021).
    fn fits(&self, levels: usize, inner: Option<&Nest>, node: &str) -> Result<(), Box<Report>> {
        let limit = self.limits.levels;
        if self.path.len() + levels <= limit {
            return Ok(());
        }
        let why = format!("more than {limit} graphs are inside one another");
        let stop = Stop::said(Cause::Host, why);
        let left = limit.saturating_sub(self.path.len());
        Err(match inner.filter(|_| left > 0) {
            Some(inner) => inner.too_deep(left, &stop).within(node),
            None => stop.at(Some(node)),
        })
    }

    async fn supplier(
        &mut self,
        node: &crate::Node,
    ) -> Result<(Supplier, Option<Stop>), Box<Report>> {
        if let Some(supplier) = self.seen.get(&node.names) {
            return Ok(supplier.clone());
        }
        let found = self.suppliers.find(&node.names).await;
        let supplier = match found.map_err(|stop| {
            // What is wrong with the graph itself is at no node (OG-036).
            let at = stop.cause != Cause::Graph;
            stop.at(at.then_some(&node.name))
        })? {
            Found::Binding(takes, gives, trouble) => (Supplier::Binding(takes, gives), trouble),
            Found::Graph(binding, graph) => {
                if self.path.contains(&binding) {
                    let why = "it leads back to a graph that it is part of";
                    return Err(Stop::said(Cause::Loop, why).at(Some(&node.name)));
                }
                self.fits(1, None, &node.name)?;
                self.path.push(binding);
                let inner = self.graph(graph).await;
                self.path.pop();
                let inner = inner.map_err(|report| report.within(&node.name))?;
                (Supplier::Graph(Rc::new(inner)), None)
            }
        };
        self.seen.insert(node.names.clone(), supplier.clone());
        Ok(supplier)
    }
}

impl Nest {
    /// How many values a successful call must pass through when it
    /// receives at least `known`. Only distinguish zero, one and many.
    fn returns(&self, known: Known) -> Result<Known, Box<Report>> {
        let (input, no_object) = (known.count, known.no_object);
        // With `each`, every value has a run of its own, and all of them must succeed.
        let (input, runs) = match self.graph.each {
            true => (input.min(1), input),
            false => (input, 1),
        };
        // Only a single producer can establish this conflict. Keep a
        // separate total for values this graph must itself return.
        // Neither measure changes the runner's plan or starts a call.
        #[derive(Clone, Copy, Default)]
        struct Minimum {
            total: u8,
            together: u8,
            no_object: bool,
        }
        let graph = &self.graph;
        let mut due = vec![Minimum::default(); graph.nodes.len()];
        let mut answers = Known {
            count: if graph.passes { input } else { 0 },
            no_object: graph.passes && no_object,
        };
        for &at in &graph.first {
            due[at] = Minimum {
                total: input,
                together: input,
                no_object,
            };
        }
        for &at in &graph.order {
            let Minimum {
                total,
                together,
                no_object,
            } = due[at];
            if total == 0 {
                continue;
            }
            let node = &graph.nodes[at];
            let given = match &self.suppliers[at] {
                Supplier::Binding(Takes::One, _) if together > 1 => {
                    return Err(Stop::several().at(Some(&node.name)));
                }
                Supplier::Binding(Takes::Objects, _) if no_object => {
                    return Err(Stop::no_object().at(Some(&node.name)));
                }
                // Even a supplier giving at most one can be silent.
                Supplier::Binding(..) => continue,
                Supplier::Graph(inner) => {
                    let known = Known {
                        count: together,
                        no_object,
                    };
                    inner.returns(known).map_err(|r| r.within(&node.name))?
                }
            };
            let returned = given.count;
            if returned == 0 {
                continue;
            }
            // A guaranteed path through graphs passes every input. That
            // includes all paths through this node. Count those paths
            // together only when this graph itself returns the values.
            let all = total.max(returned);
            if node.answers {
                answers.count = (answers.count + all).min(2);
                answers.no_object |= given.no_object;
            }
            for &to in &node.feeds {
                due[to].total = (due[to].total + all).min(2);
                due[to].together = due[to].together.max(returned);
                due[to].no_object |= given.no_object;
            }
        }
        answers.count = (answers.count * runs).min(2);
        Ok(answers)
    }

    /// Tells `stop` of the first node that leads deeper than `levels`, of which this
    /// graph is one. It has more.
    fn too_deep(&self, levels: usize, stop: &Stop) -> Box<Report> {
        let mut nodes = self.graph.nodes.iter().zip(&self.suppliers);
        let deeper = nodes.find_map(|(node, supplier)| match supplier {
            Supplier::Graph(inner) if inner.levels >= levels => Some((node, inner)),
            _ => None,
        });
        let (node, inner) = deeper.expect("one of its nodes has the others");
        match levels {
            1 => stop.clone().at(Some(&node.name)),
            _ => inner.too_deep(levels - 1, stop).within(&node.name),
        }
    }

    /// Whether several values can come to its output, if several can come to it
    /// (OG-023).
    fn flow(&self, several: bool) -> Result<bool, Box<Report>> {
        let graph = &self.graph;
        // Each run gets one.
        let several = several && !graph.each;
        let mut comes = vec![false; graph.nodes.len()];
        for first in &graph.first {
            comes[*first] = several;
        }
        let mut answers = graph.passes && several;
        for at in &graph.order {
            let (node, several) = (&graph.nodes[*at], comes[*at]);
            let gives = match &self.suppliers[*at] {
                Supplier::Binding(Takes::One, _) if several => {
                    return Err(Stop::several().at(Some(&node.name)));
                }
                Supplier::Binding(takes, gives) => match gives {
                    Gives::Several => true,
                    Gives::Each => several && !matches!(takes, Takes::Nothing | Takes::Objects),
                    Gives::One | Gives::NotSaid => false,
                },
                Supplier::Graph(inner) => {
                    let gives = inner.flow(several);
                    let gives = gives.map_err(|report| report.within(&node.name))?;
                    gives || inner.graph.each && several
                }
            };
            answers |= node.answers && gives;
            for next in &node.feeds {
                comes[*next] |= gives;
            }
        }
        Ok(answers)
    }

    /// The first call, here or within, that would not do for a reason that `counts`.
    fn trouble(&self, counts: &impl Fn(&Stop) -> bool) -> Option<Box<Report>> {
        let nodes = self.graph.nodes.iter().zip(&self.suppliers).enumerate();
        nodes.into_iter().find_map(|(at, (node, supplier))| {
            if let Supplier::Graph(inner) = supplier {
                return Some(inner.trouble(counts)?.within(&node.name));
            }
            let (_, stop) = self.troubles.iter().find(|(of, _)| *of == at)?;
            counts(stop).then(|| stop.clone().at(Some(&node.name)))
        })
    }

    /// The nodes, here and within, whose bindings do not say what they take or give.
    pub fn unsaid(&self) -> Vec<Unsaid> {
        let mut unsaid = Vec::new();
        for (node, supplier) in self.graph.nodes.iter().zip(&self.suppliers) {
            let found = match supplier {
                Supplier::Graph(inner) => inner.unsaid(),
                Supplier::Binding(takes, gives) => {
                    let (takes, gives) = (*takes == Takes::NotSaid, *gives == Gives::NotSaid);
                    let nodes = Vec::new();
                    let one = (takes || gives).then_some(Unsaid {
                        nodes,
                        takes,
                        gives,
                    });
                    one.into_iter().collect()
                }
            };
            unsaid.extend(found.into_iter().map(|mut one| {
                one.nodes.insert(0, node.name.clone());
                one
            }));
        }
        unsaid
    }
}
