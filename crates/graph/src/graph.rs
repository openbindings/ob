//! A graph as a binding's data holds it (OG-010 to OG-015).
use crate::{INPUT, OUTPUT};
use openbindings::{JsonKind, JsonMember, JsonRef};
use std::collections::{HashMap, HashSet};

/// What a node calls.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Names {
    /// The key of an operation of the graph's document.
    Operation(String),
    /// The key of a dependency of that document.
    Dependency(String),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    pub names: Names,
    /// The nodes that its output leads to.
    pub feeds: Vec<usize>,
    /// Whether its output is output of the graph.
    pub answers: bool,
    /// Whether another node feeds it, and not the caller alone.
    pub fed_by_node: bool,
}
/// A valid graph. Whether its operations exist is for [`crate::look`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Graph {
    /// In the order of the data.
    pub nodes: Vec<Node>,
    /// The nodes that the input leads to.
    pub first: Vec<usize>,
    /// Whether the input is also output as it is.
    pub passes: bool,
    /// Whether it runs once for each input value.
    pub each: bool,
    /// The nodes, each after all that lead to it.
    pub(crate) order: Vec<usize>,
}

/// Why the data is no graph, as a sentence without its period.
type Result<T> = std::result::Result<T, String>;

impl Graph {
    /// # Errors
    /// Says why the data is no valid graph.
    pub fn read(data: Option<JsonRef<'_>>) -> Result<Self> {
        let Some(members) = data.and_then(JsonRef::members) else {
            return Err("the binding's data is not an object with nodes and edges".into());
        };
        let (mut nodes, mut edges, mut each) = (None, None, false);
        for member in members {
            match member.name.as_str().as_deref() {
                Some("nodes") => nodes = Some(member.value),
                Some("edges") => edges = Some(member.value),
                Some("each") => {
                    each = (member.value.as_bool()).ok_or("each is not true or false")?;
                }
                _ if is_extension(&member) => {}
                _ => {
                    let name = member.name.text();
                    return Err(format!("a graph has nodes, edges and each, and no {name}"));
                }
            }
        }
        let (Some(nodes), Some(edges)) = (nodes, edges) else {
            return Err("a graph needs nodes and edges".into());
        };
        let mut graph = Self {
            nodes: read_nodes(nodes)?,
            first: Vec::new(),
            passes: false,
            each,
            order: Vec::new(),
        };
        let led_to = graph.connect(edges)?;
        graph.sort(led_to)?;
        Ok(graph)
    }

    /// Adds the edges, and says how many nodes lead to each node.
    fn connect(&mut self, edges: JsonRef<'_>) -> Result<Vec<usize>> {
        let names = self.nodes.iter().map(|node| node.name.clone());
        let places: HashMap<String, usize> = names.zip(0..).collect();
        let edges = edges.elements().ok_or("edges is not an array")?;
        let mut seen = HashSet::new();
        let mut led_to = vec![0; self.nodes.len()];
        for edge in edges {
            let end = |at| edge.element(at).and_then(JsonRef::as_str);
            let (JsonKind::Array, Some(2), Some(from), Some(to)) =
                (edge.kind(), edge.len(), end(0), end(1))
            else {
                return Err("an edge is not an array of two names".into());
            };
            let place = |name: &str, outside: &str| match (name == outside, places.get(name)) {
                (true, _) => Ok(None),
                (false, Some(place)) => Ok(Some(*place)),
                (false, None) => Err(format!(
                    "the edge from {from:?} to {to:?} names no node with {name:?}"
                )),
            };
            let ends = (place(&from, INPUT)?, place(&to, OUTPUT)?);
            if !seen.insert(ends) {
                return Err(format!("the edge from {from:?} to {to:?} is there twice"));
            }
            match ends {
                (None, None) => self.passes = true,
                (None, Some(to)) => self.first.push(to),
                (Some(from), None) => self.nodes[from].answers = true,
                (Some(from), Some(to)) => {
                    self.nodes[from].feeds.push(to);
                    self.nodes[to].fed_by_node = true;
                    led_to[to] += 1;
                }
            }
        }
        if seen.is_empty() {
            return Err("the graph has no edge".into());
        }
        let first: HashSet<_> = self.first.iter().collect();
        let alone = |at: &usize| led_to[*at] == 0 && !first.contains(at);
        match (0..self.nodes.len()).find(alone) {
            None => Ok(led_to),
            Some(at) => Err(format!(
                "no edge leads to node {:?}. An edge from {INPUT} lets it start with the graph",
                self.nodes[at].name
            )),
        }
    }

    /// Takes away the nodes that no remaining node feeds. What stays is in a
    /// circle or behind one.
    fn sort(&mut self, mut led_to: Vec<usize>) -> Result<()> {
        let mut free: Vec<_> = (0..self.nodes.len())
            .filter(|at| led_to[*at] == 0)
            .collect();
        while let Some(at) = free.pop() {
            self.order.push(at);
            for next in &self.nodes[at].feeds {
                led_to[*next] -= 1;
                if led_to[*next] == 0 {
                    free.push(*next);
                }
            }
        }
        match led_to.iter().position(|left| *left > 0) {
            None => Ok(()),
            Some(at) => Err(format!(
                "the edges to node {:?} go in a circle",
                self.nodes[at].name
            )),
        }
    }
}

/// A member that others can add, and that means nothing here.
fn is_extension(member: &JsonMember<'_>) -> bool {
    (member.name.as_str()).is_some_and(|name| name.starts_with("x-"))
}

fn read_nodes(nodes: JsonRef<'_>) -> Result<Vec<Node>> {
    let members = nodes.members().ok_or("nodes is not an object")?;
    let mut names = HashSet::new();
    let mut read = Vec::new();
    for member in members {
        let name = (member.name.as_str()).ok_or("a node has a name that is not Unicode text")?;
        if name.is_empty() || name.starts_with('$') {
            return Err(format!("{name:?} is not a node's name"));
        }
        if !names.insert(name.clone().into_owned()) {
            return Err(format!("node {name:?} is there twice"));
        }
        let value = member.value;
        let dependency = || {
            let known = value.members()?.filter(|member| !is_extension(member));
            let only = known.count() == 1;
            value.get("dependency").filter(|_| only)?.as_str()
        };
        let names = match (value.as_str(), dependency()) {
            (Some(key), _) => Names::Operation(key.into_owned()),
            (None, Some(key)) => Names::Dependency(key.into_owned()),
            (None, None) => {
                return Err(format!(
                    "node {name:?} is neither an operation's key nor {{\"dependency\": KEY}}"
                ));
            }
        };
        read.push(Node {
            name: name.into_owned(),
            names,
            feeds: Vec::new(),
            answers: false,
            fed_by_node: false,
        });
    }
    match read.is_empty() {
        true => Err("the graph has no node".into()),
        false => Ok(read),
    }
}
