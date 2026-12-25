//! What is looked through before the first call (OG-016 to OG-023).
use crate::{Cause, Graph, Names, Report, Stop};
use std::{collections::HashMap, pin::Pin, rc::Rc};

/// How many input values a binding takes in one call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Takes {
    /// At most one.
    One,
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
) -> Result<Nest, Report> {
    let mut walk = Walk {
        suppliers,
        limits,
        path: vec![binding.to_owned()],
        seen: HashMap::new(),
    };
    let nest = walk.graph(graph).await?;
    nest.several(false)?;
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
    ) -> Pin<Box<dyn Future<Output = Result<Nest, Report>> + 'a>> {
        Box::pin(async move {
            // Whether an author can ask for a run for each value is not decided.
            // Until then nothing runs in place of what was asked (OG-006, OG-027).
            if graph.each {
                return Err(Stop::of(Cause::Host).at(None));
            }
            if self.path.len() > self.limits.levels {
                return Err(Stop::of(Cause::Host).at(None));
            }
            let (mut suppliers, mut nodes, mut levels) = (Vec::new(), graph.nodes.len(), 1);
            for node in &graph.nodes {
                let supplier = self.supplier(node).await?;
                if let Supplier::Graph(inner) = &supplier {
                    nodes = nodes.saturating_add(inner.nodes);
                    levels = levels.max(inner.levels + 1);
                }
                if nodes > self.limits.nodes || self.path.len() + levels - 1 > self.limits.levels {
                    return Err(Stop::of(Cause::Host).at(Some(&node.name)));
                }
                suppliers.push(supplier);
            }
            // Such a call begins as soon as a value comes, so none can wait for
            // the end of another.
            let open = |supplier: &&Supplier| !matches!(supplier, Supplier::Binding(Takes::One, _));
            if suppliers.iter().filter(open).count() > self.limits.calls {
                return Err(Stop::of(Cause::Host).at(None));
            }
            Ok(Nest {
                graph,
                suppliers,
                nodes,
                levels,
            })
        })
    }

    async fn supplier(&mut self, node: &crate::Node) -> Result<Supplier, Report> {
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
                    return Err(Stop::of(Cause::Loop).at(Some(&node.name)));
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

impl Nest {
    /// Whether several values can come to its output, given whether its input
    /// can carry several (OG-023).
    fn several(&self, input: bool) -> Result<bool, Report> {
        let graph = &self.graph;
        let mut comes = vec![false; graph.nodes.len()];
        for first in &graph.first {
            comes[*first] = input;
        }
        let mut answers = graph.passes && input;
        for at in &graph.order {
            let (node, several) = (&graph.nodes[*at], comes[*at]);
            let gives = match &self.suppliers[*at] {
                Supplier::Binding(Takes::One, _) if several => {
                    return Err(Stop::of(Cause::Several).at(Some(&node.name)));
                }
                Supplier::Binding(_, gives) => match gives {
                    Gives::Several => true,
                    Gives::Each => several,
                    Gives::One | Gives::NotSaid => false,
                },
                Supplier::Graph(inner) => {
                    let gives = inner.several(several);
                    gives.map_err(|report| report.within(&node.name))?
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
