//! What is looked through before the first call (OG-016 to OG-023).
use crate::{Cause, Graph, Names, Outcome, Report, Stop, places::Comes};
use std::{collections::HashMap, pin::Pin, rc::Rc};

/// How many input values a binding takes in one call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Takes {
    /// At most one.
    One,
    /// Each as it comes.
    Several,
    /// It uses no input, so that whatever comes to it counts as taken.
    Nothing,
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
    Several,
    /// Its kind does not say.
    NotSaid,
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
    /// Whether its value moves on only once its call has ended well (OG-031).
    pub(crate) fn gives_one(&self) -> bool {
        matches!(
            self,
            Self::Binding(_, Gives::One) | Self::Binding(Takes::One | Takes::Nothing, Gives::Each)
        )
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
    /// Whether a binding whose kind does not say what it takes can follow a call.
    /// Such a call begins with the first value, and if it takes only one, then it
    /// can have acted on the word of a call that fails after that (OG-029).
    pub unsaid_after_a_call: bool,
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
    let calls = nest.needs(Comes::CALLER).least();
    if calls > limits.calls {
        let why = format!(
            "it needs {calls} calls that are open at the same time, and {} are allowed",
            limits.calls
        );
        return Err(Stop::said(Cause::Host, why).at(None));
    }
    let needs = |stop: &Stop| stop.outcome == Some(Outcome::ContextRequired);
    let not_allowed = nest.trouble(false, &limits, &|stop| !needs(stop));
    match not_allowed.or_else(|| nest.trouble(false, &limits, &needs)) {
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
                    Gives::Each => several && *takes != Takes::Nothing,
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
    /// `fed` says that a call gives what comes to this graph.
    fn trouble(
        &self,
        fed: bool,
        limits: &Limits,
        counts: &impl Fn(&Stop) -> bool,
    ) -> Option<Box<Report>> {
        let nodes = self.graph.nodes.iter().zip(&self.suppliers).enumerate();
        nodes.into_iter().find_map(|(at, (node, supplier))| {
            let fed = fed || node.fed_by_node;
            match supplier {
                Supplier::Graph(inner) => {
                    let report = inner.trouble(fed, limits, counts)?;
                    Some(report.within(&node.name))
                }
                Supplier::Binding(takes, _) => {
                    let known = self.troubles.iter().find(|(of, _)| *of == at);
                    let stop = match known {
                        Some((_, stop)) => stop.clone(),
                        None if *takes == Takes::NotSaid && fed && !limits.unsaid_after_a_call => {
                            let why = "its kind does not say how many values it takes, so it could act on a value of a step that then fails";
                            Stop::said(Cause::Host, why)
                        }
                        None => return None,
                    };
                    counts(&stop).then(|| stop.at(Some(&node.name)))
                }
            }
        })
    }
}
