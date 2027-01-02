//! The rules of a graph, with suppliers that a table plays. The numbers are
//! those of the candidate text.
use ob_graph::{
    Calls, Cause, Count, Distribution, Ending, Found, Gives, Graph, Input, Known, Ledger, Limits,
    Nest, Node, Often, Outcome, Pace, Report, Stop, Suppliers, Takes, Tells, Unsaid, look,
    look_with_input, run,
};
use openbindings::JsonValue;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ops::ControlFlow::{self, Break, Continue},
    sync::Arc,
    time::Duration,
};

fn json(text: &str) -> JsonValue {
    JsonValue::parse(text).unwrap()
}
fn read(text: &str) -> Result<Graph, String> {
    Graph::read(Some(json(text).view()))
}
type Edges<'a> = &'a [(&'a str, &'a str)];
/// A graph whose nodes are named as their operations, up to a digit at the end.
fn graph(edges: Edges<'_>) -> Graph {
    read(&data(edges)).unwrap()
}
fn independent(names: &[&str], edges: Edges<'_>) -> Graph {
    let mut result = graph(edges);
    for name in names {
        let node = result
            .nodes
            .iter_mut()
            .find(|node| node.name == *name)
            .unwrap();
        node.distribution = Distribution::Independent;
    }
    result
}
/// The same, where the nodes of these names are shared.
fn sharing(shared: &[&str], edges: Edges<'_>) -> Graph {
    let mut text = data(edges);
    for name in shared {
        let calls = name.trim_end_matches(char::is_numeric);
        let node = format!(r#"{{"operation":{calls:?},"inputValueDistribution":"shared"}}"#);
        let plain = format!(r#"{name:?}:{{"operation":{calls:?}}}"#);
        assert_eq!(text.matches(&plain).count(), 1);
        text = text.replace(&plain, &format!("{name:?}:{node}"));
    }
    read(&text).unwrap()
}
fn data(edges: Edges<'_>) -> String {
    let mut names: Vec<_> = (edges.iter().flat_map(|(from, to)| [*from, *to]))
        .filter(|name| !name.starts_with('$'))
        .collect();
    names.sort_unstable();
    names.dedup();
    let calls = |name: &str| name.trim_end_matches(char::is_numeric).to_owned();
    let nodes: Vec<_> = (names
        .iter()
        .map(|name| format!(r#"{name:?}:{{"operation":{:?}}}"#, calls(name))))
    .collect();
    let edges: Vec<_> = (edges.iter().map(|(from, to)| format!("[{from:?},{to:?}]"))).collect();
    let (nodes, edges) = (nodes.join(","), edges.join(","));
    format!(r#"{{"nodes":{{{nodes}}},"edges":[{edges}]}}"#)
}

/// What a supplier does with its first value, if it gets one, and with others.
#[derive(Clone)]
struct Does {
    takes: Takes,
    gives: Gives,
    values: Vec<&'static str>,
    before: u64,
    /// How long it rests after each value that it gives.
    between: u64,
    after: u64,
    ends: fn() -> Result<(), Stop>,
    /// It gives back each value that it reads.
    echoes: bool,
    /// It says that it takes no other value than its first.
    closes: bool,
    /// It returns after the first value without an earlier input notice.
    returns_early: bool,
}
fn does(values: &[&'static str]) -> Does {
    Does {
        takes: Takes::One,
        gives: Gives::One,
        values: values.to_vec(),
        before: 0,
        between: 0,
        after: 0,
        ends: || Ok(()),
        echoes: false,
        closes: false,
        returns_early: false,
    }
}
/// It takes and gives any number of values.
fn stream() -> Does {
    Does {
        takes: Takes::Several,
        gives: Gives::Several,
        echoes: true,
        ..does(&[])
    }
}
/// The same, and its kind does not say so.
fn unsaid() -> Does {
    Does {
        takes: Takes::NotSaid,
        gives: Gives::NotSaid,
        ..stream()
    }
}
fn failed() -> Result<(), Stop> {
    Err(Stop {
        outcome: Some(Outcome::Failed),
        identifier: Some("lab.broken".into()),
        data: Some(json("1.50")),
        ..Stop::of(Cause::Call)
    })
}
fn refused() -> Result<(), Stop> {
    Err(Stop::refused(None))
}
fn needs() -> Result<(), Stop> {
    let challenge = r##"{"message":"sign in","schema":{"$ref":"#/$defs/a","$defs":{"a":{}}}}"##;
    Err(Stop::needs(json(challenge)))
}

#[derive(Default)]
struct Lab {
    suppliers: HashMap<&'static str, Does>,
    graphs: HashMap<&'static str, Graph>,
    log: RefCell<Vec<String>>,
    tells: RefCell<HashMap<String, Arc<Tells>>>,
    open: Cell<usize>,
    most: Cell<usize>,
}
impl Lab {
    fn of(suppliers: &[(&'static str, Does)]) -> Self {
        Self {
            suppliers: suppliers.iter().cloned().collect(),
            ..Self::default()
        }
    }
    fn with(mut self, name: &'static str, graph: Graph) -> Self {
        self.graphs.insert(name, graph);
        self
    }
    fn said(&self) -> Vec<String> {
        self.log.take()
    }
    async fn look(&self, graph: Graph, limits: Limits) -> Result<Nest, Box<Report>> {
        look("main", graph, self, limits).await
    }
}
const LIMITS: Limits = Limits {
    nodes: 20,
    levels: 4,
    calls: 5,
};
fn pace(at_once: usize) -> Pace {
    Pace {
        at_once,
        ahead: 64,
        patience: Duration::from_millis(100),
        time: None,
        size: (usize::MAX, "it is too much"),
        calls: (usize::MAX, "it is too often"),
    }
}
impl Suppliers for Lab {
    async fn find(&self, _: &str, node: &Node) -> Result<Found, Stop> {
        let key = node.operation.as_str();
        if key == "nobody" {
            return Err(Stop::of(Cause::Supplier));
        }
        if key == "locked" {
            return Ok(Found::Binding(Takes::One, Gives::One, needs().err()));
        }
        if let Some(graph) = self.graphs.get(key) {
            return Ok(Found::Graph(key.to_owned(), graph.clone()));
        }
        let does = self.suppliers.get(key).cloned().unwrap_or(does(&["1"]));
        Ok(Found::Binding(does.takes, does.gives, None))
    }
}
struct Open<'a>(&'a Lab, &'a str, bool);
impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.0.open.set(self.0.open.get() - 1);
        if !self.2 {
            self.0
                .log
                .borrow_mut()
                .push(format!("{} cancelled", self.1));
        }
    }
}
impl Calls for Lab {
    async fn call(
        &self,
        _: &str,
        node: &Node,
        _: &str,
        input: &mut Input,
        mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        let lab = self;
        let key = &node.operation;
        lab.open.set(lab.open.get() + 1);
        lab.most.set(lab.most.get().max(lab.open.get()));
        let tells = (node.name.clone(), input.tells());
        lab.tells.borrow_mut().extend([tells]);
        let mut open = Open(lab, &node.name, false);
        let say = |what: String| lab.log.borrow_mut().push(format!("{} {what}", node.name));
        let does = lab.suppliers.get(&**key).cloned().unwrap_or(does(&["1"]));
        if does.echoes {
            say("begins".into());
            while let Some(value) = input.next().await {
                say(format!("gets {}", value.text()));
                if give(value).await.is_break() {
                    return refused();
                }
            }
        } else {
            let value = input.next().await;
            say(format!(
                "gets {}",
                value.map_or("nothing".into(), |v| v.text().into_owned())
            ));
            // One that is known to take several answers once its input has closed.
            while does.takes == Takes::Several
                && !does.closes
                && !does.returns_early
                && input.next().await.is_some()
            {}
            if does.closes {
                input.tells().takes_no_more();
            }
        }
        tokio::time::sleep(Duration::from_millis(does.before)).await;
        for value in does.values {
            if give(json(value)).await.is_break() {
                return refused();
            }
            if does.between != 0 {
                tokio::time::sleep(Duration::from_millis(does.between)).await;
            }
        }
        tokio::time::sleep(Duration::from_millis(does.after)).await;
        open.2 = true;
        (does.ends)()
    }
}

struct Ran {
    out: Vec<String>,
    end: Result<(), (Ending, Box<Report>)>,
    calls: Vec<(String, Count)>,
}
impl Ran {
    fn failed(&self) -> (Ending, String) {
        let (ending, report) = self.end.as_ref().unwrap_err();
        (*ending, plain(report))
    }
}
async fn ran(graph: Graph, input: &[&str], lab: &Lab) -> Ran {
    let nest = lab.look(graph, LIMITS).await.unwrap();
    ran_in(&nest, input, lab, 9).await
}
async fn ran_in(nest: &Nest, input: &[&str], lab: &Lab, at_once: usize) -> Ran {
    ran_at(nest, input, lab, pace(at_once)).await
}
async fn ran_at(nest: &Nest, input: &[&str], lab: &Lab, pace: Pace) -> Ran {
    let (mut out, ledger) = (Vec::new(), Ledger::default());
    let mut input = input.iter();
    let end = run(
        nest,
        lab,
        pace,
        &ledger,
        async || Ok(input.next().map(|value| json(value))),
        async |value| {
            out.push(value.text().into_owned());
            Continue(())
        },
    );
    let end = end.await;
    assert_eq!(lab.open.get(), 0, "no call is left open");
    let calls = ledger.cancelled(nest).calls;
    Ran { out, end, calls }
}
const PIPE: Edges<'_> = &[("$input", "a"), ("a", "b"), ("b", "$output")];

const INVALID_DISTRIBUTION: &str =
    r#"node "a" has an invalid inputValueDistribution. Use corresponding, independent or shared"#;
#[test]
fn data_that_is_no_graph_says_why() {
    for (text, why) in [
        (
            "[]",
            "the binding's data is not an object with nodes and edges",
        ),
        (r#"{"nodes":{}}"#, "a graph needs nodes and edges"),
        (
            r#"{"nodes":{"a":{"operation":"a"}},"edges":[["$input","a"]],"note":1}"#,
            r#"a graph has nodes and edges, and no "note""#,
        ),
        (
            r#"{"nodes":{"a":{"operation":"a"}},"edges":[],"each":1}"#,
            r#"a graph has nodes and edges, and no "each""#,
        ),
        (r#"{"nodes":[],"edges":[]}"#, "nodes is not an object"),
        (r#"{"nodes":{},"edges":[]}"#, "the graph has no node"),
        (
            r#"{"nodes":{"a":{"operation":"a"}},"edges":[]}"#,
            "the graph has no edge",
        ),
        (
            r#"{"nodes":{"$a":{"operation":"a"}},"edges":[]}"#,
            r#""$a" is not a node's name"#,
        ),
        (
            r#"{"nodes":{"":{"operation":"a"}},"edges":[]}"#,
            r#""" is not a node's name"#,
        ),
        (
            r#"{"nodes":{"a":1},"edges":[]}"#,
            r#"node "a" is not an object with an operation key"#,
        ),
        (
            r#"{"nodes":{"a":{"inputValueDistribution":"shared"}},"edges":[]}"#,
            r#"node "a" is not an object with an operation key"#,
        ),
        (
            r#"{"nodes":{"a":{"operation":null}},"edges":[]}"#,
            r#"node "a" is not an object with an operation key"#,
        ),
        (
            r#"{"nodes":{"a":{"operation":"a","x":1}},"edges":[]}"#,
            r#"node "a" has operation and inputValueDistribution, and no "x""#,
        ),
        (
            r#"{"nodes":{"a":{"dependency":"a","operation":"a"}},"edges":[]}"#,
            r#"node "a" has operation and inputValueDistribution, and no "dependency""#,
        ),
        (
            r#"{"nodes":{"a":{"operation":"a","inputValueDistribution":"other"}},"edges":[]}"#,
            INVALID_DISTRIBUTION,
        ),
        (
            r#"{"nodes":{"a":{"operation":"a","inputValueDistribution":""}},"edges":[]}"#,
            INVALID_DISTRIBUTION,
        ),
        (
            r#"{"nodes":{"a":{"operation":"a","inputValueDistribution":true}},"edges":[]}"#,
            INVALID_DISTRIBUTION,
        ),
        (
            r#"{"nodes":{"a":{"operation":"a"}},"edges":{}}"#,
            "edges is not an array",
        ),
        (
            r#"{"nodes":{"a":{"operation":"a"}},"edges":[["a"]]}"#,
            "an edge is not an array of two names",
        ),
        (
            r#"{"nodes":{"a":{"operation":"a"}},"edges":[["$input","b"]]}"#,
            r#"the edge from "$input" to "b" names no node with "b""#,
        ),
        (
            r#"{"nodes":{"a":{"operation":"a"}},"edges":[["$output","a"]]}"#,
            r#"the edge from "$output" to "a" names no node with "$output""#,
        ),
        (
            r#"{"nodes":{"a":{"operation":"a"}},"edges":[["$input","a"],["$input","a"]]}"#,
            r#"the edge from "$input" to "a" is there twice"#,
        ),
        (
            r#"{"nodes":{"a":{"operation":"a"}},"edges":[["a","$output"]]}"#,
            r#"no edge leads to node "a". An edge from $input lets it start with the graph"#,
        ),
        (
            r#"{"nodes":{"a":{"operation":"a"},"b":{"operation":"b"}},"edges":[["$input","a"],["a","b"],["b","a"]]}"#,
            r#"the edges to node "a" go in a circle"#,
        ),
        (
            r#"{"nodes":{"a":{"operation":"a"}},"edges":[["a","a"]]}"#,
            r#"the edges to node "a" go in a circle"#,
        ),
    ] {
        assert_eq!(read(text).unwrap_err(), why, "{text}");
    }
    assert!(Graph::read(None).is_err());
    for old in [true, false] {
        let text = format!(
            r#"{{"nodes":{{"a":{{"operation":"a"}}}},"edges":[["$input","a"]],"each":{old}}}"#
        );
        assert_eq!(
            read(&text).unwrap_err(),
            r#"a graph has nodes and edges, and no "each""#
        );
    }
    for invalid in [
        r#""a""#,
        r#"{"operation":""}"#,
        r#"{"dependency":"a"}"#,
        r#"{"binding":"a"}"#,
        r#"{"operation":"a","each":false}"#,
    ] {
        let text = format!(r#"{{"nodes":{{"a":{invalid}}},"edges":[["$input","a"]]}}"#);
        assert!(read(&text).is_err(), "{text}");
    }
    let space = r#"{"nodes":{"a":{"operation":" "}},"edges":[["$input","a"]]}"#;
    assert_eq!(read(space).unwrap().nodes[0].operation, " ");
    let extended = r#"{"nodes":{"a":{"operation":"d","x-a":1}},"edges":[["$input","a"]],"x-b":2}"#;
    let node = &read(extended).unwrap().nodes[0];
    assert_eq!(
        (&*node.operation, node.distribution),
        ("d", Distribution::Corresponding)
    );
    let nodes = r#"{"nodes":{"a":{"operation":"o"},"b":{"inputValueDistribution":"shared","operation":"o"}},"edges":[["$input","a"],["$input","b"]]}"#;
    let nodes = read(nodes).unwrap().nodes;
    assert!(nodes.iter().all(|node| node.operation == "o"));
    assert_eq!(
        nodes.iter().map(Node::shared).collect::<Vec<_>>(),
        [false, true]
    );
}

/// A report without the words for a person, which nothing depends on.
fn plain(report: &Report) -> String {
    let mut text = report.json().text().into_owned();
    while let Some(at) = text.find(r#","message":"#) {
        let words = &text[at + r#","message":""#.len()..];
        let end = words.find('"').expect("no word here has a quote");
        text.replace_range(at..text.len() - words.len() + end + 1, "");
    }
    text
}
/// The report of a graph that is refused before its first call.
async fn unfit(lab: &Lab, graph: Graph) -> String {
    let report = lab.look(graph, LIMITS).await.unwrap_err();
    plain(&report)
}

#[tokio::test]
async fn several_values_for_a_binding_that_takes_one_are_found_before_the_first_call() {
    let many = Does {
        gives: Gives::Several,
        ..does(&[])
    };
    let known = Does {
        takes: Takes::Several,
        gives: Gives::Each,
        ..stream()
    };
    let lab = Lab::of(&[("many", many), ("s", unsaid()), ("known", known)])
        .with("inner", graph(&[("$input", "a"), ("a", "$output")]))
        .with(
            "letsEach",
            graph(&[("$input", "known"), ("known", "$output")]),
        )
        .with("lets", graph(&[("$input", "s"), ("s", "$output")]))
        .with("source", graph(&[("$input", "many"), ("many", "$output")]));
    let to_b = r#"{"cause":"several","node":"b"}"#;
    let from = |node| vec![("$input", node), (node, "b"), ("b", "$output")];
    assert_eq!(unfit(&lab, graph(&from("many"))).await, to_b);
    assert_eq!(unfit(&lab, graph(&from("source"))).await, to_b);
    // One value in, one out, or not said: fine.
    for one in ["a", "s", "inner", "lets"] {
        lab.look(graph(&from(one)), LIMITS).await.unwrap();
    }
    // What a graph within gives depends on what it gets.
    let through = |inner| [("$input", "many"), ("many", inner), (inner, "b")];
    assert_eq!(
        unfit(&lab, graph(&through("inner"))).await,
        r#"{"cause":"call","node":"inner","outcome":"refused","data":{"cause":"several","node":"a"}}"#
    );
    assert_eq!(unfit(&lab, graph(&through("letsEach"))).await, to_b);
    // A kind that does not say it is no reason to refuse (OG-023).
    lab.look(graph(&through("lets")), LIMITS).await.unwrap();
    // Two edges with one value each are no several values yet.
    let both = [("$input", "a"), ("$input", "c"), ("a", "b"), ("c", "b")];
    lab.look(graph(&both), LIMITS).await.unwrap();
    lab.look(sharing(&["b"], &both), LIMITS).await.unwrap();
}

#[tokio::test]
async fn a_graph_within_itself_or_past_a_limit_is_refused() {
    let lab = Lab::default()
        .with("main", graph(&[("$input", "x")]))
        .with("x", graph(&[("$input", "y")]))
        .with("y", graph(&[("$input", "x")]))
        .with("inmost", graph(&[("$input", "a")]))
        .with("middle", graph(&[("$input", "inmost")]))
        .with("outer", graph(&[("$input", "middle")]))
        .with(
            "wide",
            graph(&[("$input", "a1"), ("$input", "a2"), ("$input", "a3")]),
        );
    assert_eq!(
        unfit(&lab, graph(&[("$input", "main")])).await,
        r#"{"cause":"loop","node":"main"}"#
    );
    assert_eq!(
        unfit(&lab, graph(&[("$input", "x")])).await,
        concat!(
            r#"{"cause":"call","node":"x","outcome":"refused","data":"#,
            r#"{"cause":"call","node":"y","outcome":"refused","data":{"cause":"loop","node":"x"}}}"#
        )
    );
    let names = r#"{"nodes":{"one":{"operation":"outer"}},"edges":[["$input","one"]]}"#;
    let deep = lab.look(read(names).unwrap(), LIMITS).await.unwrap();
    assert_eq!((deep.levels, deep.nodes), (4, 4));
    let fewer = Limits {
        levels: 3,
        ..LIMITS
    };
    // The node that leads too deep, in the graph where it stands (OG-021). Also if
    // the graphs that it leads to were found before, at a place where they fit.
    let twice = r#"{"nodes":{"fits":{"operation":"middle"},"one":{"operation":"outer"}},"edges":[["$input","fits"],["$input","one"]]}"#;
    for names in [names, twice] {
        let report = lab.look(read(names).unwrap(), fewer).await.unwrap_err();
        assert_eq!(
            plain(&report),
            concat!(
                r#"{"cause":"call","node":"one","outcome":"refused","data":"#,
                r#"{"cause":"call","node":"middle","outcome":"refused","data":"#,
                r#"{"cause":"host","node":"inmost"}}}"#
            )
        );
    }
    // A graph counts as often as it is used.
    let nodes: Vec<_> = (1..=5)
        .map(|at| format!(r#""w{at}":{{"operation":"wide"}}"#))
        .collect();
    let edges: Vec<_> = (1..=5).map(|at| format!(r#"["$input","w{at}"]"#)).collect();
    let wide = format!(
        r#"{{"nodes":{{{}}},"edges":[{}]}}"#,
        nodes.join(","),
        edges.join(",")
    );
    assert_eq!(
        lab.look(read(&wide).unwrap(), LIMITS).await.unwrap().nodes,
        20
    );
    let limits = Limits {
        nodes: 19,
        ..LIMITS
    };
    let report = lab.look(read(&wide).unwrap(), limits).await.unwrap_err();
    assert_eq!(report.stop.cause, Cause::Host);
}

/// With a graph that cannot work a sign-in would not help, and a new run with it
/// can go on only if nothing else is in the way.
#[tokio::test]
async fn a_missing_context_is_the_last_thing_that_is_reported() {
    let two = Does {
        gives: Gives::Several,
        ..does(&["1", "2"])
    };
    let lab = Lab::of(&[("two", two)]);
    let cause = async |edges: Edges<'_>| {
        let found = lab.look(graph(edges), LIMITS).await;
        found.unwrap_err().stop.cause
    };
    let locked = ("$input", "locked");
    assert_eq!(cause(&[locked]).await, Cause::Call);
    let several = [locked, ("locked", "two"), ("two", "a")];
    assert_eq!(cause(&several).await, Cause::Several);
}

#[tokio::test]
async fn a_need_that_is_known_before_the_first_call_names_the_node_at_every_level() {
    let lab = Lab::default().with("inner", graph(&[("$input", "a"), ("a", "locked")]));
    let report = lab
        .look(graph(&[("$input", "inner")]), LIMITS)
        .await
        .unwrap_err();
    let begins = r#"{"cause":"call","node":"inner","outcome":"contextRequired","needs":{"#;
    assert!(report.json().text().starts_with(begins));
    let (challenge, shortened) = report.challenge().unwrap();
    assert!(!shortened);
    let view = challenge.view();
    assert_eq!(
        view.get("message").unwrap().as_str().unwrap(),
        "inner: locked: sign in"
    );
    let at = [
        "schema",
        "properties",
        "nodes",
        "properties",
        "inner",
        "properties",
        "nodes",
    ];
    let inner = at.iter().fold(view, |at, name| at.get(name).unwrap());
    let own = inner.get("properties").unwrap().get("locked").unwrap();
    assert_eq!(own.get("$ref").unwrap().as_str().unwrap(), "#/$defs/a");
    // The description counts unchanged (OG-043): what it refers to is still in it.
    assert!(own.get("$id").is_some() && own.get("$defs").is_some());
    let nobody = r#"{"nodes":{"a":{"operation":"nobody"}},"edges":[["$input","a"]]}"#;
    assert_eq!(
        unfit(&lab, read(nobody).unwrap()).await,
        r#"{"cause":"supplier","node":"a"}"#
    );
}

#[tokio::test(start_paused = true)]
async fn values_go_along_the_edges_as_they_are() {
    let edges = [
        ("$input", "a"),
        ("a", "b"),
        ("a", "c"),
        ("b", "$output"),
        ("c", "$output"),
    ];
    let lab = Lab::of(&[
        ("a", does(&["2.50"])),
        (
            "b",
            Does {
                before: 5,
                ..does(&["\"b\""])
            },
        ),
        (
            "c",
            Does {
                gives: Gives::Several,
                ..does(&["\"c1\"", "\"c2\""])
            },
        ),
    ]);
    let ran = ran(graph(&edges), &["1"], &lab).await;
    ran.end.unwrap();
    assert_eq!(ran.out, ["\"c1\"", "\"c2\"", "\"b\""]);
    assert_eq!(lab.said(), ["a gets 1", "b gets 2.50", "c gets 2.50"]);
}

#[tokio::test(start_paused = true)]
async fn without_a_value_only_a_node_that_the_caller_alone_feeds_is_called() {
    let lab = Lab::of(&[("a", does(&[])), ("s", stream())]);
    let quiet = ran(graph(PIPE), &[], &lab).await;
    quiet.end.unwrap();
    assert_eq!(
        (quiet.out.len(), lab.said()),
        (0, vec!["a gets nothing".into()])
    );
    // null is a value.
    let lab = Lab::of(&[("a", does(&["null"]))]);
    ran(graph(PIPE), &[], &lab).await.end.unwrap();
    assert_eq!(lab.said(), ["a gets nothing", "b gets null"]);
}

#[tokio::test(start_paused = true)]
async fn no_call_of_one_value_starts_on_the_word_of_a_call_that_then_fails() {
    for gives in [Gives::One, Gives::Several, Gives::NotSaid] {
        let check = Does {
            gives,
            after: 5,
            ends: failed,
            ..does(&["true"])
        };
        let lab = Lab::of(&[("check", check)]);
        // The edges between them may not say that several can come.
        let nest = match gives {
            Gives::Several => continue,
            _ => graph(&[("$input", "check"), ("check", "pay")]),
        };
        let ran = ran(nest, &["1"], &lab).await;
        assert_eq!(
            ran.failed(),
            (
                Ending::Failed,
                concat!(
                    r#"{"cause":"call","node":"check","outcome":"failed","identifier":"lab.broken","#,
                    r#""data":1.50,"calls":{"check":{"mayHaveActed":1}}}"#
                )
                .into()
            )
        );
        assert_eq!(lab.said(), ["check gets 1"]);
    }
}

/// A shared unary receiver must not spend an early value before a
/// slower branch either fails or reveals another value (OG-029/030).
#[tokio::test(start_paused = true)]
async fn shared_unary_waits_for_a_delayed_second_producer_before_any_payment() {
    for destination in ["pay", "settle"] {
        let order = sharing(
            &[destination],
            &[
                ("$input", "first"),
                ("$input", "audit"),
                ("first", destination),
                ("audit", destination),
            ],
        );
        for fails in [false, true] {
            let mut audit = Does {
                before: 50,
                ..does(&["2"])
            };
            if fails {
                audit.ends = failed;
            }
            let lab = Lab::of(&[("audit", audit)]).with("settle", graph(&[("$input", "pay")]));
            let ran = ran(order.clone(), &["1"], &lab).await;
            let (ending, mut report) = ran.end.unwrap_err();
            assert_eq!(ending, Ending::Failed);
            while let Some(inner) = report.stop.report.take() {
                report = inner;
            }
            assert_eq!(
                report.stop.cause,
                if fails { Cause::Call } else { Cause::Several }
            );
            let said = lab.said();
            assert!(said.iter().any(|event| event == "first gets 1"));
            assert!(
                !said.iter().any(|event| event.starts_with("pay ")),
                "{destination} {said:?}"
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn values_of_two_calls_meet_only_at_a_shared_node() {
    let edges = [("$input", "a"), ("$input", "b"), ("a", "pay"), ("b", "pay")];
    for (nest, shared) in [(graph(&edges), false), (sharing(&["pay"], &edges), true)] {
        // One branch is silent: the other's value is paid.
        let lab = Lab::of(&[("a", does(&[]))]);
        ran(nest.clone(), &["1"], &lab).await.end.unwrap();
        assert_eq!(lab.said(), ["a gets 1", "b gets 1", "pay gets 1"]);
        let lab = Lab::of(&[("b", does(&["2"]))]);
        let both = ran(nest, &["1"], &lab).await;
        if !shared {
            both.end.unwrap();
            // The two payments have no order.
            let mut said = lab.said();
            said.sort_unstable();
            assert_eq!(said, ["a gets 1", "b gets 1", "pay gets 1", "pay gets 2"]);
            let paid = Count {
                completed: 2,
                ..Count::default()
            };
            assert_eq!(both.calls[2], ("pay".into(), paid));
            continue;
        }
        let (ending, report) = both.failed();
        assert_eq!(ending, Ending::Failed);
        assert_eq!(
            report,
            r#"{"cause":"several","node":"pay","calls":{"a":{"completed":1},"b":{"completed":1}}}"#
        );
        assert!(!lab.said().iter().any(|said| said.starts_with("pay")));
    }
    let lab = Lab::default();
    // The caller's own two values.
    let twice = ran(graph(PIPE), &["1", "2"], &lab).await;
    assert_eq!(
        twice.failed(),
        (Ending::Refused, r#"{"cause":"several","node":"a"}"#.into())
    );
    assert_eq!(lab.said(), [""; 0]);
}

/// The caller feeds a stream, whose answers come back, and a step of one value.
async fn beside_a_step_of_one_value(stream_first: bool, lab: &Lab) -> Nest {
    let mut edges = [("$input", "act"), ("$input", "gate"), ("act", "$output")];
    if !stream_first {
        edges.swap(0, 1);
    }
    lab.look(graph(&edges), LIMITS).await.unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_second_value_for_a_step_of_one_stops_before_the_input_is_read_again() {
    for (offered, cause) in [(1, Cause::Input), (2, Cause::Several)] {
        let lab = Lab::of(&[("act", stream())]);
        let nest = beside_a_step_of_one_value(true, &lab).await;
        let (mut reads, ledger) = (0, Ledger::default());
        let input = async || {
            reads += 1;
            match reads <= offered {
                true => Ok(Some(json("7"))),
                // It would be the cause if it were read first.
                false => Err(Stop::of(Cause::Input)),
            }
        };
        let end = run(&nest, &lab, pace(5), &ledger, input, async |_| Continue(()));
        let (_, report) = end.await.unwrap_err();
        assert_eq!((reads, report.stop.cause), (2, cause), "{report:?}");
        assert_eq!(lab.said(), [""; 0]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_second_value_for_a_step_of_one_keeps_other_steps_from_beginning() {
    for stream_first in [true, false] {
        let lab = Lab::of(&[("act", stream())]);
        let nest = beside_a_step_of_one_value(stream_first, &lab).await;
        let twice = ran_in(&nest, &["7", "7"], &lab, 5).await;
        assert_eq!(
            twice.failed(),
            (
                Ending::Refused,
                r#"{"cause":"several","node":"gate"}"#.into()
            )
        );
        assert_eq!(lab.said(), [""; 0]);
        assert_eq!(twice.out, [""; 0]);

        let once = ran_in(&nest, &["7"], &lab, 5).await;
        once.end.unwrap();
        assert_eq!(once.out, ["7"]);
        assert!(lab.said().contains(&"gate gets 7".into()));

        // One that takes several gets both.
        let lab = Lab::of(&[("act", stream()), ("gate", stream())]);
        let nest = beside_a_step_of_one_value(stream_first, &lab).await;
        let both = ran_in(&nest, &["7", "7"], &lab, 5).await;
        both.end.unwrap();
        assert_eq!(both.out, ["7", "7"]);
        let said = lab.said();
        let gets = said.iter().filter(|said| *said == "gate gets 7");
        assert_eq!(gets.count(), 2, "{said:?}");
    }
}

/// What the caller has got stays given, and the open stream is cut off.
#[tokio::test(start_paused = true)]
async fn a_second_value_for_a_step_of_one_after_a_receipt_goes_nowhere() {
    let lab = Lab::of(&[("act", stream())]);
    let nest = beside_a_step_of_one_value(true, &lab).await;
    let (received, ledger) = (tokio::sync::Notify::new(), Ledger::default());
    let (mut reads, mut out) = (0, Vec::new());
    let input = async || {
        reads += 1;
        if reads == 2 {
            received.notified().await;
        }
        Ok(["7", "8"].get(reads - 1).map(|value| json(value)))
    };
    let output = async |value: JsonValue| {
        out.push(value.text().into_owned());
        received.notify_one();
        Continue(())
    };
    let end = run(&nest, &lab, pace(5), &ledger, input, output).await;
    let (ending, report) = end.unwrap_err();
    assert_eq!(ending, Ending::Failed);
    assert_eq!(
        plain(&report),
        r#"{"cause":"several","node":"gate","calls":{"act":{"mayHaveActed":1}}}"#
    );
    assert_eq!(out, ["7"]);
    assert_eq!(lab.said(), ["act begins", "act gets 7", "act cancelled"]);
}

/// Its input is complete, so it may act already. That its second answer does
/// not fit the next step is no reason to cut it off, or what runs beside it
/// in a graph within (OG-033).
#[tokio::test(start_paused = true)]
async fn a_call_whose_second_answer_does_not_fit_is_left_to_end() {
    let slow = |before, after, values: &'static [&'static str]| Does {
        takes: Takes::Several,
        gives: Gives::Each,
        before,
        after,
        ..does(values)
    };
    let feed = slow(5, 20, &["1", "2"]);
    let pay = slow(50, 0, &[]);
    let inner = graph(&[("$input", "feed"), ("feed", "$output"), ("$input", "pay")]);
    let lab = Lab::of(&[("feed", feed), ("pay", pay)]).with("inner", inner);
    for (from, calls) in [("feed", vec!["feed"]), ("inner", vec!["feed", "pay"])] {
        let edges = [("$input", from), (from, "gate")];
        let (ending, report) = ran(graph(&edges), &["7", "8"], &lab).await.failed();
        assert_eq!(ending, Ending::Failed);
        assert_eq!(
            report,
            format!(
                r#"{{"cause":"several","node":"gate","calls":{{"{from}":{{"completed":1}}}}}}"#
            )
        );
        let mut said = lab.said();
        said.sort_unstable();
        let gets: Vec<_> = calls.iter().map(|name| format!("{name} gets 7")).collect();
        assert_eq!(said, gets, "neither is cancelled, and gate never begins");
    }
}

/// Runs `feed` in front of `next`, by itself and in a graph within, where a
/// payment is at work beside it. `next` refuses a value of it, or has no room.
/// Checks the cause and how the calls count, and returns how long each run took.
async fn feeds(feed: &Does, pay: u64, next: &[&str], room: usize, cause: &str) -> Vec<u64> {
    let declines = Does {
        takes: Takes::Several,
        closes: true,
        before: 50,
        ..does(&[])
    };
    let pay = Does {
        before: pay,
        ..does(&[])
    };
    let mut took = Vec::new();
    for from in ["feed", "inner"] {
        let within = [("$input", "feed"), ("feed", "$output"), ("$input", "pay")];
        let lab = Lab::of(&[
            ("feed", feed.clone()),
            ("pay", pay.clone()),
            ("declines", declines.clone()),
            ("s", stream()),
        ])
        .with("inner", graph(&within));
        let mut edges = vec![("$input", from)];
        edges.extend(next.iter().map(|to| (from, *to)));
        let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
        let pace = Pace {
            size: (room, "it is too much"),
            ..pace(9)
        };
        let began = tokio::time::Instant::now();
        let ran = ran_at(&nest, &["7"], &lab, pace).await;
        took.push(u64::try_from(began.elapsed().as_millis()).unwrap());
        let (ending, report) = ran.failed();
        assert_eq!(ending, Ending::Failed);
        assert!(report.starts_with(cause), "{report}");

        let said = lab.said();
        let cut_off = |name: &str| said.contains(&format!("{name} cancelled"));
        let in_time = feed.after < 100 && pay.before < 100;
        assert_eq!(cut_off("feed"), feed.after >= 100, "{said:?}");
        if from == "inner" {
            assert!(said.contains(&"pay gets 7".into()), "{said:?}");
            assert_eq!(cut_off("pay"), pay.before >= 100, "{said:?}");
        }
        assert!(!said.iter().any(|it| it.starts_with('s')), "{said:?}");
        // It counts by its own end, and not by what became of its values.
        let counted = match in_time && (feed.ends)().is_ok() {
            true => "completed",
            false => "mayHaveActed",
        };
        let count = format!(r#""{from}":{{"{counted}":1}}"#);
        assert!(report.contains(&count), "{count}: {report}");
    }
    took
}
/// A call that has all of its input and gives these values.
fn feed(values: &[&'static str]) -> Does {
    Does {
        gives: Gives::Several,
        before: 5,
        after: 20,
        ..does(values)
    }
}
const ENDS: [fn() -> Result<(), Stop>; 2] = [|| Ok(()), failed];
const DECLINED: &str = r#"{"cause":"notTaken","node":"declines""#;
const NO_ROOM: &str = r#"{"cause":"host","node":"s2""#;

/// Its input is complete, so it may act already. That the next step wants none of
/// its further values is no reason to cut it off, or what runs beside it (OG-033).
#[tokio::test(start_paused = true)]
async fn a_call_whose_values_are_declined_is_left_to_end() {
    // The others wait already when the step declines them, or come after that.
    for between in [0, 10] {
        for ends in ENDS {
            let feed = Does {
                between,
                ends,
                ..feed(&["1", "2", "3"])
            };
            feeds(&feed, 60, &["declines"], usize::MAX, DECLINED).await;
        }
    }
}

/// The same where the values that wait have no room for another one.
#[tokio::test(start_paused = true)]
async fn a_call_whose_values_have_no_room_is_left_to_end() {
    let next = ["s1", "s2"];
    for ends in ENDS {
        let feed = Does {
            between: 10,
            ends,
            ..feed(&["333", "1"])
        };
        feeds(&feed, 60, &next, 5, NO_ROOM).await;
    }

    // The caller does not get a later value without the one that was too much.
    let lab = Lab::of(&[("feed", feed(&["1", "55555", "2"]))]);
    let edges = [("$input", "feed"), ("feed", "$output")];
    let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
    let pace = Pace {
        size: (4, "it is too much"),
        ..pace(9)
    };
    let ran = ran_at(&nest, &["7"], &lab, pace).await;
    let report = r#"{"cause":"host","calls":{"feed":{"completed":1}}}"#;
    assert_eq!(ran.failed(), (Ending::Failed, report.into()));
    assert_eq!(ran.out, ["1"]);
}

/// A slow caller has no place for a value that comes after the stop, and a place
/// again for the one after it. What they get has no gap.
#[tokio::test(start_paused = true)]
async fn a_slow_caller_gets_no_value_after_one_that_a_stop_left_out() {
    // It fills the way to the caller on its own.
    let large: &'static str = format!(r#""{}""#, "x".repeat(1 << 20)).leak();
    let feed = Does {
        between: 10,
        ..feed(&[large, large, "2", "3"])
    };
    let bad = Does {
        before: 20,
        ends: failed,
        ..does(&[])
    };
    let lab = Lab::of(&[("feed", feed), ("bad", bad)]);
    let edges = [("$input", "bad"), ("$input", "feed"), ("feed", "$output")];
    let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
    let (mut one, mut sizes, ledger) = (Some(json("7")), Vec::new(), Ledger::default());
    let input = async || Ok(one.take());
    let out = async |value: JsonValue| {
        sizes.push(value.text().len());
        if sizes.len() == 1 {
            // Until after the third value, and before the fourth.
            tokio::time::sleep(Duration::from_millis(28)).await;
        }
        Continue(())
    };
    let end = run(&nest, &lab, pace(9), &ledger, input, out).await;
    let report = plain(&end.unwrap_err().1);
    assert!(
        report.contains(r#""calls":{"bad":{"mayHaveActed":1},"feed":{"completed":1}}"#),
        "{report}"
    );
    assert_eq!(sizes, [large.len(); 2]);
}

/// What bounds the wait is the patience of the host, counted once from the stop.
#[tokio::test(start_paused = true)]
async fn a_call_that_never_ends_is_cut_off_after_its_values_went_nowhere() {
    let never = 1_000_000;
    let feed = Does {
        after: never,
        ..feed(&["333", "1"])
    };
    let next = ["s1", "s2"];
    let took = feeds(&feed, never, &next, 5, NO_ROOM).await;
    assert_eq!(took, [105, 105]);
    let declined = Does {
        between: 10,
        ..feed
    };
    let took = feeds(&declined, never, &["declines"], usize::MAX, DECLINED).await;
    assert_eq!(took, [115, 115]);
}

/// Nothing holds back a call whose values go nowhere. The time runs out all the same.
#[tokio::test]
async fn a_call_that_gives_without_a_pause_does_not_keep_the_run() {
    struct Host;
    impl Calls for Host {
        async fn call(
            &self,
            _: &str,
            _: &Node,
            _: &str,
            input: &mut Input,
            mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
        ) -> Result<(), Stop> {
            assert_eq!(input.next().await.unwrap().text(), "7");
            // So many that it does not end in time, and that a test ends that waits.
            for _ in 0..3_000_000 {
                assert!(give(json("1")).await.is_continue());
            }
            Ok(())
        }
    }
    for gives in [Gives::Several, Gives::NotSaid] {
        let lab = Lab::of(&[("feed", Does { gives, ..feed(&[]) }), ("s", stream())]);
        let edges = [("$input", "feed"), ("feed", "s1"), ("feed", "s2")];
        let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
        let (mut one, ledger) = (Some(json("7")), Ledger::default());
        let pace = Pace {
            size: (1, "it is too much"),
            ..pace(9)
        };
        let input = async || Ok(one.take());
        let end = run(&nest, &Host, pace, &ledger, input, async |_| Continue(())).await;
        let report = plain(&end.unwrap_err().1);
        assert!(report.starts_with(r#"{"cause":"host""#), "{report}");
        let count = r#""calls":{"feed":{"mayHaveActed":1}}"#;
        assert!(report.contains(count), "{report}");
    }
}

/// Values that no step gets any more take no room, which the answer of a payment
/// still needs on its way to the caller.
#[tokio::test(start_paused = true)]
async fn values_held_back_after_a_stop_take_no_room() {
    let bad = Does {
        before: 5,
        ends: failed,
        ..does(&[])
    };
    let feed = Does {
        gives: Gives::NotSaid,
        before: 10,
        after: 50,
        ..does(&["1234567890"])
    };
    let pay = Does {
        before: 20,
        ..does(&["1"])
    };
    let lab = Lab::of(&[("bad", bad), ("feed", feed), ("pay", pay), ("s", stream())]);
    let edges = [
        ("$input", "bad"),
        ("$input", "feed"),
        ("feed", "s"),
        ("$input", "pay"),
        ("pay", "$output"),
    ];
    let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
    let pace = Pace {
        size: (10, "it is too much"),
        ..pace(9)
    };
    let ran = ran_at(&nest, &["7"], &lab, pace).await;
    let (_, report) = ran.failed();
    assert!(report.starts_with(r#"{"cause":"call","node":"bad""#));
    let calls =
        r#""calls":{"bad":{"mayHaveActed":1},"feed":{"completed":1},"pay":{"completed":1}}}"#;
    assert!(report.ends_with(calls), "{report}");
    assert_eq!(ran.out, ["1"]);
}

/// It said that it takes no more, so it does not wait for the end of an input that
/// stays open. After a stop that end never comes.
#[tokio::test(start_paused = true)]
async fn a_call_that_took_enough_does_not_hold_a_stopped_run_after_its_end() {
    let early = Does {
        takes: Takes::Several,
        gives: Gives::Each,
        closes: true,
        ..feed(&["1", "2"])
    };
    let inner = graph(&[("$input", "early"), ("early", "$output")]);
    let lab = Lab::of(&[("early", early)]).with("inner", inner);
    let within = r#""within":[{"node":"inner","report":{"cause":"cancelled","calls":{"early":{"completed":1}}}}],"#;
    for (from, within, counted) in [
        ("early", "", "completed"),
        ("inner", within, "mayHaveActed"),
    ] {
        let edges = [("$input", from), (from, "gate")];
        let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
        let (mut one, ledger) = (Some(json("7")), Ledger::default());
        let input = async || match one.take() {
            Some(value) => Ok(Some(value)),
            None => std::future::pending().await,
        };
        let began = tokio::time::Instant::now();
        let end = run(&nest, &lab, pace(9), &ledger, input, async |_| Continue(())).await;
        assert_eq!(began.elapsed(), Duration::from_millis(25), "{from}");
        assert_eq!(
            plain(&end.unwrap_err().1),
            format!(
                r#"{{"cause":"several","node":"gate",{within}"calls":{{"{from}":{{"{counted}":1}}}}}}"#
            )
        );
        assert_eq!(lab.said(), ["early gets 7"]);
    }
}

/// The next value of the caller can be ready in the very turn that stops the run.
/// Here no step ends in that turn, so nothing else keeps the run from reading it.
#[tokio::test(start_paused = true)]
async fn the_input_is_not_read_in_the_turn_that_stops_the_run() {
    struct Host(tokio::sync::Notify);
    impl Calls for Host {
        async fn call(
            &self,
            _: &str,
            _: &Node,
            _: &str,
            input: &mut Input,
            mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
        ) -> Result<(), Stop> {
            assert_eq!(input.next().await.unwrap().text(), "7");
            tokio::time::sleep(Duration::from_millis(5)).await;
            self.0.notify_one();
            let _ = give(json("55555")).await;
            assert!(input.next().await.is_none(), "it is cut off here");
            Ok(())
        }
    }
    let lab = Lab::of(&[("act", stream()), ("s", stream())]);
    let edges = [("$input", "act"), ("act", "s")];
    let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
    let (host, ledger) = (Host(tokio::sync::Notify::new()), Ledger::default());
    let pace = Pace {
        size: (4, "it is too much"),
        ..pace(5)
    };
    let mut handed = 0;
    let input = async || {
        if handed > 0 {
            host.0.notified().await;
        }
        handed += 1;
        Ok(Some(json("7")))
    };
    let end = run(&nest, &host, pace, &ledger, input, async |_| Continue(())).await;
    assert_eq!(
        plain(&end.unwrap_err().1),
        r#"{"cause":"host","node":"s","calls":{"act":{"mayHaveActed":1}}}"#
    );
    assert_eq!(handed, 1);
}

#[tokio::test(start_paused = true)]
async fn a_step_has_one_call_for_the_caller_and_one_for_the_step_before_it() {
    let edges = [
        ("$input", "s1"),
        ("s1", "s2"),
        ("$input", "s2"),
        ("s2", "$output"),
    ];
    for (nest, times) in [(graph(&edges), 2), (sharing(&["s2"], &edges), 1)] {
        let lab = Lab::of(&[("s", stream())]);
        let ran = ran(nest, &["1", "2", "3"], &lab).await;
        ran.end.unwrap();
        let mut out = ran.out;
        out.sort_unstable();
        assert_eq!(out, ["1", "1", "2", "2", "3", "3"]);
        let said = lab.said();
        let begins = |name: &str| {
            let line = format!("{name} begins");
            said.iter().filter(|it| **it == line).count()
        };
        assert_eq!((begins("s1"), begins("s2")), (1, times));
        let completed = |completed| Count {
            completed,
            ..Count::default()
        };
        assert_eq!(
            ran.calls,
            [("s1".into(), completed(1)), ("s2".into(), completed(times))]
        );
    }
}

/// Delivery to B stops at the last value until A has received its end.
/// P's outputs have been held until success. No invocation depends on B
/// for any further values, including when B's edge is written first.
#[tokio::test(start_paused = true)]
async fn a_slow_last_delivery_cannot_withhold_another_receivers_end() {
    struct Host {
        large: JsonValue,
        done: tokio::sync::Notify,
        receivers: Cell<usize>,
    }
    impl Calls for Host {
        async fn call(
            &self,
            _: &str,
            node: &Node,
            _: &str,
            input: &mut Input,
            mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
        ) -> Result<(), Stop> {
            assert_eq!(input.next().await.unwrap().text(), "1");
            if node.name == "p" {
                assert!(input.next().await.is_none());
                for value in [json("1"), self.large.clone(), json("3")] {
                    assert!(give(value).await.is_continue());
                }
                return Ok(());
            }
            if node.name == "b" {
                self.done.notified().await;
            }
            assert_eq!(input.next().await.unwrap().text(), self.large.text());
            assert_eq!(input.next().await.unwrap().text(), "3");
            assert!(input.next().await.is_none());
            self.receivers.set(self.receivers.get() + 1);
            if node.name == "a" {
                self.done.notify_one();
            }
            Ok(())
        }
    }
    let producer = Does {
        gives: Gives::NotSaid,
        ..does(&[])
    };
    let lab = Lab::of(&[("p", producer), ("a", stream()), ("b", stream())]);
    // The middle value fills the byte allowance of a way on its own.
    let large = json(&format!(r#""{}""#, "x".repeat(1 << 20)));
    for [first, last] in [["a", "b"], ["b", "a"]] {
        let host = Host {
            large: large.clone(),
            done: tokio::sync::Notify::new(),
            receivers: Cell::default(),
        };
        let edges = [("$input", "p"), ("p", first), ("p", last)];
        let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
        let ledger = Ledger::default();
        let mut value = Some(json("1"));
        let job = run(
            &nest,
            &host,
            pace(5),
            &ledger,
            async || Ok(value.take()),
            async |_| Continue(()),
        );
        tokio::time::timeout(Duration::from_secs(1), job)
            .await
            .expect("A and B waited for each other")
            .unwrap();
        assert_eq!(host.receivers.get(), 2);
    }
}

/// A blocked first delivery must not hide a later failure until the deadline,
/// however many receivers there are.
#[tokio::test(start_paused = true)]
async fn a_blocked_last_delivery_cannot_hide_another_receivers_failure() {
    struct Host {
        middle: JsonValue,
        last: JsonValue,
        blocked: Cell<bool>,
    }
    impl Calls for Host {
        async fn call(
            &self,
            _: &str,
            node: &Node,
            _: &str,
            input: &mut Input,
            mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
        ) -> Result<(), Stop> {
            assert_eq!(input.next().await.unwrap().text(), "1");
            if node.name == "p" {
                assert!(input.next().await.is_none());
                for value in [json("1"), self.middle.clone(), self.last.clone()] {
                    assert!(give(value).await.is_continue());
                }
                return Ok(());
            }
            assert_eq!(node.name, "b");
            assert!(!self.blocked.replace(true));
            std::future::pending().await
        }
    }
    let producer = Does {
        gives: Gives::NotSaid,
        ..does(&[])
    };
    let lab = Lab::of(&[("p", producer), ("b", stream()), ("z", unsaid())]);
    let limits = Limits {
        nodes: 32,
        ..LIMITS
    };
    for width in [30, 31] {
        let names: Vec<_> = (1..width).map(|i| format!("z{i:02}")).collect();
        let mut edges = vec![("$input", "p"), ("p", "b")];
        edges.extend(names.iter().map(|name| ("p", name.as_str())));
        let nest = lab.look(graph(&edges), limits).await.unwrap();
        let host = Host {
            middle: json(&format!(r#""{}""#, "x".repeat(1 << 20))),
            last: json(&format!(r#""{}""#, "y".repeat(100))),
            blocked: Cell::default(),
        };
        // B takes its first byte, then its way fills. The others keep
        // their first byte. There is room for just one final delivery.
        let mut pace = pace(5);
        pace.size.0 = width * host.middle.text().len() + (width - 1) + host.last.text().len();
        pace.time = Some((Duration::from_secs(1), "it is late"));
        let (ledger, mut value) = (Ledger::default(), Some(json("1")));
        let input = async || Ok(value.take());
        let job = run(&nest, &host, pace, &ledger, input, async |_| Continue(()));
        let (ending, report) = tokio::time::timeout(Duration::from_secs(2), job)
            .await
            .expect("the graph stopped")
            .unwrap_err();
        assert!(host.blocked.get());
        assert_eq!((ending, report.stop.cause), (Ending::Failed, Cause::Host));
        assert_eq!(
            report.stop.message.as_deref(),
            Some("it is too much"),
            "{width} receivers"
        );
        assert!(
            report
                .node
                .as_ref()
                .is_some_and(|name| names.contains(name))
        );
    }
}

/// A producer that has succeeded owes no further output. Its own input
/// source can still be open and a later unexpected value still matters.
#[tokio::test(start_paused = true)]
async fn a_receipt_can_precede_the_end_of_the_callers_input() {
    let edges = [("$input", "p"), ("p", "r"), ("r", "$output")];
    for extra in [false, true] {
        let producer = Does {
            takes: Takes::Several,
            gives: Gives::Several,
            closes: true,
            ..does(&["7", "8"])
        };
        let receiver = Does {
            takes: Takes::Several,
            ..does(&["42"])
        };
        let lab = Lab::of(&[("p", producer), ("r", receiver)]);
        let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
        let ledger = Ledger::default();
        let receipt = tokio::sync::Notify::new();
        let mut sent = 0;
        let mut replies = Vec::new();
        let input = async || {
            sent += 1;
            match sent {
                1 => Ok(Some(json("1"))),
                2 => {
                    receipt.notified().await;
                    Ok(extra.then(|| json("2")))
                }
                _ => Ok(None),
            }
        };
        let output = async |value: JsonValue| {
            replies.push(value.text().into_owned());
            receipt.notify_one();
            Continue(())
        };
        let job = run(&nest, &lab, pace(5), &ledger, input, output);
        let result = tokio::time::timeout(Duration::from_secs(1), job)
            .await
            .expect("the receiver never saw its end");
        assert_eq!(replies, ["42"]);
        assert_eq!(lab.said(), ["p gets 1", "r gets 7"]);
        if extra {
            let (ending, report) = result.unwrap_err();
            assert_eq!(
                (ending, report.stop.cause),
                (Ending::Failed, Cause::NotTaken)
            );
            assert_eq!(report.node.as_deref(), Some("p"));
        } else {
            result.unwrap();
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_value_that_a_call_left_unread_is_no_success() {
    let hasty = Does {
        echoes: false,
        ..unsaid()
    };
    let lab = Lab::of(&[("hasty", hasty)]);
    let edges = [("$input", "hasty"), ("hasty", "after")];
    let ran = ran(graph(&edges), &["1", "2"], &lab).await;
    assert_eq!(
        ran.failed(),
        (
            Ending::Failed,
            r#"{"cause":"notTaken","node":"hasty","calls":{"hasty":{"completed":1}}}"#.into()
        )
    );
}

#[tokio::test(start_paused = true)]
async fn an_input_that_breaks_off_never_looks_closed() {
    let hold = Does {
        takes: Takes::Several,
        ..does(&["1"])
    };
    for edges in [
        graph(&[("$input", "hold"), ("hold", "$output")]),
        graph(&[("$input", "s"), ("s", "hold"), ("hold", "$output")]),
        graph(&[("$input", "inner"), ("inner", "$output")]),
    ] {
        let inner = graph(&[("$input", "hold"), ("hold", "$output")]);
        let lab = Lab::of(&[("hold", hold.clone()), ("s", stream())]).with("inner", inner);
        let nest = lab.look(edges, LIMITS).await.unwrap();
        let mut first = Some(json("1"));
        let input = async || {
            tokio::time::sleep(Duration::from_millis(5)).await;
            first.take().map(Some).ok_or(Stop::of(Cause::Input))
        };
        let mut outputs = 0;
        let out = async |_| {
            outputs += 1;
            Continue(())
        };
        let ended = run(&nest, &lab, pace(9), &Ledger::default(), input, out).await;
        let (ending, report) = ended.unwrap_err();
        assert_eq!((ending, report.stop.cause), (Ending::Failed, Cause::Input));
        assert_eq!(outputs, 0, "it answers only once its input has closed");
    }
}

/// Input that breaks off stops a run, and what is at work then has the host's time to
/// end (OG-053), including independent invocations.
#[tokio::test(start_paused = true)]
async fn input_that_breaks_off_stops_ordinary_and_independent_calls() {
    let pay = Does {
        takes: Takes::NotSaid,
        before: 1000,
        closes: true,
        ..does(&["1"])
    };
    let edges = [("$input", "pay"), ("pay", "$output")];
    let around = independent(&["inner"], &[("$input", "inner"), ("inner", "$output")]);
    for (called, end, took) in [
        (
            independent(&["pay"], &edges),
            "may have acted independently",
            105,
        ),
        (graph(&edges), "may have acted", 105),
        // Its caller is the run around it, and that one has stopped (OG-033).
        (around, "may have acted within", 105),
    ] {
        let lab = Lab::of(&[("pay", pay.clone())]).with("inner", graph(&edges));
        let nest = lab.look(called, LIMITS).await.unwrap();
        let (ledger, began) = (Ledger::default(), tokio::time::Instant::now());
        let mut first = Some(json("1"));
        let input = async || {
            if first.is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            first.take().map(Some).ok_or(Stop::of(Cause::Input))
        };
        let out = async |_| Continue(());
        let ended = run(&nest, &lab, pace(9), &ledger, input, out).await;
        let (ending, report) = ended.unwrap_err();
        assert_eq!((ending, report.stop.cause), (Ending::Failed, Cause::Input));
        assert_eq!(began.elapsed(), Duration::from_millis(took), "{end}");
        let calls = ledger.cancelled(&nest).calls;
        let one = Count {
            may_have_acted: 1,
            ..Count::default()
        };
        assert_eq!(calls[0].1, one);
    }
}

/// What waits in front of steps has a limit of size, for all of them together.
#[tokio::test(start_paused = true)]
async fn values_that_wait_together_are_no_more_than_allowed() {
    let lab = Lab::of(&[("a", does(&["12345"])), ("s", stream())]);
    let three = [("$input", "a"), ("a", "b1"), ("a", "b2"), ("a", "b3")];
    let nest = lab.look(graph(&three), LIMITS).await.unwrap();
    // One value of five bytes waits in front of three steps.
    for (most, fits) in [(15, true), (14, false)] {
        let mut pace = pace(9);
        pace.size.0 = most;
        let (ledger, mut first) = (Ledger::default(), Some(json("0")));
        let input = async || Ok(first.take());
        let ended = run(&nest, &lab, pace, &ledger, input, async |_| Continue(())).await;
        let begun = lab.said();
        if fits {
            ended.unwrap();
            assert_eq!(begun.len(), 4, "{begun:?}");
            continue;
        }
        let (ending, report) = ended.unwrap_err();
        assert_eq!((ending, report.stop.cause), (Ending::Failed, Cause::Host));
        assert_eq!(report.node.as_deref(), Some("b3"));
        assert_eq!(report.stop.message.as_deref(), Some("it is too much"));
        assert_eq!(begun, ["a gets 0"], "nothing begins after that");
    }

    // What has gone on no longer counts. At most 64 values wait on each of the two ways,
    // and one at the step itself.
    let pipe = graph(&[("$input", "s"), ("s", "$output")]);
    let nest = lab.look(pipe, LIMITS).await.unwrap();
    let mut pace = pace(9);
    pace.size.0 = (2 * 64 + 1) * 3;
    let (mut left, mut got) = (100..1000, 0);
    let input = async || Ok(left.next().map(|it: i32| json(&it.to_string())));
    let out = async |_| {
        tokio::time::sleep(Duration::from_millis(1)).await;
        got += 1;
        Continue(())
    };
    let ended = run(&nest, &lab, pace, &Ledger::default(), input, out).await;
    ended.unwrap();
    assert_eq!(got, 900);
}

/// Large values that a slow reader has not taken hold back whoever gives them, and
/// are no reason to stop.
#[tokio::test(start_paused = true)]
async fn a_megabyte_waits_in_front_of_a_step_and_then_its_giver_waits() {
    let text = |bytes: usize| -> &'static str {
        let text = format!("\"{}\"", "a".repeat(bytes - 2));
        Box::leak(text.into_boxed_str())
    };
    let half = 512 << 10;
    // The caller has the first one, and is slow. The others wait, if they can.
    for (last, waits) in [(half, false), (half + 1, true), (4 * half, true)] {
        let feed = Does {
            gives: Gives::Several,
            ..does(&[text(half), text(half), text(last)])
        };
        let lab = Lab::of(&[("feed", feed)]);
        let edges = [("$input", "feed"), ("feed", "$output")];
        let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
        let (mut first, mut open) = (Some(json("0")), Vec::new());
        let input = async || Ok(first.take());
        let out = async |_| {
            tokio::time::sleep(Duration::from_millis(5)).await;
            open.push(lab.open.get());
            Continue(())
        };
        let ended = run(&nest, &lab, pace(9), &Ledger::default(), input, out).await;
        ended.unwrap();
        assert_eq!((open.len(), open[0]), (3, usize::from(waits)), "{last}");
    }
}

/// A step that uses no input lets a long feed go by.
#[tokio::test(start_paused = true)]
async fn what_nobody_uses_does_not_wait() {
    let restart = Does {
        takes: Takes::Nothing,
        ..does(&["1"])
    };
    let lab = Lab::of(&[("restart", restart)]);
    let nest = lab.look(graph(&[("$input", "restart")]), LIMITS).await;
    let (nest, mut left, mut pace) = (nest.unwrap(), 100..1000, pace(9));
    pace.size.0 = 65 * 3;
    let input = async || Ok(left.next().map(|it: i32| json(&it.to_string())));
    let out = async |_| Continue(());
    let ended = run(&nest, &lab, pace, &Ledger::default(), input, out).await;
    ended.unwrap();
    assert_eq!(lab.said(), ["restart gets nothing"]);
}

#[tokio::test(start_paused = true)]
async fn a_full_way_to_a_step_does_not_keep_it_from_giving() {
    // Far more than any way holds, twice through steps that give what they get.
    let lab = Lab::of(&[("s", stream()), ("t", stream()), ("both", stream())]);
    let edges = [
        ("$input", "s"),
        ("$input", "both"),
        ("s", "t"),
        ("s", "both"),
        ("t", "both"),
        ("t", "$output"),
        ("both", "$output"),
    ];
    let values: Vec<_> = (0..500).map(|it| it.to_string()).collect();
    let values: Vec<_> = values.iter().map(String::as_str).collect();
    let ran = ran(graph(&edges), &values, &lab);
    let ran = tokio::time::timeout(Duration::from_secs(60), ran).await;
    let ran = ran.expect("nothing waits for itself");
    ran.end.unwrap();
    assert_eq!(ran.out.len(), 4 * 500);
}

#[tokio::test(start_paused = true)]
async fn after_the_first_failure_nothing_begins_and_only_what_may_act_goes_on() {
    let takes = |before| Does {
        before,
        ..does(&["1"])
    };
    let bad = Does {
        before: 5,
        ends: failed,
        ..does(&[])
    };
    // It has given a value, and is still open when the other one fails.
    let feed = Does {
        gives: Gives::Several,
        after: 50,
        ..does(&["1"])
    };
    let lab = Lab::of(&[
        ("bad", bad),
        ("feed", feed),
        ("s", stream()),
        ("slow", takes(50)),
        ("stuck", takes(500)),
    ]);
    let edges = [
        ("$input", "bad"),
        ("$input", "feed"),
        ("feed", "s"),
        ("$input", "slow"),
        ("slow", "next"),
        ("slow", "$output"),
        ("$input", "stuck"),
    ];
    let start = tokio::time::Instant::now();
    let ran = ran(graph(&edges), &["1"], &lab).await;
    assert_eq!(start.elapsed().as_millis(), 105, "no longer than allowed");
    let (ending, report) = ran.failed();
    assert_eq!(ending, Ending::Failed);
    let calls = concat!(
        r#""calls":{"bad":{"mayHaveActed":1},"feed":{"completed":1},"#,
        r#""s":{"mayHaveActed":1},"slow":{"completed":1},"stuck":{"mayHaveActed":1}}}"#
    );
    assert!(report.ends_with(calls), "{report}");
    assert_eq!(ran.out, ["1"], "a receipt still reaches the caller");
    let said = lab.said();
    // Its input did not look closed, although the feed ended well.
    assert!(
        said[4..].iter().any(|said| said == "s cancelled"),
        "{said:?}"
    );
    assert_eq!(said.last().unwrap(), "stuck cancelled");
    assert!(!said.iter().any(|said| said.starts_with("next")));
}

/// An open ancestor neither keeps a finished receiver input open nor
/// turns the bridge reading EOF into a completed handoff.
#[tokio::test(start_paused = true)]
async fn stopping_distinguishes_a_pending_end_from_a_completed_handoff() {
    use tokio::sync::Notify;

    struct Bridge {
        handed_off: bool,
        ready: Notify,
        release: Notify,
    }
    impl Calls for Bridge {
        async fn call(
            &self,
            _: &str,
            node: &Node,
            _: &str,
            input: &mut Input,
            mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
        ) -> Result<(), Stop> {
            match node.name.as_str() {
                "p" => {
                    let value = input.next().await.unwrap();
                    input.tells().takes_no_more();
                    assert!(give(value).await.is_continue());
                    Ok(())
                }
                "r" => {
                    let tells = input.tells();
                    assert!(input.next_for_forwarding().await.is_some());
                    assert!(input.next_for_forwarding().await.is_none());
                    assert!(tells.may_close_input());
                    if self.handed_off {
                        assert!(tells.hand_off_end(|| {}));
                    }
                    self.ready.notify_one();
                    self.release.notified().await;
                    assert!(self.handed_off, "an unfinished input should be cancelled");
                    assert!(!tells.may_ask_again(), "a sibling has failed");
                    assert!(give(json("42")).await.is_continue());
                    Ok(())
                }
                "f" => {
                    assert!(input.next().await.is_some());
                    self.ready.notified().await;
                    self.release.notify_one();
                    failed()
                }
                _ => unreachable!(),
            }
        }
    }
    let lab = Lab::of(&[("p", stream()), ("r", stream()), ("f", stream())]);
    let graph = graph(&[
        ("$input", "p"),
        ("p", "r"),
        ("r", "$output"),
        ("$input", "f"),
    ]);
    let nest = lab.look(graph, LIMITS).await.unwrap();
    for handed_off in [false, true] {
        let host = Bridge {
            handed_off,
            ready: Notify::new(),
            release: Notify::new(),
        };
        let ledger = Ledger::default();
        let mut first = Some(json("1"));
        let input = async || match first.take() {
            Some(value) => Ok(Some(value)),
            None => std::future::pending().await,
        };
        let mut replies = Vec::new();
        let output = async |value: JsonValue| {
            replies.push(value.text().into_owned());
            Continue(())
        };
        let job = run(&nest, &host, pace(5), &ledger, input, output);
        let (_, report) = tokio::time::timeout(Duration::from_secs(1), job)
            .await
            .expect("sibling never failed")
            .unwrap_err();
        assert_eq!(report.node.as_deref(), Some("f"));
        assert_eq!(report.stop.cause, Cause::Call);
        assert_eq!(replies, if handed_off { vec!["42"] } else { vec![] });
    }
}

/// It has what it needs, although more could come (OG-033).
#[tokio::test(start_paused = true)]
async fn a_call_that_takes_no_more_input_is_left_to_end() {
    let bad = Does {
        before: 5,
        ends: failed,
        ..does(&[])
    };
    let feed = Does {
        gives: Gives::Several,
        after: 500,
        ..does(&["1"])
    };
    for (closes, counted) in [(true, "completed"), (false, "mayHaveActed")] {
        let pay = Does {
            takes: Takes::Several,
            before: 50,
            closes,
            ..does(&[])
        };
        let lab = Lab::of(&[("bad", bad.clone()), ("feed", feed.clone()), ("pay", pay)]);
        let edges = [("$input", "bad"), ("$input", "feed"), ("feed", "pay")];
        let (_, report) = ran(graph(&edges), &["1"], &lab).await.failed();
        let pay = format!(r#""pay":{{"{counted}":1}}"#);
        assert!(report.contains(&pay), "{report}");
    }
}

/// A child is waiting on a completed call after failure. While its final
/// report is pending the parent stops supplying input and keeps the receipt.
#[tokio::test(start_paused = true)]
async fn a_nested_failure_stops_input_before_its_final_report() {
    let bad = Does {
        takes: Takes::Several,
        before: 5,
        closes: true,
        ends: failed,
        ..does(&[])
    };
    let slow = Does {
        takes: Takes::Several,
        before: 40,
        closes: true,
        ..does(&["42"])
    };
    let inner = graph(&[("$input", "bad"), ("$input", "slow"), ("slow", "$output")]);
    for sibling in ["other", "second"] {
        let outer = graph(&[
            ("$input", "inner"),
            ("$input", sibling),
            ("inner", "$output"),
        ]);
        let lab = Lab::of(&[
            ("bad", bad.clone()),
            ("slow", slow.clone()),
            ("other", stream()),
        ])
        .with("inner", inner.clone())
        .with("second", graph(&[("$input", "other")]));
        let nest = lab.look(outer, LIMITS).await.unwrap();
        let ledger = Ledger::default();
        let mut sent = 0;
        let input = async || {
            if sent > 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            sent += 1;
            Ok(Some(json(&sent.to_string())))
        };
        let mut replies = Vec::new();
        let output = async |value: JsonValue| {
            replies.push(value.text().into_owned());
            Continue(())
        };
        let job = run(&nest, &lab, pace(5), &ledger, input, output);
        let (_, report) = tokio::time::timeout(Duration::from_secs(1), job)
            .await
            .expect("the child did not report")
            .unwrap_err();
        assert_eq!(report.node.as_deref(), Some("inner"));
        let inner = report.stop.report.as_ref().unwrap();
        assert_eq!(inner.node.as_deref(), Some("bad"));
        assert_eq!(inner.stop.identifier.as_deref(), Some("lab.broken"));
        assert_eq!(sent, 1);
        assert_eq!(replies, ["42"]);
        let log = lab.said();
        assert!(log.iter().any(|line| line == "other cancelled"), "{log:?}");
        assert!(!log.iter().any(|line| line == "other gets 2"), "{log:?}");
    }
}

/// The host's grace period is shared by all visible levels. Cutting off a
/// slow operation does not change the original cause or prove no effect.
#[tokio::test(start_paused = true)]
async fn nested_failure_keeps_one_deadline_and_the_uncertain_call() {
    let bad = Does {
        before: 5,
        ends: failed,
        ..does(&[])
    };
    let slow = Does {
        before: 1000,
        ..does(&["42"])
    };
    let inner = graph(&[("$input", "bad"), ("$input", "slow"), ("slow", "$output")]);
    let middle = graph(&[("$input", "inner"), ("inner", "$output")]);
    let outer = graph(&[("$input", "middle"), ("middle", "$output")]);
    let lab = Lab::of(&[("bad", bad), ("slow", slow)])
        .with("inner", inner)
        .with("middle", middle);
    let nest = lab.look(outer, LIMITS).await.unwrap();
    let began = tokio::time::Instant::now();
    let ran = tokio::time::timeout(Duration::from_secs(1), ran_in(&nest, &["1"], &lab, 5))
        .await
        .expect("the original report was lost");
    assert_eq!(began.elapsed(), Duration::from_millis(105));
    assert!(ran.out.is_empty());
    let (ending, report) = ran.end.unwrap_err();
    assert_eq!(ending, Ending::Failed);
    assert_eq!(report.node.as_deref(), Some("middle"));
    let middle = report.stop.report.as_ref().unwrap();
    assert_eq!(middle.node.as_deref(), Some("inner"));
    let inner = middle.stop.report.as_ref().unwrap();
    assert_eq!(inner.node.as_deref(), Some("bad"));
    assert_eq!(inner.stop.identifier.as_deref(), Some("lab.broken"));
    let slow = inner.calls.iter().find(|(name, _)| name == "slow").unwrap();
    assert_eq!(
        slow.1,
        Count {
            may_have_acted: 1,
            ..Count::default()
        }
    );
}

/// The graph within hears of the stop and ends too, as its input is still open.
/// The report names the place where its output did not fit.
#[tokio::test(start_paused = true)]
async fn a_child_that_is_stopped_does_not_hide_its_output_delivery_failure() {
    let lab = Lab::of(&[("echo", stream()), ("x", stream()), ("y", stream())])
        .with("inner", graph(&[("$input", "echo"), ("echo", "$output")]));
    let outer = graph(&[("$input", "inner"), ("inner", "x"), ("inner", "y")]);
    let nest = lab.look(outer, LIMITS).await.unwrap();
    let mut first = Some(json("1"));
    let input = async || match first.take() {
        Some(value) => Ok(Some(value)),
        None => std::future::pending().await,
    };
    let ledger = Ledger::default();
    let mut pace = pace(5);
    pace.size = (1, "one byte");
    let job = run(&nest, &lab, pace, &ledger, input, async |_| Continue(()));
    let (_, report) = tokio::time::timeout(Duration::from_secs(1), job)
        .await
        .expect("delivery failure did not end the run")
        .unwrap_err();
    assert_eq!(report.stop.cause, Cause::Host);
    assert_eq!(report.node.as_deref(), Some("y"));
    assert_eq!(report.stop.message.as_deref(), Some("one byte"));
}

#[tokio::test(start_paused = true)]
async fn a_graph_within_a_stopped_run_ends_what_it_began_and_begins_nothing() {
    let slow = |before| Does {
        before,
        ..does(&["1"])
    };
    let edges = [("$input", "bad"), ("$input", "inner"), ("inner", "$output")];
    let of = |fails_after| async move {
        let bad = Does {
            before: fails_after,
            ends: failed,
            ..does(&[])
        };
        let lab = Lab::of(&[("bad", bad), ("a", slow(50)), ("b", slow(50))]);
        let lab = lab.with("inner", graph(PIPE));
        (ran(graph(&edges), &[], &lab).await, lab.said())
    };
    // Its first call ends, and its second does not begin.
    let (ran, said) = of(10).await;
    let calls = r#""calls":{"bad":{"mayHaveActed":1},"inner":{"mayHaveActed":1}}}"#;
    let within = r#""within":[{"node":"inner","report":{"cause":"cancelled","calls":{"a":{"completed":1}}}}],"#;
    let (ending, report) = ran.failed();
    assert_eq!(ending, Ending::Failed);
    assert!(report.ends_with(&format!("{within}{calls}")), "{report}");
    assert_eq!((said.len(), ran.out.len()), (2, 0), "{said:?}");
    // All of it has begun, so it ends as it would have.
    let (ran, _) = of(60).await;
    let calls = r#""calls":{"bad":{"mayHaveActed":1},"inner":{"completed":1}}}"#;
    assert!(ran.failed().1.ends_with(calls), "{}", ran.failed().1);
    assert_eq!(ran.out, ["1"]);
}

/// A stop reaches every level, also where a graph holds nothing but another one, all of
/// whose input is there. What works may finish, and what would follow never begins, also
/// if it would have got nothing (OG-033).
#[tokio::test(start_paused = true)]
async fn a_stop_goes_through_graphs_that_hold_only_a_graph() {
    let check = Does {
        before: 10,
        ends: failed,
        ..does(&[])
    };
    for receipt in [&["1"][..], &[]] {
        let pay = Does {
            before: 50,
            ..does(receipt)
        };
        let lab = Lab::of(&[("check", check.clone()), ("pay", pay)])
            .with(
                "y",
                graph(&[("$input", "pay"), ("pay", "book"), ("book", "$output")]),
            )
            .with("x", graph(&[("$input", "y"), ("y", "$output")]))
            .with("w", graph(&[("$input", "x"), ("x", "$output")]));
        let mut report = r#"{"cause":"cancelled","calls":{"pay":{"completed":1}}}"#.to_owned();
        for top in ["y", "x", "w"] {
            let main = graph(&[("$input", "check"), ("$input", top), (top, "$output")]);
            let began = tokio::time::Instant::now();
            let ran = ran(main, &["1"], &lab).await;
            let took = began.elapsed().as_millis();
            let within = format!(r#""within":[{{"node":"{top}","report":{report}}}],"calls":{{"#);
            let calls = format!(r#""{top}":{{"mayHaveActed":1}}}}}}"#);
            let all = format!(r#"{within}"check":{{"mayHaveActed":1}},{calls}"#);
            assert!(ran.failed().1.ends_with(&all), "{}", ran.failed().1);
            let said = lab.said();
            assert!(said.iter().any(|it| it.starts_with("pay ")), "{said:?}");
            assert!(!said.iter().any(|it| it.starts_with("book ")), "{said:?}");
            assert!(ran.out.is_empty() && (50..1000).contains(&took), "{took}");
            report = format!(r#"{{"cause":"cancelled",{within}{calls}"#);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_second_value_from_a_binding_that_gives_one_goes_nowhere() {
    let lab = Lab::of(&[("a", does(&["1", "2"]))]);
    let ran = ran(graph(PIPE), &[], &lab).await;
    let report = r#"{"cause":"host","node":"a","calls":{"a":{"mayHaveActed":1}}}"#;
    assert_eq!(ran.failed(), (Ending::Failed, report.into()));
    assert!(ran.out.is_empty() && lab.said().iter().all(|it| it.starts_with("a ")));
}

/// A supplier can obey the break and still take its time to clean up. Nothing begins
/// meanwhile, and the run does not wait longer than the patience of the host.
#[tokio::test(start_paused = true)]
async fn a_supplier_that_cleans_up_after_a_break_does_not_hide_why() {
    struct Host {
        beside: tokio::sync::Notify,
        broken: tokio::sync::Notify,
        cleanup: u64,
    }
    impl Calls for Host {
        async fn call(
            &self,
            _: &str,
            node: &Node,
            _: &str,
            input: &mut Input,
            mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
        ) -> Result<(), Stop> {
            assert!(input.next().await.is_some());
            match node.name.as_str() {
                "one" => {
                    // Else the stop comes before the other call begins.
                    self.beside.notified().await;
                    assert!(give(json("1")).await.is_continue());
                    assert!(give(json("2")).await.is_break());
                    self.broken.notify_one();
                    tokio::time::sleep(Duration::from_millis(self.cleanup)).await;
                    Err(Stop::of(Cause::Host))
                }
                "beside" => {
                    self.beside.notify_one();
                    self.broken.notified().await;
                    let _ = give(json("1")).await;
                    Ok(())
                }
                name => unreachable!("{name} begins after the break"),
            }
        }
    }
    let inner = graph(&[("$input", "one"), ("one", "next")]);
    let lab = Lab::default().with("inner", inner);
    let beside = [("$input", "beside"), ("beside", "late")];
    let direct = [&[("$input", "one"), ("one", "next")][..], &beside].concat();
    let nested = [&[("$input", "inner")][..], &beside].concat();
    for edges in [direct, nested] {
        let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
        for (cleanup, took) in [(20, 20), (500, 100)] {
            let host = Host {
                beside: tokio::sync::Notify::new(),
                broken: tokio::sync::Notify::new(),
                cleanup,
            };
            let (mut one, ledger) = (Some(json("7")), Ledger::default());
            let input = async || Ok(one.take());
            let began = tokio::time::Instant::now();
            let end = run(
                &nest,
                &host,
                pace(9),
                &ledger,
                input,
                async |_| Continue(()),
            )
            .await;
            assert_eq!(began.elapsed(), Duration::from_millis(took));
            let report = plain(&end.unwrap_err().1);
            for part in [
                r#""cause":"host","node":"one""#,
                r#""one":{"mayHaveActed":1}"#,
                r#""beside":{"completed":1}"#,
            ] {
                assert!(report.contains(part), "{part}: {report}");
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn whatever_comes_to_a_binding_that_uses_no_input_is_taken() {
    let restart = Does {
        takes: Takes::Nothing,
        ..does(&["1"])
    };
    let many = Does {
        gives: Gives::Several,
        ..does(&["1", "2"])
    };
    let none = does(&[]);
    let lab = Lab::of(&[("restart", restart), ("many", many), ("none", none)]);
    let behind = |node| graph(&[("$input", node), (node, "restart"), ("restart", "$output")]);
    ran(behind("many"), &[], &lab).await.end.unwrap();
    assert_eq!(lab.said(), ["many gets nothing", "restart gets nothing"]);
    ran(behind("none"), &[], &lab).await.end.unwrap();
    assert_eq!(lab.said(), ["none gets nothing"]);
}

/// A map with no lookups ignores each admitted value, including false and null.
#[tokio::test(start_paused = true)]
async fn discarded_values_still_obey_the_selected_bindings_duplicate_rule() {
    let restart = Does {
        takes: Takes::UniqueNames,
        ..does(&["1"])
    };
    let feed = |values: &[&'static str]| Does {
        gives: Gives::Several,
        ..does(values)
    };
    let order = graph(&[
        ("$input", "feed"),
        ("feed", "restart"),
        ("restart", "$output"),
    ]);
    for (values, ends_well) in [
        (&["{}", "{\"a\":1}"][..], true),
        (&["null"], true),
        (&["{}", "[]", "false"], true),
        (&[r#"{"x":1,"x":2}"#], false),
        (&["false", r#"[{"x":1,"x":2}]"#], false),
    ] {
        let lab = Lab::of(&[("restart", restart.clone()), ("feed", feed(values))]);
        let ran = ran(order.clone(), &[], &lab).await;
        assert_eq!(ran.end.is_ok(), ends_well, "{values:?}");
        let said = lab.said();
        let called = said.iter().any(|said| said == "restart gets nothing");
        assert_eq!(called, ends_well, "{values:?} {said:?}");
    }

    // What is known of the caller’s values goes through graphs.
    let pass = graph(&[("$input", "$output"), ("$input", "act")]);
    let lab = Lab::of(&[("restart", restart)]).with("pass", pass);
    let edges = [("$input", "pass"), ("pass", "restart"), ("$input", "act")];
    for order in [graph(&edges), independent(&["pass"], &edges)] {
        for (count, duplicate_names, fits) in [(1, true, false), (1, false, true), (0, false, true)]
        {
            let known = Known {
                count,
                duplicate_names,
            };
            let looked = look_with_input("main", order.clone(), &lab, LIMITS, known).await;
            assert_eq!(looked.is_ok(), fits, "{known:?}");
            if let Err(report) = looked {
                let said = r#"{"cause":"call","node":"restart","outcome":"refused"}"#;
                assert_eq!(plain(&report), said);
            }
        }
    }
    assert!(lab.said().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_slow_caller_holds_back_only_its_own_values() {
    let lab = Lab::of(&[("s", stream()), ("last", stream())]);
    let edges = [("$input", "s"), ("s", "$output"), ("s", "last")];
    let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
    let (mut left, ledger, mut got) = (0..40, Ledger::default(), 0);
    let input = async || Ok(left.next().map(|it: i32| json(&it.to_string())));
    let out = async |_| {
        if got == 0 {
            // It waits for what the other branch does with the last value.
            while !lab.log.borrow().iter().any(|said| said == "last gets 39") {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        got += 1;
        Continue(())
    };
    let run = run(&nest, &lab, pace(9), &ledger, input, out);
    let ended = tokio::time::timeout(Duration::from_secs(5), run).await;
    ended.expect("it does not wait for itself").unwrap();
    assert_eq!(got, 40);
}

/// What is not known is told, at every level, and nothing is refused for it.
#[tokio::test]
async fn a_node_of_which_something_is_not_known_is_named() {
    let gives = Does {
        takes: Takes::One,
        ..unsaid()
    };
    let lab = Lab::of(&[("s", unsaid()), ("gives", gives)])
        .with("inner", graph(&[("$input", "s"), ("s", "$output")]));
    let edges = [
        ("$input", "a"),
        ("a", "inner"),
        ("inner", "$output"),
        ("a", "gives"),
    ];
    let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
    let mut unsaid = nest.unsaid();
    unsaid.sort_by_key(|it| it.nodes.join("/"));
    let said = |names: &[&str], takes, gives| Unsaid {
        nodes: names.iter().map(|&name| name.to_owned()).collect(),
        takes,
        gives,
    };
    assert_eq!(
        unsaid,
        [
            said(&["gives"], false, true),
            said(&["inner", "s"], true, true)
        ]
    );
}

/// Of what is not known, only the caller's own values and what the caller gets move on
/// at once. Everything else waits until its call has ended (OG-029, OG-031).
#[tokio::test(start_paused = true)]
async fn what_is_not_known_waits_for_the_end_of_the_calls_before_it() {
    let gives = |gives, ends| Does {
        gives,
        after: 5,
        ends,
        ..does(&["1", "2"])
    };
    let edges = [("$input", "a"), ("a", "b"), ("b", "$output")];
    let within = || graph(&[("$input", "b"), ("b", "$output")]);
    let around = [("$input", "a"), ("a", "inner"), ("inner", "$output")];
    for edges in [edges, around] {
        for (gives, b, began) in [
            (gives(Gives::Several, failed), stream(), true),
            (gives(Gives::Several, failed), unsaid(), false),
            (gives(Gives::NotSaid, failed), stream(), false),
        ] {
            let lab = Lab::of(&[("a", gives), ("b", b)]).with("inner", within());
            ran(graph(&edges), &["1"], &lab).await.failed();
            let said = lab.said();
            assert_eq!(said.contains(&"b begins".into()), began, "{said:?}");
        }
        // Every value is there once the call has ended well, and in order.
        for gives in [
            gives(Gives::Several, || Ok(())),
            gives(Gives::NotSaid, || Ok(())),
        ] {
            let lab = Lab::of(&[("a", gives), ("b", unsaid())]).with("inner", within());
            let ran = ran(graph(&edges), &["1"], &lab).await;
            ran.end.unwrap();
            assert_eq!(ran.out, ["1", "2"]);
        }
    }
}

/// Values that are held back count as values that wait.
#[tokio::test(start_paused = true)]
async fn values_that_are_held_back_take_room() {
    let gives = Does {
        gives: Gives::NotSaid,
        ..does(&["1111", "2222", "3333"])
    };
    let lab = Lab::of(&[("a", gives), ("b", stream())]);
    let edges = [("$input", "a"), ("a", "b"), ("b", "$output")];
    let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
    for (room, ends) in [(12, None), (11, Some(r#""cause":"host","node":"a""#))] {
        let pace = Pace {
            size: (room, "it is too much"),
            ..pace(9)
        };
        let (mut one, ledger) = (Some(json("1")), Ledger::default());
        let input = async || Ok(one.take());
        let ended = run(&nest, &lab, pace, &ledger, input, async |_| Continue(())).await;
        match ends {
            None => ended.unwrap(),
            Some(report) => {
                let found = plain(&ended.unwrap_err().1);
                assert!(found.contains(report), "{found}");
                assert!(!lab.said().contains(&"b begins".into()));
            }
        }
        lab.said();
    }
}

/// OG-033: once in a call, not after the stop, also of the graph around it, and the
/// report names the node.
#[tokio::test(start_paused = true)]
async fn a_supplier_can_be_asked_once_more_until_the_run_stops() {
    let slow = Does {
        before: 50,
        ..does(&["1"])
    };
    let bad = Does {
        before: 10,
        ends: failed,
        ..does(&[])
    };
    let lab = Lab::of(&[("slow", slow), ("bad", bad)])
        .with("inner", graph(&[("$input", "slow"), ("slow", "$output")]));
    let edges = [("$input", "inner"), ("$input", "bad")];
    let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
    let (mut one, ledger) = (Some(json("1")), Ledger::default());
    let input = async || Ok(one.take());
    let watch = async {
        tokio::time::sleep(Duration::from_millis(5)).await;
        let tells = lab.tells.borrow()["slow"].clone();
        assert!(tells.may_ask_again() && tells.asks_again());
        assert!(!tells.may_ask_again() && !tells.asks_again(), "only once");
        assert!(!tells.may_close_input(), "the first input is complete");
        assert!(
            tells.begin_handoff() && tells.may_close_input(),
            "a retry is no stop"
        );
        tells.takes_no_more();
        let other = lab.tells.borrow()["bad"].clone();
        assert!(other.may_ask_again());
    };
    let run = run(&nest, &lab, pace(9), &ledger, input, async |_| Continue(()));
    let (ended, ()) = tokio::join!(run, watch);
    let report = plain(&ended.unwrap_err().1);
    assert!(
        report.contains(r#""askedAgain":["inner/slow"]"#),
        "{report}"
    );

    // The same without the first second question: the stop forbids it at every level.
    let (mut one, ledger) = (Some(json("1")), Ledger::default());
    let input = async || Ok(one.take());
    let watch = async {
        tokio::time::sleep(Duration::from_millis(11)).await;
        let tells = lab.tells.borrow()["slow"].clone();
        assert!(!tells.may_ask_again());
        assert!(!tells.may_close_input(), "no new clean end after a stop");
    };
    let run = ob_graph::run(&nest, &lab, pace(9), &ledger, input, async |_| Continue(()));
    let (ended, ()) = tokio::join!(run, watch);
    let report = plain(&ended.unwrap_err().1);
    assert!(!report.contains("askedAgain"), "{report}");
}

#[tokio::test(start_paused = true)]
async fn the_ending_says_whether_anything_was_done() {
    let edges = [("$input", "a"), ("a", "$output"), ("$input", "b")];
    let end = |a: Does, b: Does| async move {
        let lab = Lab::of(&[("a", a), ("b", b)]);
        ran(graph(&edges), &["1"], &lab).await.failed()
    };
    let late = |ends| Does {
        before: 5,
        ends,
        ..does(&[])
    };
    let no_effect = r#""calls":{"a":{"noEffect":1}}"#;
    // b is left to end (OG-033), and then it is known what it did (OG-035).
    let (ending, report) = end(late(refused), late(refused)).await;
    assert_eq!(ending, Ending::Refused);
    assert!(report.contains(r#""b":{"noEffect":1}"#), "{report}");
    let too_long = Does {
        before: 500,
        ..late(refused)
    };
    let (ending, report) = end(late(refused), too_long).await;
    assert_eq!(ending, Ending::Failed, "b was open and may have acted");
    assert!(report.contains(r#""b":{"mayHaveActed":1}"#), "{report}");
    // Nothing else had begun.
    let alone = |ends| async move {
        let lab = Lab::of(&[("a", late(ends))]);
        ran(graph(PIPE), &["1"], &lab).await
    };
    let (ending, report) = alone(refused).await.failed();
    assert_eq!(ending, Ending::Refused);
    assert!(report.contains(no_effect) && report.contains(r#""outcome":"refused""#));
    let need = alone(needs).await;
    let (ending, report) = need.failed();
    assert_eq!(ending, Ending::ContextRequired);
    // After an effect it is a failure, and the report is all that a caller gets.
    assert!(
        report.contains(r#""description":{"message":"sign in""#),
        "{report}"
    );
    assert!(need.end.unwrap_err().1.challenge().is_some());
    // The caller has a value: it is no refusal any more.
    let gave = Does {
        gives: Gives::NotSaid,
        ends: refused,
        ..does(&["1"])
    };
    let lab = Lab::of(&[("a", gave)]);
    let gave = ran(graph(&edges[..2]), &[], &lab).await;
    assert_eq!((gave.out.len(), gave.failed().0), (1, Ending::Failed));
    // The host says that a call did not begin.
    let not_begun = Does {
        ends: || Err(Stop::not_begun("not here")),
        ..does(&[])
    };
    let lab = Lab::of(&[("a", not_begun)]);
    let not_begun = ran(graph(PIPE), &[], &lab).await;
    assert_eq!(
        not_begun.failed(),
        (Ending::Refused, r#"{"cause":"host","node":"a"}"#.into())
    );
    // Or that it stopped one that had begun, and then nobody knows how far it got.
    let stopped = Does {
        ends: || Err(Stop::said(Cause::Host, "too much")),
        ..does(&[])
    };
    let lab = Lab::of(&[("a", stopped)]);
    let (ending, report) = ran(graph(PIPE), &[], &lab).await.failed();
    let counted = r#"{"cause":"host","node":"a","calls":{"a":{"mayHaveActed":1}}}"#;
    assert_eq!((ending, &*report), (Ending::Failed, counted));
}

/// What a call ends with can be as long and as deep as it likes. The ending and who did
/// what are told all the same.
#[test]
fn a_report_that_would_be_too_long_is_shortened_and_says_so() {
    let long = "a".repeat(70_000);
    let count = Count {
        completed: 1,
        ..Count::default()
    };
    let deep = JsonValue::parse(format!("{}{}", "[".repeat(10_000), "]".repeat(10_000)));
    let data = [
        json(&format!("{long:?}")),
        deep.expect("it is as deep as a value may be"),
    ];
    for data in data {
        let mut report = Report::refused(Stop {
            outcome: Some(Outcome::Failed),
            data: Some(data),
            message: Some(long.clone()),
            ..Stop::of(Cause::Call)
        });
        report.node = Some("pay".into());
        report.calls = vec![("check".into(), count)];
        let within = Report::refused(Stop {
            report: Some(report.clone()),
            ..Stop::of(Cause::Call)
        });
        for report in [&report, &within] {
            let text = report.json().text().into_owned();
            assert!(text.len() < 64 << 10, "{}", text.len());
            assert!(
                text.contains(r#""calls":{"check":{"completed":1}}"#),
                "{text}"
            );
            assert!(text.contains("this report is shortened"), "{text}");
            assert!(!text.contains(&long[..2000]));
        }
        // Then who did what goes too, and the cause stays.
        report.calls = vec![(long.clone(), count)];
        let text = report.json().text().into_owned();
        assert!(text.contains(r#""node":"pay""#) && !text.contains("calls"));
        report.node = Some(long.clone());
        let text = report.json().text().into_owned();
        assert!(text.starts_with(r#"{"cause":"call","message":"#), "{text}");
    }
    let short = Report::refused(Stop::said(Cause::Host, "no"));
    assert_eq!(short.json().text(), r#"{"cause":"host","message":"no"}"#);

    // A need stays one that a caller can read.
    let schema = format!(r#"{{"message":"sign in","schema":{{"description":{long:?}}}}}"#);
    let said = format!(r#"{{"message":{long:?},"schema":{{}}}}"#);
    for (description, node) in [(&schema, "s"), (&said, "s"), (&schema, &*long)] {
        let mut stop = Stop::needs(json(description));
        stop.needs.as_mut().unwrap().nodes = vec![node.into()];
        let (challenge, shortened) = Report::refused(stop).challenge().unwrap();
        let text = challenge.text();
        assert!(shortened && text.contains("this description is shortened"));
        let schema = challenge.view().get("schema").unwrap();
        assert!(
            text.len() < 64 << 10 && schema.members().is_some(),
            "{text}"
        );
        let at_its_place = text.contains(r#""required":["nodes"]"#);
        assert_eq!(at_its_place, node == "s", "{text}");
    }
}

#[tokio::test(start_paused = true)]
async fn no_more_calls_of_one_value_are_open_than_allowed() {
    let names = ["a", "b", "c", "d", "e"];
    let lab = Lab::of(&names.map(|name| {
        (
            name,
            Does {
                before: 5,
                ..does(&["1"])
            },
        )
    }));
    let nest = lab
        .look(graph(&names.map(|name| ("$input", name))), LIMITS)
        .await
        .unwrap();
    for (allowed, most) in [(0, 1), (1, 1), (2, 2), (9, 5)] {
        lab.most.set(0);
        ran_in(&nest, &[], &lab, allowed).await.end.unwrap();
        assert_eq!((lab.most.get(), lab.said().len()), (most, 5));
    }
}

/// A call whose values can all wait for it needs no other one open. One that uses
/// them as they come does, and then the graph is refused before anything begins.
#[tokio::test(start_paused = true)]
async fn a_host_of_few_calls_refuses_what_it_cannot_carry_out_and_never_stands_still() {
    let several = |gives| Does {
        takes: Takes::Several,
        gives,
        ..does(&["1"])
    };
    let feed = Does {
        gives: Gives::Several,
        after: 5,
        ..does(&["1", "2", "3"])
    };
    let lab = Lab::of(&[("join", several(Gives::One)), ("feed", feed)]);
    let join = [
        ("$input", "a"),
        ("$input", "b"),
        ("a", "join"),
        ("b", "join"),
        ("join", "$output"),
    ];
    let live = [("$input", "feed"), ("feed", "join"), ("join", "$output")];
    for (edges, calls, outputs) in [(&join[..], 1, 2), (&live, 2, 1)] {
        let limits = Limits { calls, ..LIMITS };
        let nest = lab.look(graph(edges), limits).await.unwrap();
        lab.most.set(0);
        let ran = ran_in(&nest, &["1"], &lab, calls);
        let ran = tokio::time::timeout(Duration::from_secs(5), ran).await;
        let ran = ran.expect("no call waits for another that waits for it");
        ran.end.unwrap();
        assert_eq!((ran.out.len(), lab.most.get()), (outputs, calls));
        if calls > 1 {
            let limits = Limits { calls: 1, ..LIMITS };
            let report = lab.look(graph(edges), limits).await.unwrap_err();
            assert_eq!((report.stop.cause, report.node), (Cause::Host, None));
        }
    }
}

/// One place is enough where nobody who holds it waits for another call.
#[tokio::test(start_paused = true)]
async fn a_place_that_nobody_needs_any_more_is_used() {
    let join = Does {
        takes: Takes::Several,
        ..does(&["1"])
    };
    let slow = Does {
        before: 5,
        ..does(&["1"])
    };
    let lab = Lab::of(&[("join", join), ("p", slow)])
        .with("inner", graph(&[("$input", "join"), ("join", "$output")]));
    // How many are open at the most with one place, and with two.
    for first in ["join", "inner"] {
        let then = "p";
        let after = [1, 2].map(|at| format!("{then}{at}"));
        let mut edges = vec![("$input", first)];
        edges.extend(after.iter().map(|then| (first, &**then)));
        for calls in [1, 2] {
            let limits = Limits { calls, ..LIMITS };
            let looked = lab.look(graph(&edges), limits).await;
            lab.most.set(0);
            let nest = looked.unwrap();
            let ran = ran_in(&nest, &["1"], &lab, calls);
            let ran = tokio::time::timeout(Duration::from_secs(5), ran).await;
            ran.expect("no call waits for ever").end.unwrap();
            assert_eq!(lab.most.get(), calls, "{first}");
        }
    }
}

/// One that takes several begins with the first that comes, if there is room beside
/// those that still give (OG-029).
#[tokio::test(start_paused = true)]
async fn an_answer_need_not_wait_for_a_slower_one() {
    let slow = Does {
        before: 50,
        ..does(&["2"])
    };
    let echo = Does {
        takes: Takes::Several,
        gives: Gives::Each,
        ..stream()
    };
    let lab = Lab::of(&[("slow", slow), ("echo", echo)]);
    let edges = [
        ("$input", "quick"),
        ("$input", "slow"),
        ("quick", "echo"),
        ("slow", "echo"),
        ("echo", "$output"),
    ];
    for (calls, begins_early) in [(1, false), (2, true), (5, true)] {
        let limits = Limits { calls, ..LIMITS };
        let nest = lab.look(graph(&edges), limits).await.unwrap();
        let (ledger, mut first, began) = (
            Ledger::default(),
            Some(json("0")),
            tokio::time::Instant::now(),
        );
        let mut came = Vec::new();
        let out = async |_| {
            came.push(began.elapsed().as_millis());
            Continue(())
        };
        let run = run(
            &nest,
            &lab,
            pace(calls),
            &ledger,
            async || Ok(first.take()),
            out,
        );
        let ended = tokio::time::timeout(Duration::from_secs(5), run).await;
        ended.expect("one place is left for the slow one").unwrap();
        assert_eq!((came.len(), came[0] < 50), (2, begins_early), "{calls}");
    }
}

/// The ending then says whether anything was done, as after any other stop (OG-034).
#[tokio::test(start_paused = true)]
async fn a_run_whose_time_is_up_before_a_call_began_is_refused() {
    let lab = Lab::default();
    for edges in [graph(PIPE), independent(&["a"], PIPE)] {
        let nest = lab.look(edges, LIMITS).await.unwrap();
        let (ledger, mut pace) = (Ledger::default(), pace(5));
        pace.time = Some((Duration::from_secs(1), "it is late"));
        // The caller neither gives a value nor closes the input.
        let input = async || std::future::pending().await;
        let run = run(&nest, &lab, pace, &ledger, input, async |_| Continue(()));
        let ended = tokio::time::timeout(Duration::from_secs(5), run).await;
        let (ending, report) = ended.expect("it ends").unwrap_err();
        assert_eq!(
            (ending, &*plain(&report)),
            (Ending::Refused, r#"{"cause":"host"}"#)
        );
        assert!(lab.said().is_empty());
    }
}

/// After a stop, and once its time is up (OG-032), a run ends whoever does not read.
#[tokio::test(start_paused = true)]
async fn a_caller_who_never_reads_keeps_no_run_from_its_end() {
    let feed = Does {
        gives: Gives::Several,
        ..does(&["1"; 200])
    };
    let fails = Does {
        before: 5,
        ends: failed,
        ..does(&[])
    };
    let lab = Lab::of(&[("feed", feed), ("bad", fails)]);
    let edges = [("$input", "feed"), ("feed", "$output"), ("$input", "bad")];
    for (edges, cause) in [(&edges[..], Cause::Call), (&edges[..2], Cause::Host)] {
        let nest = lab.look(graph(edges), LIMITS).await.unwrap();
        let (ledger, mut pace) = (Ledger::default(), pace(5));
        pace.time = Some((Duration::from_secs(1), "it is late"));
        let out = async |_| std::future::pending().await;
        let run = run(&nest, &lab, pace, &ledger, async || Ok(None), out);
        let ended = tokio::time::timeout(Duration::from_secs(5), run).await;
        let (ending, report) = ended.expect("it ends").unwrap_err();
        assert_eq!((ending, report.stop.cause), (Ending::Failed, cause));
        let (_, count) = &report
            .calls
            .iter()
            .find(|(node, _)| node == "feed")
            .unwrap();
        assert_eq!(count.completed, 1, "it was left to end");
        let why = report.stop.message.as_deref();
        assert_eq!(why == Some("it is late"), cause == Cause::Host);
    }
}

#[tokio::test(start_paused = true)]
async fn output_that_nobody_takes_cancels_the_run() {
    let lab = Lab::of(&[
        (
            "a",
            Does {
                gives: Gives::Several,
                ..does(&["1", "2", "3"])
            },
        ),
        (
            "b",
            Does {
                before: 50,
                ..does(&[])
            },
        ),
    ]);
    let edges = [("$input", "a"), ("$input", "b"), ("a", "$output")];
    let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
    let (mut taken, ledger) = (0, Ledger::default());
    let end = run(
        &nest,
        &lab,
        pace(9),
        &ledger,
        async || Ok(None),
        async |_| {
            taken += 1;
            Break(())
        },
    );
    let (ending, report) = end.await.unwrap_err();
    let cancelled = (Ending::Cancelled, Cause::Cancelled);
    assert_eq!((ending, report.stop.cause), cancelled);
    assert_eq!(taken, 1);
    assert_eq!(lab.open.get(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_run_that_is_cut_off_leaves_what_is_known_of_its_calls() {
    let lab = Lab::of(&[(
        "b",
        Does {
            before: 500,
            ..does(&[])
        },
    )]);
    let nest = lab.look(graph(PIPE), LIMITS).await.unwrap();
    let ledger = Ledger::default();
    let mut input = Some(json("1"));
    let run = run(
        &nest,
        &lab,
        pace(9),
        &ledger,
        async || Ok(input.take()),
        async |_| Continue(()),
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(20), run)
            .await
            .is_err()
    );
    assert_eq!(
        plain(&ledger.cancelled(&nest)),
        r#"{"cause":"cancelled","calls":{"a":{"completed":1},"b":{"mayHaveActed":1}}}"#
    );
    let tells = lab.tells.borrow()["b"].clone();
    assert!(!tells.may_ask_again());
    assert!(!tells.begin_handoff());
    assert!(!tells.hand_off_end(|| panic!("new close after cancellation")));
    // Whoever stopped the call can know better.
    tells.did_nothing();
    assert_eq!(
        plain(&ledger.cancelled(&nest)),
        r#"{"cause":"cancelled","calls":{"a":{"completed":1},"b":{"noEffect":1}}}"#
    );
}

#[tokio::test(start_paused = true)]
async fn the_input_can_be_output_as_it_is() {
    let lab = Lab::default();
    let edges = [("$input", "$output"), ("$input", "a")];
    let ran = ran(graph(&edges), &["1.0"], &lab).await;
    ran.end.unwrap();
    assert_eq!(ran.out, ["1.0"]);
}

/// The supplier has all of its input, so it goes on after a delivery that failed.
/// The run knows of that delivery at once, and begins nothing meanwhile.
#[tokio::test(start_paused = true)]
async fn a_failed_delivery_stops_dispatch_before_the_supplier_returns() {
    struct Host {
        ready: tokio::sync::Notify,
        delivered: tokio::sync::Notify,
        accepted: Cell<Option<bool>>,
        started: RefCell<Vec<String>>,
        rest: u64,
    }
    impl Calls for Host {
        async fn call(
            &self,
            _: &str,
            node: &Node,
            _: &str,
            input: &mut Input,
            mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
        ) -> Result<(), Stop> {
            self.started.borrow_mut().push(node.name.clone());
            assert!(input.next().await.is_some());
            assert!(input.next().await.is_none());
            match node.name.as_str() {
                "producer" => {
                    self.ready.notified().await;
                    let sent = give(json("123456789")).await;
                    self.accepted.set(Some(sent.is_continue()));
                    self.delivered.notify_one();
                    if self.rest != 0 {
                        tokio::time::sleep(Duration::from_millis(self.rest)).await;
                    }
                }
                "sibling" => {
                    self.ready.notify_one();
                    self.delivered.notified().await;
                    let _ = give(json("2")).await;
                }
                "destination" | "late" => {}
                _ => unreachable!(),
            }
            Ok(())
        }
    }

    let producer = Does {
        gives: Gives::Several,
        ..does(&[])
    };
    let lab = Lab::of(&[("producer", producer), ("destination", stream())]);
    let nest = lab
        .look(
            graph(&[
                ("$input", "producer"),
                ("$input", "sibling"),
                ("producer", "destination"),
                ("sibling", "late"),
            ]),
            LIMITS,
        )
        .await
        .unwrap();
    let lab = lab.with(
        "inner",
        graph(&[("$input", "producer"), ("producer", "destination")]),
    );
    let nested = lab
        .look(
            graph(&[
                ("$input", "inner"),
                ("$input", "sibling"),
                ("sibling", "late"),
            ]),
            LIMITS,
        )
        .await
        .unwrap();
    for (nest, inside) in [(&nest, false), (&nested, true)] {
        for (size, rest) in [(64, 20), (4, 0), (4, 20), (4, 500)] {
            let host = Host {
                ready: tokio::sync::Notify::new(),
                delivered: tokio::sync::Notify::new(),
                accepted: Cell::default(),
                started: RefCell::default(),
                rest,
            };
            let mut pace = pace(5);
            pace.size.0 = size;
            pace.time = Some((Duration::from_millis(200), "timeout"));
            let mut first = Some(json("1"));
            let ledger = Ledger::default();
            let began = tokio::time::Instant::now();
            let job = run(
                nest,
                &host,
                pace,
                &ledger,
                async || Ok(first.take()),
                async |_| Continue(()),
            );
            let end = tokio::time::timeout(Duration::from_secs(1), job)
                .await
                .expect("the run ended");
            let mut starts = host.started.into_inner();
            starts.sort();
            assert_eq!(host.accepted.get(), Some(true), "it is not cut off");
            if size == 64 {
                end.unwrap();
                assert_eq!(starts, ["destination", "late", "producer", "sibling"]);
            } else {
                assert_eq!(starts, ["producer", "sibling"], "rest={rest}");
                let (ending, report) = end.unwrap_err();
                assert_eq!(ending, Ending::Failed);
                if rest == 500 {
                    assert_eq!(began.elapsed(), Duration::from_millis(100));
                }
                let sibling = report
                    .calls
                    .iter()
                    .find(|(name, _)| name == "sibling")
                    .unwrap();
                assert_eq!(sibling.1.completed, 1);
                let report = if inside {
                    assert_eq!(report.node.as_deref(), Some("inner"));
                    report.stop.report.as_deref().unwrap()
                } else {
                    &report
                };
                assert_eq!(report.stop.cause, Cause::Host);
                assert_eq!(report.node.as_deref(), Some("destination"));
                assert_eq!(report.stop.message.as_deref(), Some("it is too much"));
                let mut calls = report.calls.iter();
                let (_, producer) = calls.find(|(name, _)| name == "producer").unwrap();
                let in_time = usize::from(rest != 500);
                let ended = (producer.completed, producer.may_have_acted);
                assert_eq!(ended, (in_time, 1 - in_time), "rest={rest}");
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_known_input_returns_by_two_paths_in_one_nested_call() {
    let outer = graph(&[("$input", "inner"), ("inner", "gate"), ("gate", "$output")]);
    let inner = graph(&[
        ("$input", "$output"),
        ("$input", "child"),
        ("child", "$output"),
    ]);
    let child = graph(&[("$input", "$output"), ("$input", "sink")]);
    for sink in [does(&[]), does(&["1"])] {
        let lab = Lab::of(&[("sink", sink)])
            .with("child", child.clone())
            .with("inner", inner.clone());
        // An open caller need not supply a value. Ordinary preparation
        // remains possible until a host actually has a value.
        lab.look(outer.clone(), LIMITS).await.unwrap();
        let report = look_with_input("main", outer.clone(), &lab, LIMITS, 1)
            .await
            .unwrap_err();
        assert_eq!(plain(&report), r#"{"cause":"several","node":"gate"}"#);
        assert!(lab.said().is_empty());
    }

    // One ordinary reply is only an upper bound. Never count it as
    // a second direct return. A silent child leaves just the input.
    for child in [does(&[]), does(&["1"])] {
        let silent = child.values.is_empty();
        let lab = Lab::of(&[("child", child), ("gate", does(&["7"]))]).with("inner", inner.clone());
        let nest = look_with_input("main", outer.clone(), &lab, LIMITS, 1)
            .await
            .unwrap();
        let result = ran_in(&nest, &["7"], &lab, 5).await;
        if silent {
            result.end.unwrap();
            assert_eq!(result.out, ["7"]);
        } else {
            assert_eq!(result.end.unwrap_err().1.stop.cause, Cause::Several);
            assert!(!lab.said().iter().any(|line| line.starts_with("gate ")));
        }
    }

    let lab = Lab::of(&[("gate", stream())])
        .with("inner", inner)
        .with("child", child);
    let nest = look_with_input("main", outer, &lab, LIMITS, 1)
        .await
        .unwrap();
    let result = ran_in(&nest, &["7"], &lab, 5).await;
    result.end.unwrap();
    assert_eq!(result.out, ["7", "7"]);
    assert_eq!(lab.said().iter().filter(|s| *s == "gate begins").count(), 1);
}

#[tokio::test(start_paused = true)]
async fn guaranteed_returns_survive_visible_nesting() {
    let receiver = graph(&[("$input", "inner"), ("inner", "gate")]);
    // A pass, with a terminal operation that would be allowed to act.
    let pass = graph(&[("$input", "$output"), ("$input", "sink")]);
    let wrapper = graph(&[("$input", "pass"), ("pass", "$output")]);
    for inner in [
        graph(&[
            ("$input", "$output"),
            ("$input", "wrap"),
            ("wrap", "$output"),
        ]),
        graph(&[
            ("$input", "pass1"),
            ("$input", "pass2"),
            ("pass1", "$output"),
            ("pass2", "$output"),
        ]),
    ] {
        let lab = Lab::default()
            .with("pass", pass.clone())
            .with("wrap", wrapper.clone())
            .with("inner", inner);
        let report = look_with_input("main", receiver.clone(), &lab, LIMITS, 1)
            .await
            .unwrap_err();
        assert_eq!(plain(&report), r#"{"cause":"several","node":"gate"}"#);
        assert!(lab.said().is_empty());
    }
}

/// An independent invocation has one input but may produce multiple outputs.
#[tokio::test(start_paused = true)]
async fn a_known_input_counts_per_immediate_producing_invocation() {
    let pass = graph(&[("$input", "$output"), ("$input", "sink")]);
    // One value comes back twice from one call.
    let twice = graph(&[
        ("$input", "$output"),
        ("$input", "pass"),
        ("pass", "$output"),
    ]);
    let edges = [("$input", "twice"), ("twice", "gate"), ("$input", "act")];
    let lab = || {
        Lab::of(&[("act", stream()), ("sink", stream())])
            .with("pass", pass.clone())
            .with("twice", twice.clone())
    };
    let several = r#"{"cause":"several","node":"gate"}"#;
    for order in [graph(&edges), independent(&["twice"], &edges)] {
        for minimum in [1, 2, u8::MAX] {
            let lab = lab();
            let report = look_with_input("main", order.clone(), &lab, LIMITS, minimum)
                .await
                .unwrap_err();
            assert_eq!(plain(&report), several, "{minimum}");
            assert!(lab.said().is_empty());
        }
    }

    // The conflict comes before a context that is missing, which counts without a value.
    let locked = independent(&["twice"], &[&edges[..], &[("$input", "locked")]].concat());
    let known = look_with_input("main", locked.clone(), &lab(), LIMITS, 1).await;
    assert_eq!(plain(&known.unwrap_err()), several);
    let unknown = look_with_input("main", locked, &lab(), LIMITS, 0).await;
    assert!(unknown.unwrap_err().challenge().is_some());

    // A corresponding graph passes both values in one invocation.
    let around = graph(&[("$input", "pass"), ("pass", "gate")]);
    let lab = Lab::of(&[("sink", stream())]).with("pass", pass.clone());
    look_with_input("main", around.clone(), &lab, LIMITS, 1)
        .await
        .unwrap();
    let report = look_with_input("main", around, &lab, LIMITS, 2).await;
    assert_eq!(plain(&report.unwrap_err()), several);

    // Independent graph-backed invocations feed separate corresponding calls.
    let lab = Lab::of(&[("gate", does(&["7"]))]).with("pass", pass);
    let order = independent(
        &["pass"],
        &[("$input", "pass"), ("pass", "gate"), ("gate", "$output")],
    );
    let nest = look_with_input("main", order, &lab, LIMITS, 2)
        .await
        .unwrap();
    let ran = ran_in(&nest, &["1", "2"], &lab, 5).await;
    ran.end.unwrap();
    assert_eq!(ran.out, ["7", "7"]);
}

#[tokio::test(start_paused = true)]
async fn a_failure_or_early_shutdown_cannot_make_a_double_return_fit() {
    let outer = graph(&[("$input", "inner"), ("inner", "gate"), ("gate", "$output")]);
    let inner = graph(&[
        ("$input", "$output"),
        ("$input", "child"),
        ("child", "$output"),
    ]);
    for early in [false, true] {
        let producer = Does {
            takes: Takes::Several,
            closes: early,
            ends: if early { || Ok(()) } else { failed },
            ..does(&[])
        };
        // If the sink fails the run cannot succeed. If it finishes,
        // this graph still owes both returns, whatever the sink did.
        let child = graph(&[("$input", "$output"), ("$input", "sink")]);
        let lab = Lab::of(&[("sink", producer.clone())])
            .with("child", child)
            .with("inner", inner.clone());
        assert_eq!(
            look_with_input("main", outer.clone(), &lab, LIMITS, 1)
                .await
                .unwrap_err()
                .stop
                .cause,
            Cause::Several
        );
        assert!(lab.said().is_empty());

        // Replace the second pass by a real supplier. It might say
        // nothing, finish early, or fail. None implies a second return.
        let lab = Lab::of(&[("child", producer.clone())]).with("inner", inner.clone());
        let nest = look_with_input("main", outer.clone(), &lab, LIMITS, 1)
            .await
            .unwrap();
        let result = ran_in(&nest, &["7"], &lab, 5).await;
        if early {
            result.end.unwrap();
            assert!(lab.said().iter().any(|line| line == "gate gets 7"));
        } else {
            assert!(result.end.is_err());
            assert!(!lab.said().iter().any(|line| line.starts_with("gate ")));
        }
        if early {
            let lab = Lab::of(&[("child", producer)]);
            let simple = graph(&[("$input", "child")]);
            let nest = look_with_input("main", simple, &lab, LIMITS, 1)
                .await
                .unwrap();
            let result = ran_in(&nest, &["7", "8"], &lab, 5).await;
            assert_eq!(result.end.unwrap_err().1.stop.cause, Cause::NotTaken);
        }
    }
}

#[tokio::test]
async fn a_known_double_return_precedes_an_unrelated_context_challenge() {
    let lab = Lab::default()
        .with(
            "inner",
            graph(&[
                ("$input", "$output"),
                ("$input", "child"),
                ("child", "$output"),
            ]),
        )
        .with("child", graph(&[("$input", "$output"), ("$input", "sink")]));
    let order = graph(&[("$input", "inner"), ("inner", "gate"), ("$input", "locked")]);
    let unknown = lab.look(order.clone(), LIMITS).await.unwrap_err();
    assert!(unknown.challenge().is_some());
    let report = look_with_input("main", order.clone(), &lab, LIMITS, 1)
        .await
        .unwrap_err();
    assert_eq!(plain(&report), r#"{"cause":"several","node":"gate"}"#);
    let locked = graph(&[("$input", "locked")]);
    let needs = look_with_input("main", locked, &lab, LIMITS, 1)
        .await
        .unwrap_err();
    assert!(needs.challenge().is_some());
    assert!(lab.said().is_empty());
}

#[tokio::test]
async fn only_a_known_pair_can_rule_out_a_single_input() {
    // Only the receiving gate limits the input in either path.
    let ignore = Does {
        takes: Takes::Nothing,
        ..does(&[])
    };
    let lab = Lab::of(&[("sink", ignore)])
        .with("pass", graph(&[("$input", "$output"), ("$input", "sink")]));
    for order in [
        graph(&[("$input", "gate")]),
        graph(&[("$input", "pass"), ("pass", "gate")]),
    ] {
        for minimum in [0, 1, 2, u8::MAX] {
            let plan = look_with_input("main", order.clone(), &lab, LIMITS, minimum).await;
            if minimum < 2 {
                plan.unwrap();
            } else {
                let report = plan.unwrap_err();
                assert_eq!(report.stop.cause, Cause::Several);
                assert_eq!(plain(&report), r#"{"cause":"several","node":"gate"}"#);
            }
        }
    }
    assert!(lab.said().is_empty());
    for accepts in [
        stream(),
        unsaid(),
        Does {
            takes: Takes::Nothing,
            ..does(&[])
        },
    ] {
        let lab = Lab::of(&[("gate", accepts)]);
        let order = graph(&[("$input", "gate")]);
        look_with_input("main", order, &lab, LIMITS, 2)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_single_input_inside_a_pass_still_reports_its_own_conflict() {
    let pass = graph(&[("$input", "$output"), ("$input", "sink")]);
    let order = graph(&[("$input", "pass"), ("pass", "gate")]);
    // The inner sink alone conflicts. Then both it and the outer
    // gate do. The current walk encounters the inner sink first.
    for lab in [Lab::of(&[("gate", stream())]), Lab::default()] {
        let lab = lab.with("pass", pass.clone());
        for minimum in [0, 1, 2, u8::MAX] {
            let plan = look_with_input("main", order.clone(), &lab, LIMITS, minimum).await;
            if minimum < 2 {
                plan.unwrap();
            } else {
                let report = plan.unwrap_err();
                assert_eq!(
                    plain(&report),
                    r#"{"cause":"call","node":"pass","outcome":"refused","data":{"cause":"several","node":"sink"}}"#
                );
            }
        }
        assert!(lab.said().is_empty());
    }
}

#[tokio::test]
async fn a_join_alone_does_not_prove_two_values_from_one_call() {
    let pass = graph(&[("$input", "$output"), ("$input", "sink")]);
    let lab = Lab::default().with("pass", pass);
    let edges = [
        ("$input", "pass1"),
        ("$input", "pass2"),
        ("pass1", "gate"),
        ("pass2", "gate"),
    ];
    // A value on each of two paths proves nothing about a single
    // producer giving several. This check neither runs nor groups them.
    look_with_input("main", graph(&edges), &lab, LIMITS, 1)
        .await
        .unwrap();
    assert!(lab.said().is_empty());
}

#[tokio::test(start_paused = true)]
async fn guaranteed_direct_and_passed_arrivals_refuse_shared_unary_before_any_call() {
    let pass = graph(&[("$input", "$output"), ("$input", "sink")]);
    let lab = Lab::default().with("pass", pass);
    let edges = [("$input", "pass"), ("$input", "pay"), ("pass", "pay")];
    let shared = sharing(&["pay"], &edges);
    let report = look_with_input("main", shared, &lab, LIMITS, 1)
        .await
        .unwrap_err();
    assert_eq!(plain(&report), r#"{"cause":"several","node":"pay"}"#);
    assert!(lab.said().is_empty());
    let corresponding = look_with_input("main", graph(&edges), &lab, LIMITS, 1)
        .await
        .unwrap();
    let result = ran_in(&corresponding, &["7"], &lab, 5).await;
    result.end.unwrap();
    assert_eq!(
        lab.said()
            .iter()
            .filter(|line| *line == "pay gets 7")
            .count(),
        2
    );
}

#[tokio::test]
async fn an_enclosing_call_must_return_both_guaranteed_paths() {
    // Both paths pass through the same node. No matter how the host
    // schedules those paths, the outer gate still receives values
    // from just one call of inner. No ordinary reply is presumed.
    let pass = graph(&[("$input", "$output"), ("$input", "sink")]);
    let lab = Lab::of(&[("sink", stream())]).with("pass", pass).with(
        "inner",
        graph(&[
            ("$input", "pass1"),
            ("$input", "pass2"),
            ("pass1", "pass3"),
            ("pass2", "pass3"),
            ("pass3", "$output"),
        ]),
    );
    let order = graph(&[("$input", "inner"), ("inner", "gate")]);
    let report = look_with_input("main", order, &lab, LIMITS, 1)
        .await
        .unwrap_err();
    assert_eq!(plain(&report), r#"{"cause":"several","node":"gate"}"#);
    assert!(lab.said().is_empty());
}

/// The caller's first output waits while the second fills the return
/// channel. This must neither hide an unread input nor hold up a valid
/// delivery on the other edge.
#[tokio::test(start_paused = true)]
async fn an_unread_value_stops_the_release_of_a_held_answer() {
    let edges = [
        ("$input", "p"),
        ("$input", "$output"),
        ("p", "$output"),
        ("p", "pay"),
    ];
    for unread in [false, true] {
        let p = Does {
            takes: Takes::Several,
            // A separate input-closed notice would already stop the
            // caller before its third poll. Here the reply is the first
            // evidence of nonacceptance.
            returns_early: unread,
            before: 5,
            ..does(&["7"])
        };
        let lab = Lab::of(&[("p", p), ("pay", stream())]);
        let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
        let large = json(&format!(r#""{}""#, "x".repeat(1 << 20)));
        let mut values = [json("1"), large].into_iter();
        let queued = Cell::new(false);
        let input = async || {
            let next = values.next();
            queued.set(next.is_none());
            Ok(next)
        };
        let mut seen = 0;
        let output = async |value: JsonValue| {
            if seen == 0 {
                assert_eq!(value.text(), "1");
                tokio::time::sleep(Duration::from_millis(25)).await;
                assert!(queued.get());
                assert_eq!(lab.tells.borrow().contains_key("pay"), !unread);
            }
            seen += 1;
            Continue(())
        };
        let ledger = Ledger::default();
        let result = run(&nest, &lab, pace(5), &ledger, input, output).await;
        assert!(seen >= 1);
        if unread {
            let (ending, report) = result.unwrap_err();
            assert_eq!(
                (ending, report.stop.cause),
                (Ending::Failed, Cause::NotTaken)
            );
            assert_eq!(report.node.as_deref(), Some("p"));
            assert_eq!(lab.said(), ["p gets 1"]);
            assert_eq!(report.calls.len(), 1);
            assert_eq!(report.calls[0].1.completed, 1);
        } else {
            result.unwrap();
            assert_eq!(seen, 3);
            assert!(lab.tells.borrow().contains_key("pay"));
        }
    }
}

/// The producer ended with no input waiting. B can finish even while
/// A is blocked. A later input must stop the run without waiting for A.
#[tokio::test(start_paused = true)]
async fn a_late_value_stops_a_blocked_delivery_after_a_receipt() {
    #[derive(Default)]
    struct Host {
        delivered: tokio::sync::Notify,
        release: tokio::sync::Notify,
        receipts: Cell<usize>,
    }
    impl Calls for Host {
        async fn call(
            &self,
            _: &str,
            node: &Node,
            _: &str,
            input: &mut Input,
            mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
        ) -> Result<(), Stop> {
            assert_eq!(input.next().await.unwrap().text(), "1");
            if node.name == "p" {
                let large = json(&format!(r#""{}""#, "x".repeat(1 << 20)));
                for v in [json("1"), large, json("3")] {
                    assert!(give(v).await.is_continue());
                }
                return Ok(());
            }
            if node.name == "a" {
                self.release.notified().await;
            }
            assert!(input.next().await.unwrap().text().len() >= (1 << 20));
            assert_eq!(input.next().await.unwrap().text(), "3");
            assert!(input.next().await.is_none());
            self.receipts.set(self.receipts.get() + 1);
            if node.name == "b" {
                self.delivered.notify_one();
            }
            Ok(())
        }
    }
    let producer = Does {
        takes: Takes::Several,
        gives: Gives::NotSaid,
        ..does(&[])
    };
    let lab = Lab::of(&[("p", producer), ("a", stream()), ("b", stream())]);
    let edges = [("$input", "p"), ("p", "a"), ("p", "b")];
    let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
    for extra in [false, true] {
        let host = Host::default();
        let ledger = Ledger::default();
        let mut sent = 0;
        let input = async || {
            sent += 1;
            match sent {
                1 => Ok(Some(json("1"))),
                2 => {
                    host.delivered.notified().await;
                    if extra {
                        Ok(Some(json("2")))
                    } else {
                        host.release.notify_one();
                        Ok(None)
                    }
                }
                _ => Ok(None),
            }
        };
        let job = run(
            &nest,
            &host,
            pace(5),
            &ledger,
            input,
            async |_| Continue(()),
        );
        let result = tokio::time::timeout(Duration::from_secs(1), job)
            .await
            .expect("the unread value waited for A");
        if extra {
            let (ending, report) = result.unwrap_err();
            assert_eq!(
                (ending, report.stop.cause),
                (Ending::Failed, Cause::NotTaken)
            );
            assert_eq!(report.node.as_deref(), Some("p"));
            assert_eq!(host.receipts.get(), 1);
        } else {
            result.unwrap();
            assert_eq!(host.receipts.get(), 2);
        }
    }
}

/// Closing input is observable before a call's final reply. A second
/// value can already be waiting, or it can arrive after that notice.
/// The stop applies to the other branch too.
#[tokio::test(start_paused = true)]
async fn a_live_call_that_declines_a_value_stops_new_work_on_every_branch() {
    #[derive(Clone, Copy)]
    enum Second {
        None,
        Accepted,
        Buffered,
        Forwarded,
        Before,
        After,
    }
    struct Host {
        second: Second,
        queued: tokio::sync::Notify,
        closed: tokio::sync::Notify,
        started: Cell<usize>,
        finished: Cell<bool>,
    }
    impl Calls for Host {
        async fn call(
            &self,
            _: &str,
            node: &Node,
            _: &str,
            input: &mut Input,
            mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
        ) -> Result<(), Stop> {
            if node.name == "pay" {
                self.started.set(self.started.get() + 1);
                assert_eq!(input.next().await.unwrap().text(), "7");
                assert!(input.next().await.is_none());
                return Ok(());
            }
            assert_eq!(input.next().await.unwrap().text(), "1");
            if node.name == "p" {
                match self.second {
                    Second::Accepted | Second::Buffered | Second::Forwarded => {
                        // The bridge already took this value. The graph
                        // cannot infer what the supplier did with it.
                        assert_eq!(input.next_for_forwarding().await.unwrap().text(), "2");
                    }
                    Second::Before => self.queued.notified().await,
                    _ => {}
                }
                // What reached the host can still be waiting there when
                // the receiver declines the rest of the input.
                let tells = input.tells();
                match self.second {
                    Second::Buffered => {
                        tells.takes_no_more_after(1);
                        assert!(!tells.may_ask_again());
                    }
                    Second::Forwarded => {
                        tells.takes_no_more_after(2);
                        assert!(tells.may_ask_again());
                    }
                    _ => tells.takes_no_more(),
                }
                self.closed.notify_one();
            } else {
                while input.next().await.is_some() {}
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
            let _ = give(json("7")).await;
            tokio::time::sleep(Duration::from_millis(10)).await;
            if node.name == "p" {
                self.finished.set(true);
            }
            Ok(())
        }
    }
    let lab = Lab::of(&[("p", stream()), ("other", stream()), ("pay", stream())]);
    for from in ["p", "other"] {
        let edges = [("$input", "p"), ("$input", "other"), (from, "pay")];
        let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
        for second in [
            Second::None,
            Second::Accepted,
            Second::Buffered,
            Second::Forwarded,
            Second::Before,
            Second::After,
        ] {
            let host = Host {
                second,
                queued: tokio::sync::Notify::new(),
                closed: tokio::sync::Notify::new(),
                started: Cell::default(),
                finished: Cell::default(),
            };
            let mut sent = 0;
            let source = async || {
                sent += 1;
                match sent {
                    1 => Ok(Some(json("1"))),
                    2 => {
                        if matches!(second, Second::None | Second::After) {
                            host.closed.notified().await;
                        }
                        Ok((!matches!(second, Second::None)).then(|| json("2")))
                    }
                    _ => {
                        host.queued.notify_one();
                        Ok(None)
                    }
                }
            };
            let ledger = Ledger::default();
            let job = run(&nest, &host, pace(5), &ledger, source, async |_| {
                Continue(())
            });
            let result = tokio::time::timeout(Duration::from_secs(1), job)
                .await
                .unwrap();
            assert!(host.finished.get());
            match second {
                // When the notice comes first the caller must not be
                // polled again after reaching the closed receiver.
                Second::After | Second::None => assert_eq!(sent, 2),
                Second::Before | Second::Accepted | Second::Buffered | Second::Forwarded => {
                    assert_eq!(sent, 3)
                }
            }
            if matches!(second, Second::Before | Second::After | Second::Buffered) {
                let (ending, report) = result.unwrap_err();
                assert_eq!(
                    (ending, report.stop.cause),
                    (Ending::Failed, Cause::NotTaken)
                );
                assert_eq!(report.node.as_deref(), Some("p"));
                assert!(
                    report
                        .calls
                        .iter()
                        .any(|(name, count)| name == "p" && count.completed == 1)
                );
                assert_eq!(host.started.get(), 0, "a value from {from} started pay");
            } else {
                result.unwrap();
                assert_eq!(host.started.get(), 1);
            }
        }
    }
}

fn times(completed: usize) -> Count {
    Count {
        completed,
        ..Count::default()
    }
}

/// The values of one call belong together, also where those of others come between them
/// along the same edge, and where they are equal.
#[tokio::test(start_paused = true)]
async fn the_values_of_one_call_reach_one_call() {
    #[derive(Default)]
    struct Host {
        got: RefCell<Vec<Vec<String>>>,
    }
    impl Calls for Host {
        async fn call(
            &self,
            _: &str,
            node: &Node,
            _: &str,
            input: &mut Input,
            mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
        ) -> Result<(), Stop> {
            let mut got = Vec::new();
            while let Some(value) = input.next().await {
                got.push(value.text().into_owned());
            }
            let pause = |ms| tokio::time::sleep(Duration::from_millis(ms));
            match (&*node.name, got.first().map(String::as_str)) {
                ("a", _) => _ = give(json("1")).await,
                ("b", _) => _ = give(json("2")).await,
                // The first call gives at 0 and 10 ms, and the second one at 5 and 15.
                ("look", first) => {
                    pause(if first == Some("1") { 0 } else { 5 }).await;
                    for value in ["7", if first == Some("1") { "8" } else { "9" }] {
                        assert!(give(json(value)).await.is_continue());
                        pause(10).await;
                    }
                }
                _ => self.got.borrow_mut().push(got),
            }
            Ok(())
        }
    }
    let look = Does {
        gives: Gives::Several,
        ..does(&[])
    };
    let lab = Lab::of(&[("look", look), ("use", stream())]);
    let edges = [
        ("$input", "a"),
        ("$input", "b"),
        ("a", "look"),
        ("b", "look"),
        ("look", "use"),
    ];
    let all: [(Graph, &[&[&str]]); 3] = [
        (graph(&edges), &[&["7", "8"], &["7", "9"]]),
        (sharing(&["use"], &edges), &[&["7", "7", "8", "9"]]),
        // One call would get both values, and it takes one.
        (sharing(&["look"], &edges), &[]),
    ];
    for (nest, groups) in all {
        let looked = lab.look(nest, LIMITS).await.unwrap();
        let (host, ledger, mut one) = (Host::default(), Ledger::default(), Some(json("0")));
        let input = async || Ok(one.take());
        let ended = run(&looked, &host, pace(9), &ledger, input, async |_| {
            Continue(())
        })
        .await;
        match groups {
            [] => assert_eq!(ended.unwrap_err().1.stop.cause, Cause::Several),
            _ => ended.unwrap(),
        }
        assert_eq!(host.got.into_inner(), groups);
    }
}

/// The input of a call closes with the call that feeds it, whatever else leads to its
/// node. A caller who waits for the receipt can then go on.
#[tokio::test(start_paused = true)]
async fn an_open_branch_does_not_keep_the_input_of_another_call_open() {
    // It answers once its input has closed.
    let receipt = Does {
        takes: Takes::Several,
        ..does(&["\"receipt\""])
    };
    let feed = Does {
        gives: Gives::Several,
        ..does(&["1", "2"])
    };
    // It is over after its first value, but the caller's input is not.
    let short = Does {
        takes: Takes::Several,
        closes: true,
        ..feed.clone()
    };
    let lab = Lab::of(&[
        ("short", short),
        ("live", stream()),
        ("receipt", receipt.clone()),
    ]);
    let edges = [
        ("$input", "short"),
        ("$input", "live"),
        ("short", "receipt"),
        ("live", "receipt"),
        ("receipt", "$output"),
    ];
    // Shared: the only call that can bring it something is over.
    let one = [
        ("$input", "short"),
        ("short", "receipt"),
        ("receipt", "$output"),
    ];
    let inner = [("$input", "part"), ("part", "$output")];
    let lab = lab.with("part", graph(&one));
    for (nest, receipts) in [
        (graph(&edges), 2),
        (sharing(&["receipt"], &one), 1),
        // The same through a graph within, whose own node waits for nothing out here.
        (graph(&inner), 1),
    ] {
        let looked = lab.look(nest, Limits { calls: 9, ..LIMITS }).await.unwrap();
        let (came, ledger, mut reads) = (tokio::sync::Notify::new(), Ledger::default(), 0);
        let mut out = 0;
        let input = async || {
            reads += 1;
            if reads > 1 {
                came.notified().await;
                return Ok(None);
            }
            Ok(Some(json("7")))
        };
        let output = async |_| {
            out += 1;
            came.notify_one();
            Continue(())
        };
        let run = run(&looked, &lab, pace(9), &ledger, input, output);
        let ended = tokio::time::timeout(Duration::from_secs(1), run).await;
        ended.expect("the caller got the receipt").unwrap();
        assert_eq!(out, receipts);
    }

    // One that the caller feeds too gets everything until the caller has closed.
    let edges = [
        ("$input", "live"),
        ("$input", "receipt"),
        ("live", "receipt"),
    ];
    let lab = Lab::of(&[("live", stream()), ("receipt", receipt)]);
    let nest = lab
        .look(sharing(&["receipt"], &edges), LIMITS)
        .await
        .unwrap();
    let ran = ran_in(&nest, &["7", "8"], &lab, 5).await;
    ran.end.unwrap();
    assert_eq!(ran.calls[1], ("receipt".into(), times(1)));
}

/// To be able to begin is something else than to get nothing more: a call that needs
/// all of its input, or of which that is not known, waits for every edge to its node, and
/// so none begins if one of those fails (OG-029).
#[tokio::test(start_paused = true)]
async fn a_call_waits_for_every_edge_to_its_node() {
    let well: fn() -> Result<(), Stop> = || Ok(());
    let slow = |ends| Does {
        before: 50,
        ends,
        ..does(&["2"])
    };
    let edges = [
        ("$input", "check"),
        ("$input", "a"),
        ("a", "act"),
        ("check", "act"),
    ];
    // Here the caller's own value is there at once, and leads to a call of its own.
    let beside = [("$input", "check"), ("check", "act"), ("$input", "act")];
    let nothing = Does {
        takes: Takes::Nothing,
        ..does(&["1"])
    };
    for act in [does(&["1"]), nothing, unsaid()] {
        for edges in [&edges[..], &beside] {
            for (ends, calls) in [(failed as fn() -> Result<(), Stop>, 0), (well, 2)] {
                let lab = Lab::of(&[("check", slow(ends)), ("act", act.clone())]);
                let ran = ran(graph(edges), &["1"], &lab).await;
                assert_eq!(ran.end.is_ok(), calls > 0);
                let begun = ran.calls.iter().find(|(name, _)| name == "act");
                assert_eq!(begun.map_or(0, |(_, count)| count.completed), calls);
            }
        }
    }
}

/// The call limit includes all branches and every independent invocation.
#[tokio::test(start_paused = true)]
async fn a_run_makes_no_more_calls_than_allowed() {
    // 2, 4 and 8 calls, one after another.
    let edges = [
        ("$input", "a1"),
        ("$input", "a2"),
        ("a1", "b1"),
        ("a2", "b1"),
        ("a1", "b2"),
        ("a2", "b2"),
        ("b1", "c1"),
        ("b2", "c1"),
        ("b1", "c2"),
        ("b2", "c2"),
    ];
    let within = [("$input", "part")];
    for (order, most, begun) in [
        (graph(&edges), 14, None),
        // All of the last eight are due when both of the second row are over.
        (graph(&edges), 13, Some(6)),
        // The graph within is a call too.
        (graph(&within), 15, None),
        (graph(&within), 14, Some(6)),
    ] {
        let lab = Lab::default().with("part", graph(&edges));
        let nest = lab.look(order, LIMITS).await.unwrap();
        let limited = Pace {
            calls: (most, "it is too often"),
            ..pace(9)
        };
        let values = &["1"];
        let ran = ran_at(&nest, values, &lab, limited).await;
        let said = lab.said().len();
        match begun {
            None => {
                ran.end.unwrap();
                assert_eq!(said, 14 * values.len());
            }
            Some(begun) => {
                let mut report = ran.end.unwrap_err().1;
                while let Some(inner) = report.stop.report.take() {
                    report = inner;
                }
                assert_eq!(report.stop.cause, Cause::Host);
                assert_eq!(report.stop.message.as_deref(), Some("it is too often"));
                assert!(report.node.is_some_and(|name| name.starts_with('c')));
                assert!(said <= begun, "{said}");
            }
        }
    }
    // A long feed and all independent graph-backed invocations share this budget.
    let feed = Does {
        gives: Gives::Several,
        ..does(&["1"; 50])
    };
    let lab = Lab::of(&[("feed", feed)]).with("part", graph(&edges));
    let nest = lab
        .look(
            independent(&["part"], &[("$input", "feed"), ("feed", "part")]),
            LIMITS,
        )
        .await
        .unwrap();
    let limited = Pace {
        calls: (14, "it is too often"),
        ..pace(9)
    };
    let stop = ran_at(&nest, &["1"], &lab, limited)
        .await
        .end
        .unwrap_err()
        .1;
    let mut at = &stop;
    while let Some(inner) = &at.stop.report {
        at = inner;
    }
    assert_eq!(at.stop.cause, Cause::Host);
    assert!(lab.said().len() <= 14);
}

/// What is told of a node counts all of its calls, and what a graph within said of each.
#[tokio::test(start_paused = true)]
async fn a_report_counts_every_call_of_a_node() {
    let bad = Does {
        before: 10,
        ends: failed,
        ..does(&[])
    };
    let quick = Does {
        before: 5,
        ..does(&["1"])
    };
    let slow = Does {
        before: 200,
        ..does(&[])
    };
    let edges = [
        ("$input", "quick1"),
        ("$input", "quick2"),
        ("quick1", "part"),
        ("quick2", "part"),
        ("$input", "bad"),
    ];
    let lab = Lab::of(&[("quick", quick), ("bad", bad), ("slow", slow)])
        .with("part", graph(&[("$input", "slow")]));
    let (ending, report) = ran(graph(&edges), &["1"], &lab).await.failed();
    assert_eq!(ending, Ending::Failed);
    assert!(
        report.contains(r#""part":{"mayHaveActed":2}"#)
            && report.contains(r#""quick1":{"completed":1}"#),
        "{report}"
    );
    assert_eq!(
        report.matches(r#"{"node":"part","report":"#).count(),
        2,
        "{report}"
    );
}

/// A call that gives a series takes the places of those that have to be open beside it
/// too. If each took only its own, two of them would wait for each other's.
#[tokio::test(start_paused = true)]
async fn calls_that_need_places_beside_them_do_not_wait_for_each_other() {
    let feed = Does {
        gives: Gives::Several,
        before: 5,
        between: 5,
        ..does(&["1", "2"])
    };
    let one = [
        ("$input", "a1"),
        ("$input", "a2"),
        ("a1", "feed"),
        ("a2", "feed"),
        ("feed", "s"),
        ("s", "$output"),
    ];
    let around = [
        ("$input", "a1"),
        ("$input", "a2"),
        ("a1", "part"),
        ("a2", "part"),
        ("part", "s"),
        ("s", "$output"),
    ];
    let lab = Lab::of(&[("feed", feed), ("s", stream())]).with(
        "part",
        graph(&[("$input", "feed"), ("feed", "s"), ("s", "$output")]),
    );
    for (edges, least) in [(one, 2), (around, 3)] {
        for calls in [least - 1, least, least + 1, 9] {
            let limits = Limits { calls, ..LIMITS };
            let looked = lab.look(graph(&edges), limits).await;
            if calls < least {
                assert_eq!(looked.unwrap_err().stop.cause, Cause::Host);
                continue;
            }
            lab.most.set(0);
            let nest = looked.unwrap();
            let ran = ran_in(&nest, &["1"], &lab, calls);
            let ran = tokio::time::timeout(Duration::from_secs(5), ran).await;
            let ran = ran.expect("no call waits for one that waits for it");
            ran.end.unwrap();
            assert_eq!(ran.out.len(), 4);
            assert!(lab.most.get() <= calls, "{} of {calls}", lab.most.get());
        }
    }
}

/// How often a step can run is known from the edges, and else from nobody but the values.
#[tokio::test]
async fn it_is_told_how_often_a_step_can_run() {
    let lab = Lab::of(&[("feed", stream())])
        .with("part", graph(&[("$input", "x"), ("x", "y")]))
        .with("settle", graph(&[("$input", "pay")]));
    let looked = async |graph| lab.look(graph, LIMITS).await.unwrap().often();
    let often = |nodes: &[&str], most| Often {
        nodes: nodes.iter().map(|&name| name.to_owned()).collect(),
        most,
    };
    assert_eq!(looked(graph(PIPE)).await, []);
    let join = [
        ("$input", "a"),
        ("$input", "b"),
        ("a", "part"),
        ("b", "part"),
        ("part", "c"),
        ("a", "c"),
    ];
    let [x, y] = [["part", "x"], ["part", "y"]].map(|way| often(&way, Some(2)));
    let c = |most| often(&["c"], Some(most));
    assert_eq!(looked(graph(&join)).await, [x, y, c(3)]);
    assert_eq!(looked(sharing(&["part"], &join)).await, [c(2)]);
    assert_eq!(looked(sharing(&["part", "c"], &join)).await, []);
    let feeds = [("$input", "feed"), ("feed", "settle")];
    assert_eq!(
        looked(independent(&["settle"], &feeds)).await,
        [often(&["settle", "pay"], None)]
    );
    let one = [("$input", "a"), ("a", "settle")];
    assert_eq!(looked(independent(&["settle"], &one)).await, []);
    let all = looked(independent(&["a"], PIPE)).await;
    assert_eq!(all, [often(&["a"], None), often(&["b"], None)]);
}

/// The input of a graph within can close long before the other edges to its node have
/// ended. A call in it that waits for every edge waits for those too, at every level
/// (OG-029). An independent invocation has complete input on arrival.
#[tokio::test(start_paused = true)]
async fn a_payment_within_waits_for_the_edges_around_it() {
    let audit = |ends| Does {
        before: 50,
        ends,
        ..does(&["2"])
    };
    let well: fn() -> Result<(), Stop> = || Ok(());
    let nothing = Does {
        takes: Takes::Nothing,
        ..does(&["1"])
    };
    let one = [("$input", "pay"), ("pay", "$output")];
    let two = [("$input", "settle"), ("settle", "$output")];
    let checks = |to| {
        graph(&[
            ("$input", "check"),
            ("$input", "audit"),
            ("check", to),
            ("audit", to),
        ])
    };
    for pay in [does(&["1"]), nothing, unsaid()] {
        for (ends, paid) in [(failed as fn() -> Result<(), Stop>, 0), (well, 2)] {
            let lab = Lab::of(&[("audit", audit(ends)), ("pay", pay.clone())])
                .with("settle", graph(&one))
                .with("outer", graph(&two));
            for (settle, separate) in [
                ("settle", false),
                ("outer", false),
                ("settle", true),
                ("outer", true),
            ] {
                let mut order = checks(settle);
                if separate {
                    order
                        .nodes
                        .iter_mut()
                        .find(|n| n.name == settle)
                        .unwrap()
                        .distribution = Distribution::Independent;
                }
                let paid = if separate { paid.max(1) } else { paid };
                let ran = ran(order, &["1"], &lab).await;
                assert_eq!(ran.end.is_ok(), paid == 2, "{settle}");
                let said = lab.said();
                let begins = match pay.echoes {
                    true => "pay begins",
                    false => "pay gets",
                };
                let begun = said.iter().filter(|it| it.starts_with(begins));
                assert_eq!(begun.count(), paid, "{settle}: {said:?}");
            }
        }
    }
}

/// What takes several values within still gets them as they come, whoever is at work
/// outside.
#[tokio::test(start_paused = true)]
async fn a_live_feed_within_does_not_wait_for_the_edges_around_it() {
    let feed = Does {
        gives: Gives::Several,
        between: 5,
        ..does(&["1", "2"])
    };
    let slow = Does {
        before: 500,
        ..does(&["3"])
    };
    let lab = Lab::of(&[("feed", feed), ("slow", slow), ("s", stream())])
        .with("show", graph(&[("$input", "s"), ("s", "$output")]));
    let edges = [
        ("$input", "feed"),
        ("$input", "slow"),
        ("feed", "show"),
        ("slow", "show"),
        ("show", "$output"),
    ];
    let nest = lab.look(graph(&edges), LIMITS).await.unwrap();
    let (ledger, mut first) = (Ledger::default(), Some(json("0")));
    let (began, mut came) = (tokio::time::Instant::now(), Vec::new());
    let out = async |_| {
        came.push(began.elapsed().as_millis());
        Continue(())
    };
    let input = async || Ok(first.take());
    let ended = run(&nest, &lab, pace(5), &ledger, input, out).await;
    ended.unwrap();
    assert_eq!(came.len(), 3);
    assert!(came[1] < 50 && came[2] >= 500, "{came:?}");
}

/// The next node begins only once all calls of one have ended well, also those that wait
/// for a place. And a call that gets no value can still give one.
#[tokio::test(start_paused = true)]
async fn a_call_that_is_due_counts_like_one_that_has_begun() {
    /// How many payments and notes there were. The second payment fails. `hold` is at
    /// work until shortly after the first.
    struct Host(Cell<usize>, Cell<usize>);
    impl Calls for Host {
        async fn call(
            &self,
            _: &str,
            node: &Node,
            _: &str,
            input: &mut Input,
            mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
        ) -> Result<(), Stop> {
            while input.next().await.is_some() {}
            while node.name == "hold" && self.0.get() == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let time = if node.name == "hold" { 2 } else { 5 };
            tokio::time::sleep(Duration::from_millis(time)).await;
            match &*node.name {
                "pay" => {
                    self.0.set(self.0.get() + 1);
                    if self.0.get() == 2 {
                        return failed();
                    }
                }
                "note" => self.1.set(self.1.get() + 1),
                _ => {}
            }
            let _ = give(json("1")).await;
            Ok(())
        }
    }
    let edges = [
        ("$input", "hold"),
        ("$input", "a"),
        ("$input", "b"),
        ("a", "pay"),
        ("b", "pay"),
        ("pay", "note"),
    ];
    let nest = Lab::default().look(graph(&edges), LIMITS).await.unwrap();
    // With two places, the payments go one after the other, and there is a place while
    // the second one is at work.
    for places in [2, 5] {
        let host = Host(Cell::new(0), Cell::new(0));
        let (ledger, mut first) = (Ledger::default(), Some(json("0")));
        let input = async || Ok(first.take());
        let out = async |_| Continue(());
        let ended = run(&nest, &host, pace(places), &ledger, input, out).await;
        assert_eq!(ended.unwrap_err().1.node.as_deref(), Some("pay"));
        assert_eq!((host.0.get(), host.1.get()), (2, 0));
    }

    // The caller gives nothing, so both are called without a value.
    let several = Does {
        takes: Takes::Several,
        ..does(&["1"])
    };
    let lab = Lab::of(&[("a", several), ("s", stream())]);
    let edges = [
        ("$input", "a"),
        ("$input", "b"),
        ("a", "s"),
        ("b", "s"),
        ("s", "$output"),
    ];
    let nest = lab.look(sharing(&["s"], &edges), LIMITS).await.unwrap();
    for places in [1, 5] {
        let ran = ran_in(&nest, &[], &lab, places).await;
        ran.end.unwrap();
        assert_eq!(ran.out, ["1", "1"]);
        assert_eq!(ran.calls[2], ("s".into(), times(1)));
    }
}

/// The fewest places with which a look lets this graph through, if any do.
async fn least(lab: &Lab, graph: &Graph) -> Option<(usize, Nest)> {
    let looked = async |calls| {
        let limits = Limits {
            nodes: 1000,
            calls,
            ..LIMITS
        };
        lab.look(graph.clone(), limits).await
    };
    let least = match looked(1).await {
        Ok(nest) => return Some((1, nest)),
        // Several values for one that takes one.
        Err(why) if why.stop.cause != Cause::Host => return None,
        Err(why) => {
            let why = why.stop.message.unwrap();
            let mut numbers = why.split(' ').filter_map(|word| word.parse().ok());
            numbers.next().unwrap()
        }
    };
    assert!(looked(least - 1).await.is_err());
    Some((least, looked(least).await.unwrap()))
}

/// A graph holds its places until its last value is taken. So whoever reads its values has
/// a place beside it, and does not wait for one that it holds (OG-032).
#[tokio::test(start_paused = true)]
async fn a_graph_that_holds_places_does_not_wait_for_whoever_reads_from_it() {
    let feed = Does {
        gives: Gives::Several,
        ..does(&["1", "2"])
    };
    let join = Does {
        takes: Takes::Several,
        ..does(&["1"])
    };
    let nothing = Does {
        takes: Takes::Nothing,
        ..does(&["1"])
    };
    // More than there is room for on the whole way.
    let many = Does {
        gives: Gives::NotSaid,
        ..does(&["1"; 20])
    };
    let names: Vec<_> = (1..=20).map(|at| format!("row{at}")).collect();
    let rows = names
        .iter()
        .flat_map(|name| [("$input", &**name), (name, "$output")]);
    let rows: Vec<_> = rows.collect();
    let mut runs = rows.clone();
    runs.extend([("$input", "feed"), ("feed", "join")]);
    let runs = sharing(&["join"], &runs);
    let rest = [("c", "$output"), ("c", "n")];
    for sides in [1, 16] {
        let names: Vec<_> = (1..=sides).map(|at| format!("side{at}")).collect();
        let sides: Vec<_> = names.iter().map(|name| ("$input", &**name)).collect();
        let with = |edges: &[(&str, &str)]| graph(&[&sides[..], edges].concat());
        let unsaid = [("$input", "many"), ("many", "$output"), ("many", "n")];
        let lab = Lab::of(&[
            ("feed", feed.clone()),
            ("join", join.clone()),
            ("n", nothing.clone()),
            ("many", many.clone()),
        ])
        .with("side", independent(&["p"], &[("$input", "p")]))
        .with("c", graph(&rows))
        .with("rows", with(&rows))
        .with("around", graph(&[("$input", "rows"), ("rows", "$output")]))
        .with("late", with(&[&[("$input", "c")][..], &rest].concat()))
        .with("unsaid", with(&unsaid))
        .with("runs", runs.clone())
        .with(
            "save",
            independent(&["s"], &[("$input", "s"), ("s", "$output")]),
        );
        for (first, places) in [
            ("rows", names.len() + 1),
            ("around", names.len() + 1),
            ("late", names.len() + 1),
            ("unsaid", names.len() + 1),
            // A second live branch uses another place.
            ("runs", 3),
        ] {
            let mut edges = vec![(first, "save"), ("save", "$output")];
            match first {
                "runs" => edges.extend([("$input", "one"), ("one", first)]),
                _ => edges.push(("$input", first)),
            }
            let (least, nest) = least(&lab, &graph(&edges)).await.unwrap();
            assert_eq!(least, places, "{first}");
            for at_once in [least, least + 1] {
                lab.most.set(0);
                let narrow = Pace {
                    ahead: 1,
                    ..pace(at_once)
                };
                let ran = ran_at(&nest, &["1"], &lab, narrow);
                let ran = tokio::time::timeout(Duration::from_secs(5), ran).await;
                let ran = ran.unwrap_or_else(|_| panic!("{first} stands still"));
                ran.end.unwrap();
                assert_eq!(ran.out, ["1"; 20], "{first}");
                assert!(lab.most.get() <= at_once, "{first}");
            }
        }
    }
}

/// What the host of the next tests does with a call. `pay` counts.
struct Works {
    pays: Cell<usize>,
    began: tokio::time::Instant,
    /// When it is known that the input has broken off.
    breaks: Option<Duration>,
}
impl Works {
    fn new(breaks: Option<u64>) -> Self {
        Self {
            pays: Cell::new(0),
            began: tokio::time::Instant::now(),
            breaks: breaks.map(Duration::from_millis),
        }
    }
}
impl Calls for Works {
    async fn call(
        &self,
        _: &str,
        node: &Node,
        _: &str,
        input: &mut Input,
        mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        while input.next().await.is_some() {}
        let rest = async |time| tokio::time::sleep(Duration::from_millis(time)).await;
        match &*node.name {
            // It fails while its values still wait for room.
            "feed" => {
                let tells = input.tells();
                let gives = async {
                    for _ in 0..500 {
                        let _ = give(json("1")).await;
                    }
                };
                let fails = async {
                    rest(10).await;
                    tells.failed();
                };
                tokio::join!(gives, fails);
                return failed();
            }
            // It says that it failed, and never returns.
            "stuck" => {
                input.tells().failed();
                return std::future::pending().await;
            }
            "hang" => rest(1000).await,
            "check" => rest(5).await,
            "late" => rest(20).await,
            "pay" => {
                self.pays.set(self.pays.get() + 1);
                rest(5).await;
            }
            name => unreachable!("{name}"),
        }
        let _ = give(json("1")).await;
        Ok(())
    }
    async fn input_breaks_off(&self) -> Stop {
        match self.breaks {
            Some(at) => tokio::time::sleep_until(self.began + at).await,
            None => std::future::pending().await,
        }
        Stop::of(Cause::Input)
    }
}
/// The graphs that they call.
fn works() -> Lab {
    let feed = Does {
        gives: Gives::Several,
        ..does(&[])
    };
    let slow = [("$input", "feed"), ("feed", "slow")];
    let pays = [("$input", "late"), ("late", "pay")];
    Lab::of(&[("feed", feed.clone()), ("stuck", feed)])
        .with("slow", independent(&["hang"], &[("$input", "hang")]))
        .with(
            "flow",
            independent(&["check"], &[("$input", "check"), ("check", "pay")]),
        )
        .with("feeds", graph(&slow))
        .with("pays", graph(&pays))
}

/// The host can know that a call has failed while the last values of it still wait for
/// room. Nothing begins from then on, at whichever level (OG-033), and the report is
/// that of the call.
#[tokio::test(start_paused = true)]
async fn nothing_begins_once_it_is_known_that_a_call_has_failed() {
    let slow = [("$input", "feed"), ("feed", "slow")];
    let pays = [("$input", "late"), ("late", "pay")];
    for (edges, node) in [
        ([&slow[..], &pays].concat(), "feed"),
        ([&slow[..], &[("$input", "pays")]].concat(), "feed"),
        ([&[("$input", "feeds")][..], &pays].concat(), "feeds"),
        (vec![("$input", "feeds"), ("$input", "pays")], "feeds"),
    ] {
        let nest = works().look(graph(&edges), LIMITS).await.unwrap();
        let (host, ledger) = (Works::new(None), Ledger::default());
        let mut one = Some(json("1"));
        let input = async || Ok(one.take());
        let out = async |_| Continue(());
        let ended = run(&nest, &host, pace(9), &ledger, input, out).await;
        let (ending, report) = ended.unwrap_err();
        assert_eq!((ending, host.pays.get()), (Ending::Failed, 0), "{edges:?}");
        // What hangs gets the patience of the host, counted once.
        assert_eq!(host.began.elapsed(), Duration::from_millis(110));
        assert_eq!(report.node.as_deref(), Some(node), "{edges:?}");
        let mut at = &report;
        while let Some(within) = &at.stop.report {
            at = within;
        }
        assert_eq!(at.node.as_deref(), Some("feed"));
        assert_eq!(at.stop.cause, Cause::Call);
        assert_eq!(
            at.stop.identifier.as_deref(),
            Some("lab.broken"),
            "{edges:?}: {report:?}"
        );
        assert_eq!(at.stop.data.as_ref().unwrap().text(), "1.50");
        let feed = at.calls.iter().find(|(name, _)| name == "feed");
        assert_eq!(feed.unwrap().1.may_have_acted, 1);
    }
}

/// A caller who reads gets all that a call gave before it failed. For one who does not,
/// the run waits as long as for any other call, and still says why it failed.
#[tokio::test(start_paused = true)]
async fn a_caller_still_gets_what_a_failed_call_gave() {
    let patient = Pace {
        patience: Duration::from_secs(10),
        ..pace(9)
    };
    let ends = [
        ("feed", true, 500, 510),
        ("feed", false, 1, 10_010),
        ("stuck", true, 0, 10_000),
    ];
    // All levels have one time to end, and not one after the other.
    let ends = ends.iter().flat_map(|end| [(end, false), (end, true)]);
    for (&(step, reads, values, took), within) in ends {
        let around = |step| graph(&[("$input", step), (step, "$output")]);
        let lab = works().with("inner", around(step));
        let top = if within { "inner" } else { step };
        let nest = lab.look(around(top), LIMITS).await.unwrap();
        let (host, ledger) = (Works::new(None), Ledger::default());
        let (mut one, mut got) = (Some(json("1")), 0);
        let input = async || Ok(one.take());
        let out = async |_| {
            got += 1;
            match reads {
                true => tokio::time::sleep(Duration::from_millis(1)).await,
                false => std::future::pending().await,
            }
            Continue(())
        };
        let ended = run(&nest, &host, patient, &ledger, input, out).await;
        let (ending, report) = ended.unwrap_err();
        assert_eq!(ending, Ending::Failed);
        let once = Count {
            may_have_acted: 1,
            ..Count::default()
        };
        assert_eq!(report.calls, [(top.to_owned(), once)]);
        let report = match within {
            true => report
                .stop
                .report
                .as_ref()
                .expect("that of the graph within"),
            false => &report,
        };
        assert_eq!(report.stop.cause, Cause::Call);
        assert_eq!(report.node.as_deref(), Some(step));
        let why = (step == "feed").then_some("lab.broken");
        assert_eq!(report.stop.identifier.as_deref(), why);
        assert_eq!(report.calls, [(step.to_owned(), once)]);
        assert_eq!(got, values, "{step}");
        let took = Duration::from_millis(took);
        assert!(host.began.elapsed().abs_diff(took) < Duration::from_millis(12));
    }
}

/// The input can break off behind a value that waits for a slow step. Nothing begins
/// after that (OG-038), including calls within independent graph suppliers.
#[tokio::test(start_paused = true)]
async fn nothing_begins_once_it_is_known_that_the_input_broke_off() {
    let both = graph(&[("$input", "slow"), ("$input", "flow")]);
    let alone = independent(&["check"], &[("$input", "check"), ("check", "pay")]);
    for (called, breaks, took) in [(both, 2, 102), (alone, 2, 5)] {
        let nest = works().look(called, LIMITS).await.unwrap();
        let (host, ledger) = (Works::new(Some(breaks)), Ledger::default());
        let mut first = Some(json("1"));
        let input = async || {
            if let Some(value) = first.take() {
                Ok(Some(value))
            } else {
                Err(host.input_breaks_off().await)
            }
        };
        let out = async |_| Continue(());
        let ended = run(&nest, &host, pace(9), &ledger, input, out).await;
        let (ending, report) = ended.unwrap_err();
        assert_eq!((ending, report.stop.cause), (Ending::Failed, Cause::Input));
        assert_eq!(host.pays.get(), 0);
        assert_eq!(host.began.elapsed(), Duration::from_millis(took));
    }
}

/// The host knows at 2ms, although the next read cannot report it until
/// 20ms. A closed call finishes at 5ms and must never trigger payment.
#[tokio::test(start_paused = true)]
async fn break_during_a_pending_read_stops_direct_and_nested_independent_work() {
    let path = [("$input", "check"), ("check", "pay")];
    let lab = works().with("inside", graph(&path));
    for g in [
        independent(&["check", "pay"], &path),
        independent(&["inside"], &[("$input", "inside")]),
    ] {
        let nest = lab.look(g, LIMITS).await.unwrap();
        let (host, ledger) = (Works::new(Some(2)), Ledger::default());
        let mut first = Some(json("1"));
        let input = async || {
            if let Some(value) = first.take() {
                return Ok(Some(value));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            Err(Stop::of(Cause::Input))
        };
        let result = run(
            &nest,
            &host,
            pace(9),
            &ledger,
            input,
            async |_| Continue(()),
        )
        .await;
        let (ending, report) = result.unwrap_err();
        assert_eq!((ending, report.stop.cause), (Ending::Failed, Cause::Input));
        assert_eq!(host.pays.get(), 0);
        assert_eq!(host.began.elapsed(), Duration::from_millis(5));
    }
}

/// A graph of so many nodes, each of one of these operations.
fn any(roll: &mut impl FnMut(usize) -> usize, of: &[&str], nodes: usize) -> Graph {
    let mut names = Vec::new();
    for at in 0..nodes {
        names.push(format!("{}{at}", of[roll(of.len())]));
    }
    let (mut edges, mut shared) = (Vec::new(), Vec::new());
    for (to, name) in names.iter().enumerate() {
        let (name, before) = (name.as_str(), edges.len());
        for from in &names[..to] {
            if roll(3) == 0 {
                edges.push((from.as_str(), name));
            }
        }
        if edges.len() == before || roll(4) == 0 {
            edges.push(("$input", name));
        }
        if roll(2) == 0 {
            edges.push((name, "$output"));
        }
        if roll(5) == 0 {
            shared.push(name);
        }
    }
    sharing(&shared, &edges)
}
/// Many small graphs, some within others, each with the fewest places that a look lets
/// through, and with more. None of them stands still, and none takes more places.
#[tokio::test(start_paused = true)]
async fn no_graph_stands_still() {
    let mut seed = 29_u64;
    let mut roll = |of: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(seed >> 33).unwrap() % of
    };
    let slow = |values, before, between| Does {
        before,
        between,
        ..does(values)
    };
    let feed = Does {
        gives: Gives::Several,
        ..slow(&["1", "2"], 0, 4)
    };
    let join = Does {
        takes: Takes::Several,
        ..slow(&["1"], 2, 0)
    };
    let kinds = [
        ("one", slow(&["1"], 3, 0)),
        ("feed", feed),
        ("join", join),
        ("echo", stream()),
        ("unsaid", unsaid()),
        ("quiet", does(&[])),
    ];
    // For a graph that holds places, and gives more than there is room for.
    let many = Does {
        gives: Gives::NotSaid,
        ..slow(&["1"; 20], 0, 0)
    };
    let nothing = Does {
        takes: Takes::Nothing,
        ..slow(&["1"], 1, 0)
    };
    let plain: Vec<_> = kinds.iter().map(|(name, _)| *name).collect();
    let mut ended_well = 0;
    for round in 0..2000 {
        let runs = any(&mut roll, &plain, 2);
        let inner = any(&mut roll, &plain, 3);
        let mut of = [&plain[..], &["inner", "runs", "inner", "runs"]].concat();
        let outer = any(&mut roll, &of, 3);
        of.extend(["outer", "outer"]);
        let mut main = any(&mut roll, &of, 4);
        // Such a graph, which gives to a step of its own too, and behind it one that
        // needs a place for each value.
        let shaped = round >= 1500;
        let gives = ["outer", "outer", "many"][roll(3)];
        let after = ["nothing", "unsaid", "join", "runs"][roll(4)];
        let sides = &["side1", "side2", "side3"][..=roll(3)];
        let mut holds: Vec<_> = sides.iter().map(|side| ("$input", *side)).collect();
        holds.extend([("$input", gives), (gives, "$output"), (gives, after)]);
        let holds = graph(&holds);
        if shaped {
            main = graph(&[("$input", "holds"), ("holds", "save"), ("save", "$output")]);
        }
        let said = format!(
            "{round}: {main:?} holds {holds:?} outer {outer:?} inner {inner:?} runs {runs:?}"
        );
        let mut lab = Lab::of(&kinds);
        lab.suppliers.insert("many", many.clone());
        lab.suppliers.insert("nothing", nothing.clone());
        let lab = lab
            .with("side", independent(&["one"], &[("$input", "one")]))
            .with("holds", holds)
            .with(
                "save",
                independent(&["one"], &[("$input", "one"), ("one", "$output")]),
            )
            .with("runs", runs)
            .with("inner", inner)
            .with("outer", outer);
        let Some((least, nest)) = least(&lab, &main).await else {
            continue;
        };
        for at_once in [least, least + 1, least + 9] {
            lab.most.set(0);
            let (mut given, ledger) = (false, Ledger::default());
            // The caller closes at once or later.
            let input = async || {
                if !std::mem::replace(&mut given, true) {
                    return Ok(Some(json("0")));
                }
                tokio::time::sleep(Duration::from_millis(40 * (round % 2))).await;
                Ok(None)
            };
            let limited = Pace {
                // With room for one value, the ways are often full.
                ahead: if shaped || round / 2 % 2 == 0 { 1 } else { 64 },
                calls: (2000, "it is too often"),
                ..pace(at_once)
            };
            let out = async |_| Continue(());
            let run = run(&nest, &lab, limited, &ledger, input, out);
            let ended = tokio::time::timeout(Duration::from_secs(100_000), run).await;
            let ended = ended.unwrap_or_else(|_| panic!("{at_once} places, {said}"));
            ended_well += usize::from(ended.is_ok());
            let most = lab.most.get();
            assert!(most <= at_once, "{most} of {at_once}, {said}");
        }
    }
    assert!(ended_well > 1000, "{ended_well}");
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum FeedEnd {
    #[default]
    Success,
    Failure,
    Timeout,
    Cancel,
}
/// The next reading waits for both a notification effect and a rolling
/// output at the caller, without prescribing which happens first.
#[derive(Default)]
struct Heartbeats {
    readings: RefCell<Vec<u32>>,
    notifications: RefCell<Vec<u32>>,
    delivered: tokio::sync::Notify,
    observed: tokio::sync::Notify,
    cancel: tokio::sync::Notify,
    subscriptions: Cell<usize>,
    averages: Cell<usize>,
    end: FeedEnd,
}

impl Calls for Heartbeats {
    async fn call(
        &self,
        _: &str,
        node: &Node,
        _: &str,
        input: &mut Input,
        mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        match node.operation.as_str() {
            "subscribeToHeartbeat" => {
                self.subscriptions.update(|n| n + 1);
                assert!(input.next().await.is_some());
                for reading in ["40", "40", "70"] {
                    assert!(give(json(reading)).await.is_continue());
                    self.delivered.notified().await;
                    self.observed.notified().await;
                    match self.end {
                        FeedEnd::Success => {}
                        FeedEnd::Failure => return failed(),
                        FeedEnd::Timeout => return std::future::pending().await,
                        FeedEnd::Cancel => {
                            self.cancel.notify_one();
                            return std::future::pending().await;
                        }
                    }
                }
            }
            "calculateRollingAverage" => {
                self.averages.update(|n| n + 1);
                let (mut total, mut count) = (0u32, 0u32);
                while let Some(value) = input.next().await {
                    let reading = value.text().parse::<u32>().unwrap();
                    self.readings.borrow_mut().push(reading);
                    total += reading;
                    count += 1;
                    assert!(give(json(&(total / count).to_string())).await.is_continue());
                }
            }
            "format" => {
                let value = input.next().await.unwrap();
                assert!(input.next().await.is_none());
                assert!(give(value).await.is_continue());
            }
            "sendNotification" | "deliver" => {
                let reading = input.next().await.unwrap().text().parse::<u32>().unwrap();
                assert!(input.next().await.is_none());
                self.notifications.borrow_mut().push(reading);
                self.delivered.notify_one();
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn heartbeat_effects_while_open_survive_later_failure_or_stop() {
    let order=read(r#"{
        "nodes": {
            "heartbeat":{"operation":"subscribeToHeartbeat"},
            "average":{"operation":"calculateRollingAverage","inputValueDistribution":"corresponding"},
            "notify":{"operation":"sendNotification","inputValueDistribution":"independent"}
        },
        "edges":[["$input","heartbeat"],["heartbeat","average"],["heartbeat","notify"],["average","$output"]]
    }"#).unwrap();
    for nested in [false, true] {
        let source = Does {
            gives: Gives::Several,
            ..does(&[])
        };
        let mut choices = Lab::of(&[
            ("subscribeToHeartbeat", source),
            ("calculateRollingAverage", stream()),
        ]);
        if nested {
            choices = choices.with(
                "sendNotification",
                graph(&[("$input", "format"), ("format", "deliver")]),
            );
        }
        let nest = choices.look(order.clone(), LIMITS).await.unwrap();
        for end in [
            FeedEnd::Success,
            FeedEnd::Failure,
            FeedEnd::Timeout,
            FeedEnd::Cancel,
        ] {
            let host = Heartbeats {
                end,
                ..Heartbeats::default()
            };
            let ledger = Ledger::default();
            let mut start = Some(json("1"));
            let mut output = Vec::new();
            let out = async |value: JsonValue| {
                output.push(value.text().into_owned());
                host.observed.notify_one();
                Continue(())
            };
            let mut limits = pace(5);
            if end == FeedEnd::Timeout {
                limits.time = Some((Duration::from_secs(1), "the caller's deadline"));
            }
            let result = run(
                &nest,
                &host,
                limits,
                &ledger,
                async || Ok(start.take()),
                out,
            );
            let run_or_cancel = async {
                tokio::select! {
                    ended=result=>ended,
                    ()=host.cancel.notified()=>Err((Ending::Cancelled,ledger.cancelled(&nest))),
                }
            };
            let result = tokio::time::timeout(Duration::from_secs(2), run_or_cancel)
                .await
                .expect("live notification and rolling output");
            assert_eq!(host.subscriptions.get(), 1);
            if end != FeedEnd::Success {
                let (ending, report) = result.unwrap_err();
                let expected = match end {
                    FeedEnd::Failure => (Ending::Failed, Cause::Call),
                    FeedEnd::Timeout => (Ending::Failed, Cause::Host),
                    FeedEnd::Cancel => (Ending::Cancelled, Cause::Cancelled),
                    FeedEnd::Success => unreachable!(),
                };
                assert_eq!((ending, report.stop.cause), expected);
                assert_eq!(*host.notifications.borrow(), [40]);
                assert_eq!(*host.readings.borrow(), [40]);
                assert_eq!(output, ["40"]);
            } else {
                result.unwrap();
                assert_eq!(host.averages.get(), 1);
                assert_eq!(*host.readings.borrow(), [40, 40, 70]);
                assert_eq!(*host.notifications.borrow(), [40, 40, 70]);
                assert_eq!(output, ["40", "40", "50"]);
                let calls = ledger.cancelled(&nest).calls;
                let notify = calls.iter().find(|(node, _)| node == "notify").unwrap();
                assert_eq!(notify.1.completed, 3);
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn independent_occurrences_keep_arrays_whole_and_duplicates_distinct() {
    let lab = Lab::default();
    let order = independent(&["act"], &[("$input", "act")]);
    let nest = look_with_input("main", order, &lab, LIMITS, 2)
        .await
        .unwrap();
    ran_in(&nest, &["[1,2]", "[1,2]"], &lab, 2)
        .await
        .end
        .unwrap();
    assert_eq!(lab.said(), ["act gets [1,2]", "act gets [1,2]"]);
}

#[tokio::test(start_paused = true)]
async fn a_known_total_call_limit_refuses_before_effects_including_nested_calls() {
    let lab = Lab::default().with("wrapper", graph(&[("$input", "audit")]));
    let order = graph(&[("$input", "charge"), ("$input", "wrapper")]);
    // Even with no known values, the current caller-only rule needs
    // charge, wrapper and its audit. No pass-through output is certain.
    let pending = look_with_input("main", order.clone(), &lab, LIMITS, 0)
        .await
        .unwrap();
    assert!(pending.check_calls((2, "two")).is_err());
    assert!(pending.check_calls((3, "three")).is_ok());
    let sparse = graph(&[
        ("$input", "charge"),
        ("charge", "audit"),
        ("$input", "audit"),
    ]);
    let sparse = look_with_input("main", sparse, &lab, LIMITS, 0)
        .await
        .unwrap();
    assert!(sparse.check_calls((1, "one")).is_ok());
    let nest = look_with_input("main", order, &lab, LIMITS, 1)
        .await
        .unwrap();
    let mut limits = pace(5);
    limits.calls = (2, "three calls would exceed the budget");
    let mut started = false;
    let result = run(
        &nest,
        &lab,
        limits,
        &Ledger::default(),
        async || {
            started = true;
            Ok(None)
        },
        async |_| Continue(()),
    )
    .await;
    let (ending, report) = result.unwrap_err();
    assert_eq!((ending, report.stop.cause), (Ending::Refused, Cause::Host));
    assert!(!started && report.calls.is_empty() && lab.said().is_empty());
    limits.calls.0 = 3;
    ran_at(&nest, &["1"], &lab, limits).await.end.unwrap();
    assert_eq!(lab.said().len(), 2);

    // An ordinary operation might be silent. No reply is assumed.
    let lab = Lab::of(&[("check", does(&[]))]);
    let order = graph(&[("$input", "check"), ("check", "charge")]);
    let nest = look_with_input("main", order, &lab, LIMITS, 1)
        .await
        .unwrap();
    limits.calls.0 = 1;
    ran_at(&nest, &["1"], &lab, limits).await.end.unwrap();
    assert_eq!(lab.said(), ["check gets 1"]);
}

#[tokio::test(start_paused = true)]
async fn a_large_known_batch_counts_occurrences_only_at_independent_nodes() {
    let lab = Lab::default();
    let edges = [("$input", "act")];
    let limit = (10_000, "call limit");
    for count in [10_000, 10_001] {
        let known = Known {
            count,
            duplicate_names: false,
        };
        let nest = look_with_input("main", independent(&["act"], &edges), &lab, LIMITS, known)
            .await
            .unwrap();
        assert_eq!(nest.check_calls(limit).is_ok(), count == 10_000);
    }
    assert!(lab.said().is_empty());
}

#[tokio::test(start_paused = true)]
async fn unused_input_is_complete_for_a_direct_receiver_but_a_bridge_must_hand_it_off() {
    struct Receiver {
        forwards: bool,
        commits: bool,
        ready: tokio::sync::Notify,
        finished: Cell<bool>,
    }
    impl Calls for Receiver {
        fn forwards_input(&self) -> bool {
            self.forwards
        }
        async fn call(
            &self,
            _: &str,
            node: &Node,
            _: &str,
            input: &mut Input,
            _: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
        ) -> Result<(), Stop> {
            if node.name == "fail" {
                assert!(input.next().await.is_some());
                self.ready.notified().await;
                return failed();
            }
            // There is no value to read. A direct receiver never polls.
            assert!(input.is_whole());
            if self.forwards {
                let tells = input.tells();
                assert!(tells.may_close_input());
                assert!(tells.begin_handoff());
                if self.commits {
                    assert!(tells.hand_off_end(|| {}));
                }
            }
            self.ready.notify_one();
            tokio::time::sleep(Duration::from_millis(10)).await;
            self.finished.set(true);
            Ok(())
        }
    }
    let lab = Lab::of(&[(
        "restart",
        Does {
            takes: Takes::Nothing,
            ..does(&[])
        },
    )]);
    let edges = [("$input", "restart"), ("$input", "fail")];
    for order in [graph(&edges), independent(&["restart"], &edges)] {
        let nest = lab.look(order, LIMITS).await.unwrap();
        for (forwards, commits) in [(false, false), (true, false), (true, true)] {
            let host = Receiver {
                forwards,
                commits,
                ready: tokio::sync::Notify::new(),
                finished: Cell::default(),
            };
            let mut first = Some(json("1"));
            let result = run(
                &nest,
                &host,
                pace(5),
                &Ledger::default(),
                async || Ok(first.take()),
                async |_| Continue(()),
            )
            .await;
            let (ending, report) = result.unwrap_err();
            assert_eq!((ending, report.stop.cause), (Ending::Failed, Cause::Call));
            assert_eq!(host.finished.get(), !forwards || commits);
        }
    }
}

/// OG-026 counts calls, not values invented on close. A node with no
/// incoming occurrence can cost zero even when its supplier ignores input.
#[tokio::test(start_paused = true)]
async fn clean_empty_entry_counts_at_each_actual_boundary() {
    for takes in [Takes::One, Takes::Nothing] {
        let edges = [("$input", "act")];
        let independent_act = independent(&["act"], &edges);
        let wrapper = [("$input", "inner")];
        let mixed = [("$input", "quiet"), ("$input", "act"), ("quiet", "act")];
        for (order, inside, due, starts) in [
            (independent_act.clone(), graph(&edges), 0, 0),
            (graph(&edges), graph(&edges), 1, 1),
            (sharing(&["act"], &edges), graph(&edges), 1, 1),
            (independent(&["inner"], &wrapper), graph(&edges), 0, 0),
            (graph(&wrapper), independent_act, 1, 0),
            (graph(&wrapper), graph(&edges), 2, 1),
            (graph(&mixed), graph(&edges), 1, 1),
            (sharing(&["act"], &mixed), graph(&edges), 1, 1),
            (independent(&["act"], &mixed), graph(&edges), 1, 1),
        ] {
            let lab = Lab::of(&[("quiet", does(&[])), ("act", Does { takes, ..does(&[]) })])
                .with("inner", inside);
            let plan = ob_graph::Complete::prepare("main", order.clone(), &lab, LIMITS, vec![])
                .await
                .unwrap();
            let mut p = pace(3);
            if due > 0 {
                p.calls.0 = due - 1;
                assert!(plan.nest().check_calls(p.calls).is_err());
                assert!(
                    plan.run(&lab, p, &Ledger::default(), async |_| Continue(()))
                        .await
                        .is_err()
                );
                assert!(lab.said().is_empty());
            }
            p.calls.0 = due;
            plan.nest().check_calls(p.calls).unwrap();
            plan.run(&lab, p, &Ledger::default(), async |_| Continue(()))
                .await
                .unwrap();
            assert_eq!(lab.said().len(), starts);
            let pending = lab.look(order, LIMITS).await.unwrap();
            ran_at(&pending, &[], &lab, p).await.end.unwrap();
            assert_eq!(lab.said().len(), starts);
        }
    }
}

/// A clean caller-only default can spend the last call. If a value is
/// already known, its independent sibling must also fit before either acts.
#[tokio::test(start_paused = true)]
async fn clean_empty_leaves_the_last_call_for_a_sibling() {
    for supplied in [false, true] {
        let order = independent(&["per"], &[("$input", "once"), ("$input", "per")]);
        let lab = Lab::of(&[("once", does(&[])), ("per", does(&[]))]);
        let values = supplied.then(|| json("null")).into_iter().collect();
        let plan = ob_graph::Complete::prepare("main", order, &lab, LIMITS, values)
            .await
            .unwrap();
        let mut p = pace(2);
        p.calls.0 = 1;
        assert_eq!(plan.nest().check_calls(p.calls).is_err(), supplied);
        let outcome = plan
            .run(&lab, p, &Ledger::default(), async |_| Continue(()))
            .await;
        assert_eq!(outcome.is_err(), supplied);
        if supplied {
            assert!(lab.said().is_empty());
        } else {
            assert_eq!(lab.said(), ["once gets nothing"]);
        }
    }
}

#[tokio::test]
async fn a_prediction_is_specific_to_the_path_through_nested_calls() {
    #[derive(Default)]
    struct Predictions(RefCell<Vec<bool>>);
    impl Predictions {
        fn inspect(&self, node: &Node, caller: bool) -> Found {
            match node.operation.as_str() {
                "nest" => Found::Graph("inner".into(), graph(&[("$input", "sink")])),
                name => {
                    if name == "sink" {
                        self.0.borrow_mut().push(caller);
                    }
                    Found::Binding(Takes::One, Gives::One, None)
                }
            }
        }
    }
    impl Suppliers for Predictions {
        fn checks_caller_input(&self) -> bool {
            true
        }

        async fn find(&self, _: &str, node: &Node) -> Result<Found, Stop> {
            Ok(self.inspect(node, false))
        }

        async fn find_for_caller(&self, _: &str, node: &Node) -> Result<Found, Stop> {
            Ok(self.inspect(node, true))
        }
    }
    for (first, second) in [("nest1", "nest2"), ("nest2", "nest1")] {
        let predictions = Predictions::default();
        let edges = [("$input", first), ("$input", "source"), ("source", second)];
        let outer = graph(&edges);
        look_with_input("main", outer, &predictions, LIMITS, 1)
            .await
            .unwrap();
        let mut observed = predictions.0.into_inner();
        observed.sort();
        assert_eq!(observed, [false, true]);
    }
}
