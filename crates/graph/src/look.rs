//! What is looked through before the first call (OG-016 to OG-023).
use crate::{Cause, Graph, Names, Report, Stop};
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
    Binding(Takes, Gives),
    /// A graph, by the key of its binding.
    Graph(String, Graph),
}
/// Who carries out what a node names.
pub trait Suppliers {
    /// # Errors
    /// Why the host has none for it, or knows already that a call would not do.
    /// With [`Cause::Graph`] the document has no such operation or dependency.
    fn find(&self, names: &Names) -> impl Future<Output = Result<Found, Stop>>;
}

/// A supplier with all that is within it.
#[derive(Clone, Debug)]
pub enum Supplier {
    Binding(Takes, Gives),
    Graph(Rc<Nest>),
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
}

/// The host's limits.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub nodes: usize,
    pub levels: usize,
    /// How many calls one graph may have open at a time.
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
    nest.flow(Flow::default(), &limits)?;
    Ok(nest)
}

struct Walk<'a, S> {
    suppliers: &'a S,
    limits: Limits,
    /// The bindings of the graphs that lead to the one that is looked at.
    path: Vec<String>,
    /// Every node that names the same has the same supplier (OG-017).
    seen: HashMap<Names, Supplier>,
}
impl<S: Suppliers> Walk<'_, S> {
    fn graph<'a>(
        &'a mut self,
        graph: Graph,
    ) -> Pin<Box<dyn Future<Output = Result<Nest, Box<Report>>> + 'a>> {
        Box::pin(async move {
            if self.path.len() > self.limits.levels {
                return Err(self.too_deep().at(None));
            }
            let (mut suppliers, mut nodes, mut levels) = (Vec::new(), graph.nodes.len(), 1);
            for node in &graph.nodes {
                let supplier = self.supplier(node).await?;
                if let Supplier::Graph(inner) = &supplier {
                    nodes = nodes.saturating_add(inner.nodes);
                    levels = levels.max(inner.levels + 1);
                }
                let limit = self.limits.nodes;
                if nodes > limit {
                    let why = format!("with it there are more than {limit} steps");
                    return Err(Stop::said(Cause::Host, why).at(Some(&node.name)));
                }
                if self.path.len() + levels - 1 > self.limits.levels {
                    return Err(self.too_deep().at(Some(&node.name)));
                }
                suppliers.push(supplier);
            }
            // Such a call begins as soon as a value comes, so none can wait for
            // the end of another.
            let waits = |supplier: &Supplier| {
                matches!(supplier, Supplier::Binding(Takes::One | Takes::Nothing, _))
            };
            let limit = self.limits.calls;
            if suppliers.iter().filter(|it| !waits(it)).count() > limit {
                let why = format!("more than {limit} steps would wait for values at the same time");
                return Err(Stop::said(Cause::Host, why).at(None));
            }
            Ok(Nest {
                graph,
                suppliers,
                nodes,
                levels,
            })
        })
    }

    fn too_deep(&self) -> Stop {
        let limit = self.limits.levels;
        let why = format!("more than {limit} graphs are inside one another");
        Stop::said(Cause::Host, why)
    }

    async fn supplier(&mut self, node: &crate::Node) -> Result<Supplier, Box<Report>> {
        if let Some(supplier) = self.seen.get(&node.names) {
            return Ok(supplier.clone());
        }
        let found = self.suppliers.find(&node.names).await;
        let supplier = match found.map_err(|stop| {
            // What is wrong with the graph itself is at no node (OG-036).
            let at = stop.cause != Cause::Graph;
            stop.at(at.then_some(&node.name))
        })? {
            Found::Binding(takes, gives) => Supplier::Binding(takes, gives),
            Found::Graph(binding, graph) => {
                if self.path.contains(&binding) {
                    let why = "it leads back to a graph that it is part of";
                    return Err(Stop::said(Cause::Loop, why).at(Some(&node.name)));
                }
                self.path.push(binding);
                let inner = self.graph(graph).await;
                self.path.pop();
                Supplier::Graph(Rc::new(inner.map_err(|report| report.within(&node.name))?))
            }
        };
        self.seen.insert(node.names.clone(), supplier.clone());
        Ok(supplier)
    }
}

/// What is known of the values that come to a graph.
#[derive(Clone, Copy, Default)]
struct Flow {
    several: bool,
    /// A call gives them, and not the caller of the outermost graph.
    from_a_call: bool,
}
impl Nest {
    /// Whether several values can come to its output (OG-023).
    fn flow(&self, mut input: Flow, limits: &Limits) -> Result<bool, Box<Report>> {
        let graph = &self.graph;
        // Each run gets one.
        input.several &= !graph.each;
        let mut comes = vec![false; graph.nodes.len()];
        for first in &graph.first {
            comes[*first] = input.several;
        }
        let mut answers = graph.passes && input.several;
        for at in &graph.order {
            let (node, several) = (&graph.nodes[*at], comes[*at]);
            let from_a_call = node.fed_by_node || input.from_a_call;
            let gives = match &self.suppliers[*at] {
                Supplier::Binding(Takes::One, _) if several => {
                    return Err(Stop::several().at(Some(&node.name)));
                }
                Supplier::Binding(Takes::NotSaid, _)
                    if from_a_call && !limits.unsaid_after_a_call =>
                {
                    let why = "its kind does not say how many values it takes, so it could act on a value of a step that then fails";
                    return Err(Stop::said(Cause::Host, why).at(Some(&node.name)));
                }
                Supplier::Binding(takes, gives) => match gives {
                    Gives::Several => true,
                    Gives::Each => several && *takes != Takes::Nothing,
                    Gives::One | Gives::NotSaid => false,
                },
                Supplier::Graph(inner) => {
                    let flow = Flow {
                        several,
                        from_a_call,
                    };
                    let gives = inner.flow(flow, limits);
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
}
