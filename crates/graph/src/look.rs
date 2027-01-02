//! What is looked through before the first call (OG-016 to OG-023).
use crate::{Cause, Distribution, Graph, Outcome, Report, Stop, places::Comes};
use std::{collections::HashMap, pin::Pin, rc::Rc};

/// How many input values a binding takes in one call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Takes {
    /// At most one.
    One,
    /// Several contributions to one interaction after the producer has completed.
    Complete,
    /// Several, each as it comes.
    Several,
    /// It uses no input, so that whatever comes to it counts as taken.
    Nothing,
    /// No input is forwarded. Member names must be unique throughout the value.
    UniqueNames,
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
    pub count: usize,
    /// One fails the restriction of [`Takes::UniqueNames`].
    pub duplicate_names: bool,
}
impl From<u8> for Known {
    fn from(count: u8) -> Self {
        Self {
            count: usize::from(count),
            duplicate_names: false,
        }
    }
}

/// The binding that the host has for an operation.
#[derive(Clone, Debug)]
pub enum Found {
    /// What is known of it, and why a call would not do, if the host knows that
    /// already.
    Binding(Takes, Gives, Option<Stop>),
    /// A graph, by the key of its binding.
    Graph(String, Graph),
}
/// Who carries out what a node names.
pub trait Suppliers {
    /// A host with the caller's exact values can already know that a complete
    /// call cannot be formed. No supplier is to be invoked by this check.
    ///
    /// # Errors
    /// Return a refusal for a call known to be impossible.
    fn check_known(&self, _nest: &Nest) -> Result<(), Box<Report>> {
        Ok(())
    }

    /// Whether prediction can distinguish an unchanged caller path. A host
    /// without this distinction still looks up each graph site only once.
    fn checks_caller_input(&self) -> bool {
        false
    }

    /// The same selection as [Self::find] for a site reached only by
    /// passing the original caller's input through graph boundaries.
    /// No supplier may run during this check.
    ///
    /// # Errors
    /// The same failures as [Self::find].
    fn find_for_caller(
        &self,
        graph: &str,
        node: &crate::Node,
    ) -> impl Future<Output = Result<Found, Stop>> {
        self.find(graph, node)
    }

    /// # Errors
    /// Why the host has none for it. With [`Cause::Graph`] the document has no
    /// such operation.
    fn find(&self, graph: &str, node: &crate::Node) -> impl Future<Output = Result<Found, Stop>>;
}

/// A supplier with all that is within it.
#[derive(Clone, Debug)]
pub enum Supplier {
    Binding(Takes, Gives),
    Graph(Rc<Nest>),
}
impl Supplier {
    /// A known two-way stream can speak first. An inner graph can do that
    /// through any such caller-fed node, including a terminal one.
    pub(crate) fn can_open(&self) -> bool {
        match self {
            Self::Binding(Takes::Several, Gives::Several) => true,
            Self::Graph(inner) => inner.graph.first.iter().any(|&at| inner.can_open(at)),
            _ => false,
        }
    }

    /// How many values one call can give. Only a series moves on before its call has
    /// ended well (OG-031).
    pub(crate) fn gives(&self) -> Gives {
        match self {
            // Whatever its nodes give (OG-019).
            Self::Graph(_) => Gives::Several,
            Self::Binding(takes, Gives::Each) => match takes {
                Takes::One | Takes::Nothing | Takes::UniqueNames => Gives::One,
                Takes::Several | Takes::Complete => Gives::Several,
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
    /// The host's graph binding identity, used with the node name at
    /// both supplier lookup and dispatch. Never part of the invocation.
    pub(crate) binding: String,
    minimum_calls: usize,
    /// The root admission used exact values. Never attach a new input.
    pub(crate) complete_only: bool,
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

/// A node that one run can call more than once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Often {
    /// The nodes that lead to it, from the outside in, and itself.
    pub nodes: Vec<String>,
    /// Upper bound, or None when it depends on how many values arrive.
    pub most: Option<usize>,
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
/// one with duplicate member names when the binding forbids them.
pub async fn look_with_input<S: Suppliers>(
    binding: &str,
    graph: Graph,
    suppliers: &S,
    limits: Limits,
    known: impl Into<Known>,
) -> Result<Nest, Box<Report>> {
    prepare(
        binding,
        graph,
        suppliers,
        limits,
        known.into(),
        Comes::CALLER,
    )
    .await
}

/// All the values were already available before planning. A lower bound
/// on the number of values in a live stream is never sufficient for this.
pub struct Complete {
    pub(crate) nest: Nest,
    pub(crate) values: Vec<openbindings::JsonValue>,
}
impl Complete {
    /// Check the graph against the actual finite input, kept for execution.
    /// Never drain a live producer to obtain this optimization.
    ///
    /// # Errors
    /// As for [look_with_input].
    pub async fn prepare<S: Suppliers>(
        binding: &str,
        graph: Graph,
        suppliers: &S,
        limits: Limits,
        values: Vec<openbindings::JsonValue>,
    ) -> Result<Self, Box<Report>> {
        let known = Known {
            count: values.len(),
            duplicate_names: values
                .iter()
                .any(openbindings::JsonValue::has_duplicate_names),
        };
        let mut nest = prepare(binding, graph, suppliers, limits, known, Comes::COMPLETE).await?;
        nest.complete_only = true;
        Ok(Self { nest, values })
    }
    /// Inspect the plan for reservations, diagnostics or cancellation.
    /// Only [Self::run] can execute it.
    pub fn nest(&self) -> &Nest {
        &self.nest
    }
}

async fn prepare<S: Suppliers>(
    binding: &str,
    graph: Graph,
    suppliers: &S,
    limits: Limits,
    known: Known,
    comes: Comes,
) -> Result<Nest, Box<Report>> {
    let mut walk = Walk {
        suppliers,
        limits,
        path: vec![binding.to_owned()],
        seen: HashMap::new(),
    };
    let mut nest = walk.graph(graph, suppliers.checks_caller_input()).await?;
    // First what is wrong with the graph, then what the host does not allow. A
    // missing context comes last, as with it a new run can go on (OG-024).
    nest.flow(false)?;
    if known.count != 0 {
        nest.returns(Known {
            count: known.count.min(2),
            ..known
        })?;
    }
    nest.minimum_calls = nest.minimum(known.count, 1).0;
    let calls = nest.needs(comes).least();
    if calls > limits.calls {
        let why = format!(
            "it can need {calls} calls that are open at the same time, and {} are allowed. Let \
             fewer branches lead to the same step, have fewer graphs side by side, or make \
             several graphs of it and call one after another",
            limits.calls
        );
        return Err(Stop::said(Cause::Host, why).at(None));
    }
    let needs = |stop: &Stop| stop.outcome == Some(Outcome::ContextRequired);
    let not_allowed = nest.trouble(&|stop| !needs(stop));
    if not_allowed.is_none() && known.count != 0 {
        suppliers.check_known(&nest)?;
    }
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
    /// A host can supply two nodes calling the same operation differently.
    /// Keep the choice for this graph binding and node (OG-017, OG-018).
    /// The same graph can receive the caller's input unchanged at one
    /// site and a producer's output at another. Never share predictions.
    seen: HashMap<(String, String, bool), (Supplier, Option<Stop>)>,
}
impl<S: Suppliers> Walk<'_, S> {
    fn graph<'a>(
        &'a mut self,
        graph: Graph,
        caller: bool,
    ) -> Pin<Box<dyn Future<Output = Result<Nest, Box<Report>>> + 'a>> {
        Box::pin(async move {
            let (mut suppliers, mut nodes, mut levels) = (Vec::new(), graph.nodes.len(), 1);
            let mut troubles = Vec::new();
            for (at, node) in graph.nodes.iter().enumerate() {
                let (supplier, trouble) = self.supplier(node, caller && !node.fed_by_node).await?;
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
                minimum_calls: 0,
                complete_only: false,
                binding: self.path.last().expect("a graph has a binding").clone(),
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
        caller: bool,
    ) -> Result<(Supplier, Option<Stop>), Box<Report>> {
        let graph = self.path.last().expect("a node belongs to a graph");
        let slot = (graph.clone(), node.name.clone(), caller);
        if let Some(supplier) = self.seen.get(&slot) {
            return Ok(supplier.clone());
        }
        let found = if caller {
            self.suppliers.find_for_caller(graph, node).await
        } else {
            self.suppliers.find(graph, node).await
        };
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
                let inner = self.graph(graph, caller).await;
                self.path.pop();
                let inner = inner.map_err(|report| report.within(&node.name))?;
                (Supplier::Graph(Rc::new(inner)), None)
            }
        };
        self.seen.insert(slot, supplier.clone());
        Ok(supplier)
    }
}

impl Nest {
    /// Visit only paths fed exclusively by the caller. An independent
    /// split applies throughout its enclosing invocation.
    ///
    /// # Errors
    /// Return the first known refusal with its enclosing path.
    pub fn check_caller(
        &self,
        mut check: impl FnMut(&crate::Node, bool) -> Option<Stop>,
    ) -> Result<(), Box<Report>> {
        self.check_group(&mut check, false)
    }

    fn check_group(
        &self,
        check: &mut impl FnMut(&crate::Node, bool) -> Option<Stop>,
        split: bool,
    ) -> Result<(), Box<Report>> {
        for &at in &self.graph.first {
            let node = &self.graph.nodes[at];
            if node.fed_by_node {
                continue;
            }
            let separate = split || node.independent();
            match &self.suppliers[at] {
                Supplier::Graph(inner) => inner
                    .check_group(check, separate)
                    .map_err(|report| report.within(&node.name))?,
                Supplier::Binding(..) => {
                    if let Some(stop) = check(node, separate) {
                        return Err(stop.at(Some(&node.name)));
                    }
                }
            }
        }
        Ok(())
    }

    /// Check a total call budget, separate from simultaneous capacity.
    ///
    /// # Errors
    /// A refusal if even a successful run with only the already known
    /// arrivals would require too many calls (OG-024).
    pub fn check_calls(&self, (limit, why): (usize, &str)) -> Result<(), Box<Report>> {
        if self.minimum_calls > limit {
            return Err(Report::refused(Stop::said(Cause::Host, why)));
        }
        Ok(())
    }

    /// Lower bounds on calls and outputs over invocations of
    /// this graph. Every guaranteed path passes every input, so when it
    /// exists, all those invocations contribute. Never assume any reply
    /// from an ordinary binding or read ahead to obtain more input.
    fn minimum(&self, input: usize, invocations: usize) -> (usize, usize) {
        let graph = &self.graph;
        let mut due = vec![(0usize, 0usize); graph.nodes.len()];
        for &first in &graph.first {
            due[first] = (input, invocations);
        }
        let mut calls = 0usize;
        let mut outputs = if graph.passes { input } else { 0 };
        for &at in &graph.order {
            let (values, producers) = due[at];
            let node = &graph.nodes[at];
            let count = if values == 0 {
                // A due call implies no guaranteed output from its supplier.
                if !node.called_on_empty() {
                    continue;
                }
                invocations
            } else {
                match node.distribution {
                    Distribution::Independent => values,
                    Distribution::Corresponding => producers,
                    Distribution::Shared => invocations,
                }
            };
            calls = calls.saturating_add(count);
            let Supplier::Graph(inner) = &self.suppliers[at] else {
                continue;
            };
            let (within, given) = inner.minimum(values, count);
            calls = calls.saturating_add(within);
            if given == 0 {
                continue;
            }
            if node.answers {
                outputs = outputs.saturating_add(given);
            }
            for &to in &node.feeds {
                let (arrivals, sources) = &mut due[to];
                *arrivals = arrivals.saturating_add(given);
                *sources = sources.saturating_add(count);
            }
        }
        (calls, outputs)
    }

    /// How many values a successful call must pass through when it
    /// receives at least `known`. Only distinguish zero, one and many.
    fn returns(&self, known: Known) -> Result<Known, Box<Report>> {
        let (input, duplicate_names) = (known.count, known.duplicate_names);
        // Keep the total across guaranteed paths as well as the lower
        // bound for one immediate producing invocation.
        // Neither measure changes the runner's plan or starts a call.
        #[derive(Clone, Copy, Default)]
        struct Minimum {
            total: usize,
            together: usize,
            duplicate_names: bool,
        }
        let graph = &self.graph;
        let mut due = vec![Minimum::default(); graph.nodes.len()];
        let mut answers = Known {
            count: if graph.passes { input } else { 0 },
            duplicate_names: graph.passes && duplicate_names,
        };
        for &at in &graph.first {
            due[at] = Minimum {
                total: input,
                together: input,
                duplicate_names,
            };
        }
        for &at in &graph.order {
            let Minimum {
                total,
                together,
                duplicate_names,
            } = due[at];
            if total == 0 {
                continue;
            }
            let node = &graph.nodes[at];
            let together = match node.distribution {
                Distribution::Independent => 1,
                Distribution::Corresponding => together,
                Distribution::Shared => total,
            };
            let given = match &self.suppliers[at] {
                Supplier::Binding(Takes::One, _) if together > 1 => {
                    return Err(Stop::several().at(Some(&node.name)));
                }
                Supplier::Binding(Takes::UniqueNames, _) if duplicate_names => {
                    return Err(Stop::duplicate_names().at(Some(&node.name)));
                }
                // Even a supplier giving at most one can be silent.
                Supplier::Binding(..) => continue,
                Supplier::Graph(inner) => {
                    let known = Known {
                        count: together,
                        duplicate_names,
                    };
                    inner.returns(known).map_err(|r| r.within(&node.name))?
                }
            };
            let returned = given.count;
            if returned == 0 {
                continue;
            }
            // A guaranteed path through graphs passes every input. That
            // includes all paths through this node. Shared receivers
            // and the graph boundary count all such arrivals together.
            let all = total.max(returned);
            if node.answers {
                answers.count = (answers.count + all).min(2);
                answers.duplicate_names |= given.duplicate_names;
            }
            for &to in &node.feeds {
                due[to].total = (due[to].total + all).min(2);
                due[to].together = due[to].together.max(returned);
                due[to].duplicate_names |= given.duplicate_names;
            }
        }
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
        let mut comes = vec![false; graph.nodes.len()];
        for first in &graph.first {
            comes[*first] = several;
        }
        let mut answers = graph.passes && several;
        for at in &graph.order {
            let node = &graph.nodes[*at];
            let several = !node.independent() && comes[*at];
            let gives = match &self.suppliers[*at] {
                Supplier::Binding(Takes::One, _) if several => {
                    return Err(Stop::several().at(Some(&node.name)));
                }
                Supplier::Binding(takes, gives) => match gives {
                    Gives::Several => true,
                    Gives::Each => several && !matches!(takes, Takes::Nothing | Takes::UniqueNames),
                    Gives::One | Gives::NotSaid => false,
                },
                Supplier::Graph(inner) => inner
                    .flow(several)
                    .map_err(|report| report.within(&node.name))?,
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

    /// The bindings, here and within, that can be called more than once when a caller
    /// calls this graph (OG-025).
    pub fn often(&self) -> Vec<Often> {
        let mut often = Vec::new();
        self.add_often(Some(1), &mut Vec::new(), &mut often);
        often
    }
    fn add_often(&self, times: Option<usize>, path: &mut Vec<String>, often: &mut Vec<Often>) {
        let graph = &self.graph;
        let calls = self.most_calls();
        let mut variable = vec![false; graph.nodes.len()];
        for at in &graph.first {
            variable[*at] = graph.nodes[*at].independent();
        }
        for at in &graph.order {
            let node = &graph.nodes[*at];
            let unbounded = variable[*at];
            let many = self.suppliers[*at].gives() != Gives::One;
            for &next in &node.feeds {
                if !graph.nodes[next].shared() {
                    variable[next] |= unbounded || graph.nodes[next].independent() && many;
                }
            }
            let most = times
                .filter(|_| !variable[*at])
                .map(|n| n.saturating_mul(calls[*at]));
            path.push(graph.nodes[*at].name.clone());
            match &self.suppliers[*at] {
                Supplier::Graph(inner) => inner.add_often(most, path, often),
                Supplier::Binding(..) if most == Some(1) => {}
                Supplier::Binding(..) => often.push(Often {
                    nodes: path.clone(),
                    most,
                }),
            }
            path.pop();
        }
    }

    /// How many calls each node can have in one run: one for each call that can give it
    /// a value, and for the caller.
    pub(crate) fn most_calls(&self) -> Vec<usize> {
        let graph = &self.graph;
        let mut calls = vec![0_usize; graph.nodes.len()];
        for first in &graph.first {
            calls[*first] = 1;
        }
        for at in &graph.order {
            let node = &graph.nodes[*at];
            if node.shared() {
                calls[*at] = 1;
            }
            for to in &node.feeds {
                calls[*to] = calls[*to].saturating_add(calls[*at]);
            }
        }
        calls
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
