//! The rules of a graph, with suppliers that a table plays. The numbers are
//! those of the candidate text.
use ob_graph::{
    Calls, Cause, Count, Ending, Found, Gives, Graph, Input, Ledger, Limits, Names, Nest, Outcome,
    Report, Stop, Suppliers, Takes, look, run,
};
use openbindings::JsonValue;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ops::ControlFlow::{self, Break, Continue},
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
    read(&data(edges, false)).unwrap()
}
fn each(edges: Edges<'_>) -> Graph {
    read(&data(edges, true)).unwrap()
}
fn data(edges: Edges<'_>, each: bool) -> String {
    let mut names: Vec<_> = (edges.iter().flat_map(|(from, to)| [*from, *to]))
        .filter(|name| !name.starts_with('$'))
        .collect();
    names.sort_unstable();
    names.dedup();
    let calls = |name: &str| name.trim_end_matches(char::is_numeric).to_owned();
    let nodes: Vec<_> = (names
        .iter()
        .map(|name| format!("{name:?}:{:?}", calls(name))))
    .collect();
    let edges: Vec<_> = (edges.iter().map(|(from, to)| format!("[{from:?},{to:?}]"))).collect();
    let (nodes, edges) = (nodes.join(","), edges.join(","));
    format!(r#"{{"nodes":{{{nodes}}},"edges":[{edges}],"each":{each}}}"#)
}

/// What a supplier does with its first value, if it gets one, and with others.
#[derive(Clone)]
struct Does {
    takes: Takes,
    gives: Gives,
    values: Vec<&'static str>,
    before: u64,
    after: u64,
    ends: fn() -> Result<(), Stop>,
    /// It gives back each value that it reads.
    echoes: bool,
}
fn does(values: &[&'static str]) -> Does {
    Does {
        takes: Takes::One,
        gives: Gives::One,
        values: values.to_vec(),
        before: 0,
        after: 0,
        ends: || Ok(()),
        echoes: false,
    }
}
/// It takes and gives any number of values, and its kind does not say so.
fn stream() -> Does {
    Does {
        takes: Takes::NotSaid,
        gives: Gives::NotSaid,
        echoes: true,
        ..does(&[])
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
    Err(Stop::undone(Outcome::Refused, None))
}
fn needs() -> Result<(), Stop> {
    let challenge = r##"{"message":"sign in","schema":{"$ref":"#/$defs/a","$defs":{"a":{}}}}"##;
    Err(Stop::undone(
        Outcome::ContextRequired,
        Some(json(challenge)),
    ))
}

#[derive(Default)]
struct Lab {
    suppliers: HashMap<&'static str, Does>,
    graphs: HashMap<&'static str, Graph>,
    log: RefCell<Vec<String>>,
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
    async fn look(&self, graph: Graph, limits: Limits) -> Result<Nest, Report> {
        look("main", graph, self, limits).await
    }
}
const LIMITS: Limits = Limits {
    nodes: 20,
    levels: 4,
    calls: 5,
};
impl Suppliers for Lab {
    async fn find(&self, names: &Names) -> Result<Found, Stop> {
        let Names::Operation(key) = names else {
            return Err(Stop::of(Cause::Supplier));
        };
        if key == "locked" {
            needs()?;
        }
        if let Some(graph) = self.graphs.get(&**key) {
            return Ok(Found::Graph(key.clone(), graph.clone()));
        }
        let does = self.suppliers.get(&**key).cloned().unwrap_or(does(&["1"]));
        Ok(Found::Binding(does.takes, does.gives))
    }
}
/// The calls of one nest.
struct At<'a>(&'a Lab, &'a Nest);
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
impl Calls for At<'_> {
    async fn call(
        &self,
        node: usize,
        input: &mut Input,
        mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        let (lab, nest) = (self.0, self.1);
        let node = &nest.graph.nodes[node];
        let Names::Operation(key) = &node.names else {
            unreachable!("nobody supplies a dependency here")
        };
        lab.open.set(lab.open.get() + 1);
        lab.most.set(lab.most.get().max(lab.open.get()));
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
        }
        tokio::time::sleep(Duration::from_millis(does.before)).await;
        for value in does.values {
            if give(json(value)).await.is_break() {
                return refused();
            }
        }
        tokio::time::sleep(Duration::from_millis(does.after)).await;
        open.2 = true;
        (does.ends)()
    }
}

struct Ran {
    out: Vec<String>,
    end: Result<(), (Ending, Report)>,
    ledger: Ledger,
}
impl Ran {
    fn failed(&self) -> (Ending, String) {
        let (ending, report) = self.end.as_ref().unwrap_err();
        (*ending, report.json().text().into_owned())
    }
}
async fn ran(graph: Graph, input: &[&str], lab: &Lab) -> Ran {
    let nest = lab.look(graph, LIMITS).await.unwrap();
    ran_in(&nest, input, lab, 9).await
}
async fn ran_in(nest: &Nest, input: &[&str], lab: &Lab, at_once: usize) -> Ran {
    let (mut out, ledger) = (Vec::new(), Ledger::default());
    let mut input = input.iter();
    let calls = At(lab, nest);
    let end = run(
        nest,
        &calls,
        at_once,
        &ledger,
        async || input.next().map(|value| json(value)),
        async |value| {
            out.push(value.text().into_owned());
            Continue(())
        },
    );
    let end = end.await;
    assert_eq!(lab.open.get(), 0, "no call is left open");
    Ran { out, end, ledger }
}
const PIPE: Edges<'_> = &[("$input", "a"), ("a", "b"), ("b", "$output")];

#[test]
fn data_that_is_no_graph_says_why() {
    for (text, why) in [
        (
            "[]",
            "the binding's data is not an object with nodes and edges",
        ),
        (r#"{"nodes":{}}"#, "a graph needs nodes and edges"),
        (
            r#"{"nodes":{"a":"a"},"edges":[["$input","a"]],"x-note":1}"#,
            r#"a graph has nodes, edges and each, and no "x-note""#,
        ),
        (
            r#"{"nodes":{"a":"a"},"edges":[],"each":1}"#,
            "each is not true or false",
        ),
        (r#"{"nodes":[],"edges":[]}"#, "nodes is not an object"),
        (r#"{"nodes":{},"edges":[]}"#, "the graph has no node"),
        (r#"{"nodes":{"a":"a"},"edges":[]}"#, "the graph has no edge"),
        (
            r#"{"nodes":{"$a":"a"},"edges":[]}"#,
            r#""$a" is not a node's name"#,
        ),
        (
            r#"{"nodes":{"":"a"},"edges":[]}"#,
            r#""" is not a node's name"#,
        ),
        (
            r#"{"nodes":{"a":{"operation":"a"}},"edges":[]}"#,
            r#"node "a" is neither an operation's key nor {"dependency": KEY}"#,
        ),
        (
            r#"{"nodes":{"a":{"dependency":"a","x":1}},"edges":[]}"#,
            r#"node "a" is neither an operation's key nor {"dependency": KEY}"#,
        ),
        (r#"{"nodes":{"a":"a"},"edges":{}}"#, "edges is not an array"),
        (
            r#"{"nodes":{"a":"a"},"edges":[["a"]]}"#,
            "an edge is not an array of two names",
        ),
        (
            r#"{"nodes":{"a":"a"},"edges":[["$input","b"]]}"#,
            r#"the edge from "$input" to "b" names no node with "b""#,
        ),
        (
            r#"{"nodes":{"a":"a"},"edges":[["$output","a"]]}"#,
            r#"the edge from "$output" to "a" names no node with "$output""#,
        ),
        (
            r#"{"nodes":{"a":"a"},"edges":[["$input","a"],["$input","a"]]}"#,
            r#"the edge from "$input" to "a" is there twice"#,
        ),
        (
            r#"{"nodes":{"a":"a"},"edges":[["a","$output"]]}"#,
            r#"no edge leads to node "a". An edge from $input lets it start with the graph"#,
        ),
        (
            r#"{"nodes":{"a":"a","b":"b"},"edges":[["$input","a"],["a","b"],["b","a"]]}"#,
            r#"the edges to node "a" go in a circle"#,
        ),
        (
            r#"{"nodes":{"a":"a"},"edges":[["a","a"]]}"#,
            r#"the edges to node "a" go in a circle"#,
        ),
    ] {
        assert_eq!(read(text).unwrap_err(), why, "{text}");
    }
    assert!(Graph::read(None).is_err());
}

/// The report of a graph that is refused before its first call.
async fn unfit(lab: &Lab, graph: Graph) -> String {
    let report = lab.look(graph, LIMITS).await.unwrap_err();
    report.json().text().into_owned()
}

#[tokio::test]
async fn several_values_for_a_binding_that_takes_one_are_found_before_the_first_call() {
    let many = Does {
        gives: Gives::Several,
        ..does(&[])
    };
    let lab = Lab::of(&[("many", many), ("s", stream())])
        .with("inner", graph(&[("$input", "a"), ("a", "$output")]))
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
    assert_eq!(
        unfit(&lab, graph(&through("lets"))).await,
        unfit(&lab, graph(&from("many"))).await
    );
    // Two edges with one value each are no several values yet.
    let both = [("$input", "a"), ("$input", "c"), ("a", "b"), ("c", "b")];
    lab.look(graph(&both), LIMITS).await.unwrap();
}

#[tokio::test]
async fn a_graph_within_itself_or_past_a_limit_is_refused() {
    let lab = Lab::default()
        .with("main", graph(&[("$input", "x")]))
        .with("x", graph(&[("$input", "y")]))
        .with("y", graph(&[("$input", "x")]))
        .with("l3", graph(&[("$input", "a")]))
        .with("l2", graph(&[("$input", "l3")]))
        .with("l1", graph(&[("$input", "l2")]))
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
    // Not trimmed to an operation's name: "l1" is the graph called l.
    let names = r#"{"nodes":{"one":"l1"},"edges":[["$input","one"]]}"#;
    let deep = lab.look(read(names).unwrap(), LIMITS).await.unwrap();
    assert_eq!((deep.levels, deep.nodes), (4, 4));
    let fewer = Limits {
        levels: 3,
        ..LIMITS
    };
    let report = lab.look(read(names).unwrap(), fewer).await.unwrap_err();
    assert_eq!(
        report.json().text(),
        concat!(
            r#"{"cause":"call","node":"one","outcome":"refused","data":"#,
            r#"{"cause":"call","node":"l","outcome":"refused","data":{"cause":"host"}}}"#
        )
        .replace(r#""node":"l""#, r#""node":"l2""#)
    );
    // A graph counts as often as it is used.
    let nodes: Vec<_> = (1..=5).map(|at| format!(r#""w{at}":"wide""#)).collect();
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
    for limits in [
        Limits {
            nodes: 19,
            ..LIMITS
        },
        Limits { calls: 4, ..LIMITS },
    ] {
        let report = lab.look(read(&wide).unwrap(), limits).await.unwrap_err();
        assert_eq!(report.stop.cause, Cause::Host);
    }
}

#[tokio::test]
async fn a_need_that_is_known_before_the_first_call_names_the_node_at_every_level() {
    let lab = Lab::default().with("inner", graph(&[("$input", "a"), ("a", "locked")]));
    let report = lab
        .look(graph(&[("$input", "inner")]), LIMITS)
        .await
        .unwrap_err();
    assert_eq!(
        report.json().text(),
        r#"{"cause":"call","node":"inner","outcome":"contextRequired"}"#
    );
    let challenge = report.challenge().unwrap();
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
    let id = |value: openbindings::JsonRef<'_>| value.get("$id").unwrap().text().into_owned();
    let outer = at[..5].iter().fold(view, |at, name| at.get(name).unwrap());
    assert_ne!(id(own), id(outer));
    let nobody = r#"{"nodes":{"a":{"dependency":"a"}},"edges":[["$input","a"]]}"#;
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

#[tokio::test(start_paused = true)]
async fn two_values_that_meet_at_a_binding_of_one_call_nothing() {
    let edges = [("$input", "a"), ("$input", "b"), ("a", "pay"), ("b", "pay")];
    // One branch is silent: the other's value is paid.
    let lab = Lab::of(&[("a", does(&[]))]);
    ran(graph(&edges), &["1"], &lab).await.end.unwrap();
    assert_eq!(lab.said(), ["a gets 1", "b gets 1", "pay gets 1"]);
    let lab = Lab::default();
    let both = ran(graph(&edges), &["1"], &lab).await;
    let (ending, report) = both.failed();
    assert_eq!(ending, Ending::Failed);
    assert_eq!(
        report,
        r#"{"cause":"several","node":"pay","calls":{"a":{"completed":1},"b":{"completed":1}}}"#
    );
    assert!(!lab.said().iter().any(|said| said.starts_with("pay")));
    // The caller's own two values.
    let twice = ran(graph(PIPE), &["1", "2"], &lab).await;
    assert_eq!(
        twice.failed(),
        (Ending::Refused, r#"{"cause":"several","node":"a"}"#.into())
    );
    assert_eq!(lab.said(), [""; 0]);
}

#[tokio::test(start_paused = true)]
async fn a_binding_that_does_not_say_what_it_takes_gets_each_value_as_it_comes() {
    let edges = [
        ("$input", "s1"),
        ("s1", "s2"),
        ("$input", "s2"),
        ("s2", "$output"),
    ];
    let lab = Lab::of(&[("s", stream())]);
    let ran = ran(graph(&edges), &["1", "2", "3"], &lab).await;
    ran.end.unwrap();
    let mut out = ran.out;
    out.sort_unstable();
    assert_eq!(out, ["1", "1", "2", "2", "3", "3"]);
    let said = lab.said();
    assert_eq!(
        said.iter().filter(|said| said.ends_with("begins")).count(),
        2
    );
    let calls = ran.ledger.calls(&graph(&edges));
    let once = Count {
        completed: 1,
        ..Count::default()
    };
    assert_eq!(calls, [("s1".into(), once), ("s2".into(), once)]);
}

#[tokio::test(start_paused = true)]
async fn a_value_that_a_call_left_unread_is_no_success() {
    let hasty = Does {
        echoes: false,
        ..stream()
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

#[tokio::test]
async fn a_run_for_each_value_is_refused_until_that_is_decided() {
    let pay = each(&[("$input", "pay"), ("pay", "$output")]);
    let lab = Lab::default().with("payEach", pay.clone());
    assert_eq!(unfit(&lab, pay).await, r#"{"cause":"host"}"#);
    assert_eq!(
        unfit(&lab, graph(&[("$input", "payEach")])).await,
        r#"{"cause":"call","node":"payEach","outcome":"refused","data":{"cause":"host"}}"#
    );
}

#[tokio::test(start_paused = true)]
async fn the_first_failure_cancels_the_others_and_nothing_begins_after_it() {
    let lab = Lab::of(&[
        (
            "bad",
            Does {
                before: 5,
                ends: failed,
                ..does(&[])
            },
        ),
        (
            "slow",
            Does {
                before: 50,
                ..does(&["1"])
            },
        ),
        (
            "next",
            Does {
                before: 50,
                ..does(&["1"])
            },
        ),
    ]);
    let edges = [
        ("$input", "bad"),
        ("$input", "slow"),
        ("$input", "quick"),
        ("quick", "next"),
        ("next", "never"),
        ("slow", "never"),
    ];
    let ran = ran(graph(&edges), &["1"], &lab).await;
    let (ending, report) = ran.failed();
    assert_eq!(ending, Ending::Failed);
    assert!(report.ends_with(concat!(
        r#""calls":{"bad":{"mayHaveActed":1},"next":{"mayHaveActed":1},"#,
        r#""quick":{"completed":1},"slow":{"mayHaveActed":1}}}"#
    )));
    let mut said = lab.said();
    said[4..].sort_unstable();
    assert_eq!(
        said[3..],
        ["next gets 1", "next cancelled", "slow cancelled"]
    );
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
    let (ending, report) = end(late(refused), late(refused)).await;
    assert_eq!(ending, Ending::Failed, "b was open and may have acted");
    assert!(report.contains(r#""b":{"mayHaveActed":1}"#));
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
    assert!(!report.contains("sign in"), "{report}");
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
        ends: || Err(Stop::of(Cause::Host)),
        ..does(&[])
    };
    let lab = Lab::of(&[("a", not_begun)]);
    let not_begun = ran(graph(PIPE), &[], &lab).await;
    assert_eq!(
        not_begun.failed(),
        (Ending::Refused, r#"{"cause":"host","node":"a"}"#.into())
    );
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

#[tokio::test(start_paused = true)]
async fn output_that_nobody_takes_ends_the_run() {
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
    let calls = At(&lab, &nest);
    let end = run(
        &nest,
        &calls,
        9,
        &ledger,
        async || None,
        async |_| {
            taken += 1;
            Break(())
        },
    );
    let (ending, report) = end.await.unwrap_err();
    assert_eq!((ending, report.stop.cause), (Ending::Failed, Cause::Host));
    assert!(taken <= 2);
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
    let calls = At(&lab, &nest);
    let run = run(
        &nest,
        &calls,
        9,
        &ledger,
        async || input.take(),
        async |_| Continue(()),
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(20), run)
            .await
            .is_err()
    );
    let count = |completed, may_have_acted| Count {
        completed,
        may_have_acted,
        no_effect: 0,
    };
    let calls = ledger.calls(&nest.graph);
    assert_eq!(
        calls,
        [("a".into(), count(1, 0)), ("b".into(), count(0, 1))]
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
