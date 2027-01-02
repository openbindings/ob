//! `ob` with operations that are graphs of other operations. Every step is a
//! real program or a call of `ob` itself. The program keeps a log of its starts,
//! so that what happened is not told by `ob` alone.
#![cfg(unix)]
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[path = "support/desk.rs"]
mod desk;
use desk::{Desk, End};

/// Notes its command and its word, does what a file beside it says, and answers
/// with the file of that name or with its word.
const SHOP: &str = r#"#!/bin/sh
here=$(dirname "$0")
if [ -f "$here/$1.stdin" ]; then
  cat > "$here/$1.received"
  set -- "$1" "$(cat "$here/$1.received")"
fi
echo "$1 $2" >> "$here/log"
[ -f "$here/$1.before" ] && . "$here/$1.before"
if [ -f "$here/$1.out" ]; then cat "$here/$1.out"; else printf '%s' "$2"; fi
[ -f "$here/$1.after" ] && . "$here/$1.after"
exit 0
"#;
const USAGE: &str = r#"
bin "shop"
cmd "check" { arg "[word]"; }
cmd "reserve" { arg "[word]"; }
cmd "pay" { arg "[word]"; }
cmd "tell" { arg "[word]"; }
cmd "feed" { arg "[word]"; }
cmd "restart" { }
"#;
const STEPS: [&str; 6] = ["check", "reserve", "pay", "tell", "feed", "restart"];
const KIND: &str = "local.operation-graph.r1";

/// The operations of the shop, and `graphs` of them.
fn obi(graphs: &[(&str, Value)]) -> Value {
    let (mut operations, mut bindings) = (json!({}), json!({}));
    for step in STEPS {
        operations[step] = json!({});
        // The positional receives the supplied word. Other JSON inputs need a separate test.
        let mut data = json!({"command": step, "input": {"args":{"word":{"whole":true}}}});
        match step {
            "feed" => data["stdoutFraming"] = json!("jsonl"),
            "restart" => data["input"] = json!({}),
            _ => {}
        }
        bindings[format!("{step}.cli")] = json!({"operation": step, "source": "cli", "data": data});
    }
    for (name, graph) in graphs {
        operations[*name] = json!({});
        bindings[format!("{name}.graph")] =
            json!({"operation": name, "source": "graphs", "data": graph});
    }
    json!({
        "openbindings": "0.2.0",
        "operations": operations,
        "sources": {
            "cli": {"kind": "local.usage-7.7.r2", "data": {"document": USAGE}},
            "graphs": {"kind": KIND}
        },
        "bindings": bindings
    })
}
/// A constant answer can take any input, including an arbitrarily long text.
/// Keep the observable command downstream and give it an object.
fn with_ack(mut doc: Value) -> Value {
    doc["operations"]["ack"] = json!({});
    doc["sources"]["fixed"] = json!({"kind":"local.json-literal.r1"});
    doc["bindings"]["ack.fixed"] = json!({"operation":"ack","source":"fixed","data":{}});
    doc
}
/// A graph whose nodes have the names of their operations.
fn graph(edges: &[(&str, &str)]) -> Value {
    let ends = edges.iter().flat_map(|(from, to)| [*from, *to]);
    let names = ends.filter(|name| !name.starts_with('$'));
    let nodes: serde_json::Map<_, _> = names
        .map(|it| (it.to_owned(), json!({"operation": it})))
        .collect();
    json!({"nodes": nodes, "edges": edges})
}
/// The same, where all values for this step go into one call.
fn sharing(step: &str, mut graph: Value) -> Value {
    graph["nodes"][step] = json!({"operation": step, "inputValueDistribution": "shared"});
    graph
}
/// Give each arriving value its own call of this step only.
fn independent(step: &str, mut graph: Value) -> Value {
    graph["nodes"][step]["inputValueDistribution"] = json!("independent");
    graph
}
const ORDER: &[(&str, &str)] = &[
    ("$input", "check"),
    ("check", "reserve"),
    ("reserve", "pay"),
    ("pay", "$output"),
];

/// A desk with the shop, and an `order` that is this graph.
struct Shop(Desk);
impl std::ops::Deref for Shop {
    type Target = Desk;
    fn deref(&self) -> &Desk {
        &self.0
    }
}
impl Shop {
    fn new(order: &Value) -> Self {
        Self::of(&obi(&[("order", order.clone())]))
    }
    fn of(obi: &Value) -> Self {
        let desk = Desk::new();
        desk.script("shop", SHOP);
        desk.write("shop.obi.json", &obi.to_string());
        Self(desk)
    }
    /// Calls `order` with the word o1.
    fn order(&self, more: &[&str]) -> End {
        let call = ["invoke", "shop.obi.json", "order", "--input", "\"o1\""];
        self.run(&[&call[..], more].concat())
    }
    /// Starts `order` with input that stays open until `End::of` has its end.
    fn begins(&self, more: &[&str]) -> Child {
        let call = ["invoke", "shop.obi.json", "order", "--input", "-"];
        let mut ob = self.ob(&[&call[..], more].concat());
        let ob = ob.stdin(Stdio::piped()).stdout(Stdio::piped());
        ob.stderr(Stdio::piped()).spawn().unwrap()
    }
    /// The report of an `order` that does not end in success.
    #[track_caller]
    fn fails(&self, code: i32) -> Value {
        let end = self.order(&["-F", "json"]);
        assert_eq!(end.code, Some(code), "{end:?}");
        end.graph()
    }
}

#[test]
fn a_graph_is_called_like_any_other_operation() {
    let desk = Shop::new(&graph(ORDER));
    let end = desk.order(&[]);
    assert_eq!((end.code, &*end.out), (Some(0), "\"o1\"\n"), "{end:?}");
    let all = ["check o1", "reserve o1", "pay o1"];
    assert_eq!(desk.log(), all);

    desk.done(&["shortcut", "add", "store", "shop.obi.json"]);
    let by_word = desk.done(&["store", "order", "--input", "\"o1\""]);
    assert_eq!(by_word, "\"o1\"\n");
    assert_eq!(desk.log(), [all, all].concat());
    // What each step makes of the value is what the next one gets.
    desk.write("check.out", "o2");
    let changed = desk.done(&["invoke", "store", "order", "--input", "\"o1\""]);
    assert_eq!(changed, "\"o2\"\n");
    assert_eq!(desk.log()[6..], ["check o1", "reserve o2", "pay o2"]);
}

#[test]
fn a_graph_that_cannot_run_starts_nothing() {
    let twice = graph(&[("$input", "feed"), ("feed", "pay"), ("pay", "$output")]);
    let itself = graph(&[("$input", "pay"), ("pay", "order"), ("order", "$output")]);
    let back = graph(&[("$input", "pay"), ("pay", "check"), ("check", "pay")]);
    let around = graph(&[
        ("$input", "check"),
        ("check", "inner"),
        ("inner", "$output"),
    ]);
    let mut nobody = obi(&[("order", graph(&[("$input", "pay"), ("pay", "gone")]))]);
    nobody["operations"]["gone"] = json!({});
    let mut two = obi(&[("order", graph(ORDER))]);
    two["bindings"]["pay.other"] = two["bindings"]["pay.cli"].clone();
    // A preference is a word of the author. ob does not choose by it.
    two["bindings"]["pay.other"]["preference"] = json!(1);
    for (obi, report) in [
        (
            obi(&[("order", twice)]),
            json!({"cause": "several", "node": "pay"}),
        ),
        (
            obi(&[("order", itself)]),
            json!({"cause": "loop", "node": "order"}),
        ),
        (nobody, json!({"cause": "supplier", "node": "gone"})),
        // Also what is wrong with a graph itself, and with one inside it.
        (obi(&[("order", back.clone())]), json!({"cause": "graph"})),
        (
            obi(&[("order", around), ("inner", back)]),
            json!({"cause": "call", "node": "inner", "outcome": "refused",
                "data": {"cause": "graph"}}),
        ),
        (two, json!({"cause": "supplier", "node": "pay"})),
    ] {
        let desk = Shop::of(&obi);
        assert_eq!(desk.fails(3), report);
        assert_eq!(desk.order(&["--preflight"]).code, Some(3));
        assert!(desk.log().is_empty(), "{report}");
    }
    // Neither does a program that is not there, though it is the last of them.
    let mut other = obi(&[("order", graph(ORDER))]);
    let usage = USAGE.replace("bin \"shop\"", "bin \"absent-shop\"");
    other["sources"]["other"] = json!({"kind": "local.usage-7.7.r2", "data": {"document": usage}});
    other["bindings"]["pay.cli"]["source"] = json!("other");
    let desk = Shop::of(&other);
    let end = desk.order(&["-F", "json"]);
    assert_eq!(end.code, Some(3), "{end:?}");
    assert_eq!(end.json()["code"], "CONTEXT_REQUIRED");
    assert!(desk.log().is_empty());
}

/// Old shorthand, the retired flag (even false), and malformed node choices
/// cannot turn into new calls by silently falling back to a default.
#[test]
fn invalid_graph_data_starts_nothing_even_inside_another_graph() {
    let mut wrong = Vec::new();
    for flag in [json!(true), json!(false), json!("yes")] {
        let mut order = graph(ORDER);
        order["each"] = flag;
        wrong.push(order);
    }
    for node in [
        json!("pay"),
        json!({}),
        json!({"operation": ""}),
        json!({"dependency": "pay"}),
        json!({"dependency": "pay", "inputValueDistribution": "independent"}),
        json!({"binding": "pay.cli"}),
        json!({"operation": "pay", "dependency": "pay"}),
        json!({"operation": "pay", "binding": "pay.cli"}),
        json!({"operation": "pay", "inputValueDistribution": "each"}),
        json!({"operation": "pay", "inputValueDistribution": false}),
        json!({"operation": "pay", "each": true}),
    ] {
        let mut order = graph(ORDER);
        order["nodes"]["pay"] = node;
        wrong.push(order);
    }
    for order in wrong {
        let around = graph(&[("$input", "reserve"), ("reserve", "inner")]);
        for (document, expected) in [
            (obi(&[("order", order.clone())]), json!({"cause": "graph"})),
            (
                obi(&[("order", around), ("inner", order.clone())]),
                json!({"cause": "call", "node": "inner", "outcome": "refused",
                    "data": {"cause": "graph"}}),
            ),
        ] {
            let desk = Shop::of(&document);
            let checked = desk.run(&["validate", "shop.obi.json", "--kinds"]);
            assert_eq!(checked.code, Some(1), "{order}: {checked:?}");
            assert_eq!(desk.order(&["--preflight"]).code, Some(3), "{order}");
            let end = desk.order(&["-F", "json"]);
            assert_eq!(end.code, Some(3), "{order}: {end:?}");
            assert_eq!(end.graph(), expected, "{order}: {end:?}");
            assert_eq!(end.json()["mayHaveTakenEffect"], false, "{end:?}");
            assert!(desk.log().is_empty(), "{order}");
        }
    }
}

/// An invalid graph is not an alternative interpretation of the valid binding.
/// The normal choice must disclose the skipped binding before any effect, and
/// naming the obsolete binding explicitly must never execute the alternative.
#[test]
fn a_retired_graph_cannot_silently_redirect_an_operation() {
    for inner in [false, true] {
        let mut old = graph(ORDER);
        old["each"] = json!(true);
        let (mut doc, name) = if inner {
            let root = graph(&[
                ("$input", "check"),
                ("check", "inner"),
                ("inner", "$output"),
            ]);
            (obi(&[("order", root), ("inner", old)]), "inner")
        } else {
            (obi(&[("order", old)]), "order")
        };
        let (stale, valid) = (format!("{name}.graph"), format!("{name}.current"));
        let mut alternative = doc["bindings"]["pay.cli"].clone();
        alternative["operation"] = json!(name);
        doc["bindings"][&valid] = alternative;
        let desk = Shop::of(&doc);
        for more in [&["--preflight"][..], &[]] {
            let args = [
                "invoke",
                "shop.obi.json",
                name,
                "--binding",
                &stale,
                "--input",
                "\"o1\"",
            ];
            let explicit = desk.run(&[&args[..], more].concat());
            assert_eq!(explicit.code, Some(3), "{explicit:?}");
            assert!(desk.log().is_empty());
        }
        for more in [&["--preflight"][..], &[]] {
            let result = desk.order(more);
            assert_eq!(result.code, Some(0), "{result:?}");
            assert!(
                result.err.contains(&stale) && result.err.contains(&valid),
                "{result:?}"
            );
            if !more.is_empty() {
                assert!(desk.log().is_empty());
            }
        }
        if inner {
            assert_eq!(desk.log(), ["check o1", "pay o1"]);
        } else {
            assert_eq!(desk.log(), ["pay o1"]);
        }
    }
}

/// Cases of the kind's own set that only a reader of whole documents can play.
#[test]
fn an_entry_can_be_a_reference_and_a_wrong_document_starts_nothing() {
    let mut whole = obi(&[("order", graph(ORDER))]);
    whole["operations"]["pay"] = json!({"$ref": "#/x-first"});
    whole["x-first"] = json!({"$ref": "#/x-second"});
    whole["x-second"] = json!({});
    whole["x-pay"] = whole["bindings"]["pay.cli"].take();
    whole["bindings"]["pay.cli"] = json!({"$ref": "#/x-pay"});
    let desk = Shop::of(&whole);
    let end = desk.order(&[]);
    assert_eq!((end.code, desk.log().len()), (Some(0), 3), "{end:?}");

    let mut nowhere = whole.clone();
    nowhere["x-first"] = json!({"$ref": "#/x-nowhere"});
    let mut with_data = whole.clone();
    with_data["sources"]["graphs"]["data"] = Value::Null;
    let desk = Shop::of(&with_data);
    let end = desk.order(&["-F", "json"]);
    assert_eq!(end.code, Some(3), "{end:?}");
    assert_eq!(end.graph(), json!({"cause": "graph"}), "{end:?}");
    assert!(end.err.contains("/sources/graphs/data"), "{end:?}");
    assert!(desk.log().is_empty());
    // Where another binding could do, ob says why it passes over this one, and where.
    let mut two = with_data.clone();
    two["bindings"]["order.other"] = two["bindings"]["order.graph"].clone();
    let desk = Shop::of(&two);
    let end = desk.order(&["-F", "json"]);
    assert_eq!(end.json()["code"], "ERR_BINDING_NOT_FOUND", "{end:?}");
    for problem in end.json()["problems"].as_array().unwrap() {
        assert_eq!(
            problem["location"],
            json!({"pointer": "/sources/graphs/data"})
        );
        assert_eq!(problem["step"], "remove /sources/graphs/data from the OBI");
    }
    assert!(desk.log().is_empty());
    let checked = desk.run(&["validate", "shop.obi.json", "--kinds"]);
    let why = "source entries of this kind carry no data";
    assert!(
        checked.code == Some(1)
            && checked.out.contains(why)
            && checked.out.contains("(at /sources/graphs/data)"),
        "{checked:?}"
    );
    // No call of any kind starts with a document that is not conformant.
    let desk = Shop::of(&nowhere);
    let end = desk.order(&["-F", "json"]);
    assert_eq!(end.code, Some(3), "{end:?}");
    assert_eq!(end.json()["code"], "ERR_DOCUMENT_NON_CONFORMANT");
    assert_eq!(end.json()["mayHaveTakenEffect"], false);
    assert!(desk.log().is_empty());

    let desk = Shop::of(&whole);
    for context in [r#"{"pay":{"token":"t"}}"#, "{}"] {
        desk.write("context.json", context);
        let end = desk.order(&["-F", "json", "--context", "@context.json"]);
        assert_eq!(end.code, Some(3), "{end:?}");
        assert_eq!(end.graph(), json!({"cause": "host"}));
        assert!(desk.log().is_empty());
    }
}

/// Two edges to a shared step that takes one value are no error, since a branch can end
/// without a value. `ob validate --kinds` warns, and the run fails only afterwards.
#[test]
fn branches_that_meet_in_a_shared_step_for_one_value_get_a_warning() {
    let apart = |step: &'static str| {
        let edges = [
            ("$input", "check"),
            ("$input", "reserve"),
            ("check", step),
            ("reserve", step),
        ];
        graph(&edges)
    };
    let meets = |step| sharing(step, apart(step));
    let check = |obi: &Value| {
        let shop = Shop::of(obi);
        let end = shop.run(&["validate", "--kinds", "shop.obi.json"]);
        assert_eq!(end.code, Some(0), "{end:?}");
        assert!(!shop.path("log").exists());
        end.err
    };
    let of = |order: Value| check(&obi(&[("order", order)]));
    let said = "2 edges lead to step \"pay\", which is shared and takes one value. If more than one of them brings a value, the graph fails there, after the steps before it have acted";
    let err = of(meets("pay"));
    assert!(err.contains(said), "{err}");
    assert!(
        err.contains("(at /bindings/order.graph/data/edges/3)"),
        "{err}"
    );
    assert_eq!(err.matches("edges lead to").count(), 1, "{err}");
    // The caller's value counts as one, and so does a step within another graph.
    let beside = [("$input", "check"), ("check", "pay"), ("$input", "pay")];
    let err = of(sharing("pay", graph(&beside)));
    assert!(err.contains(said), "{err}");
    let inner = |data| check(&obi(&[("order", meets("inner")), ("inner", data)]));
    let pay = graph(&[("$input", "pay")]);
    assert!(inner(pay.clone()).contains("2 edges lead to step \"inner\""));
    // Any number of objects can come to an empty map (US77-037).
    let of_none = |graphs: &[(&str, Value)]| {
        let mut obi = obi(graphs);
        obi["bindings"]["restart.cli"]["data"]["input"] = json!({});
        check(&obi)
    };
    // No warning for independent calls, an empty map, output, separate producer
    // calls or a chain.
    // Nothing is known of an operation without a binding.
    let mut unbound = obi(&[("order", meets("pay"))]);
    unbound["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("pay.cli");
    let ends = [
        ("$input", "check"),
        ("$input", "pay"),
        ("check", "$output"),
        ("pay", "$output"),
    ];
    for err in [
        inner(independent("pay", pay)),
        of_none(&[("order", meets("restart"))]),
        of(graph(&ends)),
        of(apart("pay")),
        of(graph(ORDER)),
        check(&unbound),
    ] {
        assert!(!err.contains("edges lead to"), "{err}");
    }

    // Many ways through many graphs are looked at once.
    let wide = |to: &str| {
        let nodes: serde_json::Map<_, _> = (0..30)
            .map(|n| (n.to_string(), json!({"operation": to})))
            .collect();
        let edges: Vec<_> = nodes.keys().map(|n| json!(["$input", n])).collect();
        json!({"nodes": nodes, "edges": edges})
    };
    let mut graphs = vec![("order", meets("g0")), ("g7", wide("restart"))];
    for (from, to) in [("g0", "g1"), ("g1", "g2"), ("g2", "g3"), ("g3", "g4")] {
        graphs.push((from, wide(to)));
    }
    for (from, to) in [("g4", "g5"), ("g5", "g6"), ("g6", "g7")] {
        graphs.push((from, wide(to)));
    }
    let err = check(&obi(&graphs));
    assert!(!err.contains("edges lead to"), "{err}");

    let shop = Shop::new(&meets("pay"));
    assert_eq!(
        shop.fails(1),
        json!({"cause": "several", "node": "pay",
            "calls": {"check": {"completed": 1}, "reserve": {"completed": 1}}})
    );
    assert_eq!(shop.log().len(), 2, "{:?}", shop.log());
}

/// Two steps that lead to a payment make two payments. That is said before the first
/// step, wherever the programs are shown.
#[test]
fn a_step_runs_once_for_each_call_before_it_and_ob_says_so() {
    let edges = [
        ("$input", "check"),
        ("$input", "reserve"),
        ("check", "pay"),
        ("reserve", "pay"),
        ("pay", "tell"),
        ("tell", "$output"),
    ];
    let said = "a step of this graph can be called more than once: step \"pay\" (up to 2 times), step \"tell\" (up to 2 times)";
    let shop = Shop::new(&graph(&edges));
    for (step, gives) in [("check", "o2"), ("reserve", "o3")] {
        shop.write(&format!("{step}.out"), gives);
    }
    let end = shop.order(&["--preflight"]);
    assert_eq!(end.code, Some(0), "{end:?}");
    assert_eq!(end.err.matches(said).count(), 1, "{end:?}");
    assert!(shop.log().is_empty());
    let end = shop.order(&[]);
    assert_eq!(end.code, Some(0), "{end:?}");
    let sorted = |mut lines: Vec<String>| {
        lines.sort_unstable();
        lines
    };
    let given = end.out.lines().map(str::to_owned).collect();
    assert_eq!(sorted(given), ["\"o2\"", "\"o3\""], "{end:?}");
    let all = [
        "check o1",
        "pay o2",
        "pay o3",
        "reserve o1",
        "tell o2",
        "tell o3",
    ];
    assert_eq!(sorted(shop.log()), all);

    // At an address even explicit consent cannot start these programs.
    let url = serve(shop.read("shop.obi.json"));
    let end = shop.run(&["invoke", &url, "order", "--input", r#""o1""#, "--yes"]);
    assert_eq!(end.code, Some(3), "{end:?}");
    assert!(
        end.err.contains("from an address ob starts no program"),
        "{end:?}"
    );
    assert_eq!(shop.log().len(), all.len());

    // A payment that fails is counted beside the one that did not.
    shop.write("pay.after", "[ \"$2\" = o2 ] || { sleep 1; exit 1; }");
    let report = shop.fails(1);
    let paid = json!({"completed": 1, "mayHaveActed": 1});
    assert_eq!(report["calls"]["pay"], paid, "{report}");

    // Where the values of a feed decide, no number is given. An ordinary graph reads
    // as before.
    let feeds = [("$input", "feed"), ("feed", "pay"), ("pay", "$output")];
    let shop = Shop::new(&independent("pay", graph(&feeds)));
    let end = shop.order(&["--preflight"]);
    let said = "called more than once: step \"pay\" (the values decide how often)";
    assert!(end.err.contains(said), "{end:?}");
    let end = Shop::new(&graph(ORDER)).order(&["--preflight"]);
    assert!(!end.err.contains("more than once"), "{end:?}");

    // The last of fifteen pairs would have 16384 calls each, and a run ends before that.
    let (mut nodes, mut edges) = (json!({}), Vec::new());
    for pair in 0..15 {
        for one in ["a", "b"] {
            let name = format!("{one}{pair}");
            nodes[&name] = json!({"operation": "check"});
            match pair {
                0 => edges.push(json!(["$input", name])),
                _ => {
                    let before = ["a", "b"].map(|it| json!([format!("{it}{}", pair - 1), name]));
                    edges.extend(before);
                }
            }
        }
    }
    let shop = Shop::new(&json!({"nodes": nodes, "edges": edges}));
    let end = shop.order(&["--preflight"]);
    assert_eq!(end.code, Some(0), "{end:?}");
    for said in ["\"a13\" (up to 8192 times)", "\"a14\" (up to 10000 times)"] {
        assert!(end.err.contains(said), "{said}: {end:?}");
    }
}

#[test]
fn a_fixed_program_shows_every_word_it_will_receive() {
    for (declaration, args, expected) in [
        (
            r#"arg "<item>..." var_max=3 value_terminator=";"; arg "[after]""#,
            json!({"item":{"const":["a"]},"after":{"const":"tail"}}),
            vec!["check", "a", ";", "tail"],
        ),
        (
            r#"arg "<item>..." var_max=3 value_terminator=";"; arg "[after]""#,
            json!({"item":{"const":["a","b","c"]},"after":{"const":"tail"}}),
            vec!["check", "a", "b", "c", "tail"],
        ),
        (
            r#"arg "<item>..." value_terminator=";""#,
            json!({"item":{"const":["a"]}}),
            vec!["check", "a"],
        ),
        (
            r#"arg "<after>" double_dash="required""#,
            json!({"after":{"const":"tail"}}),
            vec!["check", "--", "tail"],
        ),
    ] {
        let mut document = obi(&[("order", graph(ORDER))]);
        let source = USAGE.replacen(r#"arg "[word]""#, declaration, 1);
        document["sources"]["cli"]["data"]["document"] = json!(source);
        document["bindings"]["check.cli"]["data"] =
            json!({"command":"check","input":{"args":args}});
        let desk = Shop::of(&document);
        desk.write("check.before", r#"printf '%s\n' "$@" > "$here/received""#);
        let call = ["invoke", "shop.obi.json", "order", "--input", "{}"];
        let end = desk.run(&[&call[..], &["--preflight"]].concat());
        assert_eq!(end.code, Some(0), "{end:?}");
        let shown: Value = serde_json::from_str(&end.out).unwrap();
        let check = shown["programs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["operation"] == "check")
            .unwrap();
        assert!(desk.log().is_empty());
        assert_eq!(check["words"], json!(expected));
        let end = desk.run(&call);
        assert_eq!(end.code, Some(0), "{end:?}");
        assert_eq!(desk.read("received").lines().collect::<Vec<_>>(), expected);
    }
}

#[test]
fn a_look_shows_the_programs_and_runs_none() {
    let desk = Shop::new(&graph(ORDER));
    let end = desk.order(&["--preflight"]);
    assert_eq!(end.code, Some(0), "{end:?}");
    let shown: Value = serde_json::from_str(&end.out).unwrap();
    assert_eq!(shown["challenge"], Value::Null);
    // The words that do not depend on the input, and what makes the others.
    let made = json!({"input":true});
    let runs = ["check", "pay", "reserve"].map(|it| {
        json!({
            "operation": it, "file": desk.path("shop"), "words": [it, made],
            "folder": folder(&desk), "environment": null, "stdin": null
        })
    });
    assert_eq!(shown["programs"], json!(runs));
    assert!(desk.log().is_empty());
}
/// An empty list says that no step starts a program. So there is no list while something is
/// missing, also where the program of another step is known.
#[test]
fn a_look_lists_the_programs_only_when_it_knows_them_all() {
    let absent = USAGE.replace("bin \"shop\"", "bin \"absent-shop\"");
    let absent = json!({"kind": "local.usage-7.7.r2", "data": {"document": absent}});
    let bank = json!({"kind": "local.openapi-3.1.r4", "data": {"document": {
        "openapi": "3.1.0", "info": {"title": "Bank", "version": "1"},
        "servers": [{"url": "http://127.0.0.1:9"}],
        "paths": {"/pay": {"post": {"responses": {"200": {"description": "Paid"}}}}}
    }}});
    let alone = [("$input", "pay"), ("pay", "$output")];
    let both = [("$input", "check"), ("check", "pay"), ("pay", "$output")];
    let cases: [(&[_], _, _, Option<&[&str]>); 5] = [
        (&alone, Some(&bank), 0, Some(&[])),
        (&alone, None, 0, Some(&["pay"])),
        (&both, Some(&bank), 0, Some(&["check"])),
        (&alone, Some(&absent), 3, None),
        (&both, Some(&absent), 3, None),
    ];
    for (edges, source, code, known) in cases {
        let mut document = obi(&[("order", graph(edges))]);
        if let Some(source) = source {
            document["sources"]["other"] = source.clone();
            document["bindings"]["pay.cli"]["source"] = json!("other");
        }
        if source == Some(&bank) {
            document["bindings"]["pay.cli"]["data"] = json!({"path": "/pay", "method": "post"});
        }
        let desk = Shop::of(&document);
        let end = desk.order(&["--preflight"]);
        assert_eq!(end.code, Some(code), "{end:?}");
        let shown: Value = serde_json::from_str(&end.out).unwrap();
        assert_eq!(shown["challenge"].is_null(), code == 0, "{end:?}");
        let programs = shown.get("programs").map(|programs| {
            let programs = programs.as_array().unwrap().iter();
            let programs = programs.map(|it| it["operation"].as_str().unwrap());
            programs.collect::<Vec<_>>()
        });
        assert_eq!(programs.as_deref(), known, "{end:?}");
        assert!(desk.log().is_empty(), "{end:?}");
    }
}
fn folder(desk: &Desk) -> String {
    let folder = desk.path("shop").parent().unwrap().to_owned();
    folder.into_os_string().into_string().unwrap()
}

/// The end of a graph says once, in text and in JSON, that a step which was
/// answered with a failure may have done something.
#[test]
fn a_failing_answer_to_a_step_may_have_taken_effect() {
    let (url, requests) = counted("500 Internal Server Error", "{}".into());
    let origin = url.strip_suffix("/shop.obi.json").unwrap();
    let mut obi = obi(&[("order", graph(ORDER))]);
    obi["sources"]["bank"] = json!({"kind": "local.openapi-3.1.r4", "data": {"document": {
        "openapi": "3.1.0", "info": {"title": "Bank", "version": "1"},
        "servers": [{"url": origin}],
        "paths": {"/pay": {"post": {"responses": {"200": {"description": "Paid"}}}}}
    }}});
    let bindings = obi["bindings"].as_object_mut().unwrap();
    bindings.remove("pay.cli");
    let bank = json!({"operation": "pay", "source": "bank", "data": {"path": "/pay", "method": "post", "input": {}}});
    bindings.insert("pay.bank".into(), bank);
    // The request takes nothing from its input.
    // The next operation reads no members of the delivered text.
    let desk = Shop::of(&obi);

    let end = desk.order(&[]);
    assert_eq!(end.code, Some(1), "{end:?}");
    let said = "step \"pay\": ";
    assert!(end.err.contains(said), "{end:?}");
    assert!(end.err.contains("answered with status 500"), "{end:?}");
    let effect = |text: &str| text.matches("may have taken effect").count();
    assert_eq!(effect(&end.err), 1, "{end:?}");
    assert!(end.err.contains("step \"pay\" may have acted"), "{end:?}");
    assert_eq!(requests.load(Ordering::SeqCst), 1, "{end:?}");

    let end = desk.order(&["-F", "json"]);
    assert_eq!(requests.load(Ordering::SeqCst), 2, "{end:?}");
    let error = end.json();
    assert_eq!(error["mayHaveTakenEffect"], true, "{error}");
    assert_eq!(effect(error["message"].as_str().unwrap()), 1, "{error}");
    let calls = json!({
        "check": {"completed": 1}, "reserve": {"completed": 1}, "pay": {"mayHaveActed": 1}
    });
    assert_eq!(end.graph()["calls"], calls, "{error}");
}

/// A program can write its answer and fail after that.
#[test]
fn no_step_begins_on_the_word_of_one_that_fails() {
    let desk = Shop::new(&graph(ORDER));
    desk.write("reserve.after", "exit 4");
    assert_eq!(
        desk.fails(1),
        json!({
            "cause": "call", "node": "reserve",
            "outcome": "failed", "identifier": "openbindings.usage.status",
            "calls": {"check": {"completed": 1}, "reserve": {"mayHaveActed": 1}}
        })
    );
    assert_eq!(desk.log(), ["check o1", "reserve o1"]);
    let said = desk.order(&[]).err;
    for part in [
        "step \"reserve\"",
        "exit status 4",
        "step \"check\" completed",
    ] {
        assert!(said.contains(part), "{said}");
    }
}

/// The exit status 3 and the code of a refusal say that nothing was done, and that
/// a new call does no harm. Here the first two steps have acted.
#[test]
fn a_refusal_after_an_effect_is_a_failure() {
    let desk = Shop::new(&graph(ORDER));
    // The program of the last step is gone once it is needed.
    desk.write("reserve.after", "mv \"$here/shop\" \"$here/moved\"");
    let end = desk.order(&["-F", "json"]);
    assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
    assert_eq!(desk.log(), ["check o1", "reserve o1"]);
    let error = end.json();
    assert_eq!(
        error["code"], "openbindings.operation-graph.failed",
        "{error}"
    );
    assert_eq!(error["mayHaveTakenEffect"], true, "{error}");
    let report = end.graph();
    let members = ["cause", "node", "outcome"].map(|name| report[name].as_str().unwrap());
    assert_eq!(members, ["call", "pay", "contextRequired"]);
    let calls = json!({
        "check": {"completed": 1}, "reserve": {"completed": 1}, "pay": {"noEffect": 1}
    });
    assert_eq!(report["calls"], calls);
    // For a person too.
    fs::rename(desk.path("moved"), desk.path("shop")).unwrap();
    let end = desk.order(&[]);
    assert_eq!(end.code, Some(1), "{end:?}");
    for said in [
        "step \"check\" completed",
        "step \"reserve\" completed",
        "step \"pay\" had no effect",
    ] {
        assert!(end.err.contains(said), "{end:?}");
    }
}

#[test]
fn a_filter_that_lets_nothing_through_ends_the_graph_well() {
    let edges = [("$input", "feed"), ("feed", "tell"), ("tell", "$output")];
    let desk = Shop::new(&independent("tell", graph(&edges)));
    desk.write("feed.out", "");
    let end = desk.order(&[]);
    assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
    assert_eq!(desk.log(), ["feed o1"]);
}

/// Input that cannot be read further lets nothing new begin, and cuts off nothing
/// that is at work: it could be a payment.
#[test]
fn input_that_breaks_off_leaves_the_run_at_work_to_end() {
    let pay = independent(
        "pay",
        graph(&[("$input", "pay"), ("pay", "tell"), ("tell", "$output")]),
    );
    let around = graph(&[("$input", "inner"), ("inner", "$output")]);
    let ways = [
        obi(&[("order", pay.clone())]),
        obi(&[("order", around), ("inner", pay)]),
    ];
    for (outside, obi) in ways.iter().enumerate() {
        let desk = Shop::of(obi);
        desk.write(
            "pay.before",
            "touch \"$here/paying\"; sleep 1; touch \"$here/paid\"",
        );
        let mut ob = desk.begins(&["-F", "json"]);
        let mut input = ob.stdin.take().unwrap();
        input.write_all(b"\"r1\"\n").unwrap();
        until("the payment starts", || desk.path("paying").exists());
        input.write_all(b"no JSON\n").unwrap();
        let end = End::of(ob.wait_with_output().unwrap());
        assert_eq!(end.code, Some(1), "{end:?}");
        assert!(desk.path("paid").exists(), "the payment was cut off");
        assert_eq!(end.json()["code"], "openbindings.operation-graph.failed");
        assert!(end.err.contains("--input"), "{end:?}");
        let report = end.graph();
        assert_eq!(report["cause"], "input", "{end:?}");
        // The payment was already in flight. Its success after the stop cannot
        // start the next step.
        let calls = if outside == 0 {
            &report["calls"]
        } else {
            assert_eq!(report["within"][0]["node"], "inner", "{end:?}");
            &report["within"][0]["report"]["calls"]
        };
        assert_eq!(calls, &json!({"pay": {"completed": 1}}), "{end:?}");
        assert_eq!(desk.log(), ["pay r1"]);
        assert!(end.out.is_empty(), "{end:?}");
        drop(input);
    }

    // Nothing had begun, so nothing was done.
    let desk = Shop::new(&graph(ORDER));
    let mut ob = desk.begins(&["-F", "json"]);
    let mut input = ob.stdin.take().unwrap();
    input.write_all(b"\"o1\"\n\"o2\" no JSON\n").unwrap();
    let end = End::of(ob.wait_with_output().unwrap());
    assert_eq!(
        (end.code, end.graph()),
        (Some(3), json!({"cause": "input"}))
    );
    assert_eq!(end.json()["mayHaveTakenEffect"], false, "{end:?}");
    assert!(
        end.err.contains("--input") && desk.log().is_empty(),
        "{end:?}"
    );
    drop(input);
}

/// A step can fail while its last value still waits for a slow one, and the input can
/// break off behind such a value. Nothing begins once ob knows that.
#[test]
fn no_step_begins_while_a_value_waits_behind_a_failure() {
    let slow = independent("pay", graph(&[("$input", "pay")]));
    let flow = independent("check", graph(&[("$input", "check"), ("check", "tell")]));
    // More values than can be dispatched concurrently, even with all
    // available places working at the same time.
    let lines: String = (2..=82).map(|at| format!("\"v{at}\"\n")).collect();

    let order = graph(&[
        ("$input", "feed"),
        ("feed", "slow"),
        ("$input", "check"),
        ("check", "tell"),
    ]);
    let desk = Shop::of(&obi(&[("order", order), ("slow", slow.clone())]));
    desk.write(
        "feed.before",
        r#"
printf '"v1"\n'
attempt=0
while [ "$attempt" -lt 200 ]; do
    if grep -q '^pay v1$' "$here/log" && grep -q '^check o1$' "$here/log"; then break; fi
    attempt=$((attempt + 1))
    sleep 0.05
done
"#,
    );
    desk.write("feed.out", &lines);
    desk.write("feed.after", "touch \"$here/failed\"; exit 4");
    desk.write("pay.before", "sleep 4");
    desk.write(
        "check.before",
        r#"
attempt=0
while [ ! -f "$here/failed" ] && [ "$attempt" -lt 200 ]; do
    attempt=$((attempt + 1))
    sleep 0.05
done
[ -f "$here/failed" ] || exit 9
sleep 2
"#,
    );
    let report = desk.fails(1);
    let log = desk.log();
    assert!(log.iter().any(|line| line == "pay v1"), "{log:?}");
    assert!(
        log.iter()
            .all(|line| line == "feed o1" || line == "check o1" || line.starts_with("pay v")),
        "{log:?}"
    );
    assert!(
        log.iter().filter(|line| line.starts_with("pay ")).count() <= 16,
        "{log:?}"
    );
    let members = ["cause", "node", "identifier"].map(|name| report[name].as_str().unwrap());
    assert_eq!(members, ["call", "feed", "openbindings.usage.status"]);
    let calls = json!({
        "feed": {"mayHaveActed": 1}, "slow": {"mayHaveActed": 1}, "check": {"completed": 1}
    });
    assert_eq!(report["calls"], calls, "{report}");

    let order = graph(&[("$input", "slow"), ("$input", "flow")]);
    let desk = Shop::of(&obi(&[("order", order), ("slow", slow), ("flow", flow)]));
    desk.write("pay.before", "sleep 4");
    desk.write("check.before", "sleep 2");
    let mut ob = desk.begins(&["-F", "json"]);
    let mut input = ob.stdin.take().unwrap();
    input.write_all(b"\"v1\"\n").unwrap();
    until("the first payment starts", || {
        desk.log().iter().any(|line| line == "pay v1")
    });
    input.write_all(lines.as_bytes()).unwrap();
    input.write_all(b"no JSON\n").unwrap();
    let end = End::of(ob.wait_with_output().unwrap());
    assert_eq!(end.code, Some(1), "{end:?}");
    assert_eq!(end.graph()["cause"], "input", "{end:?}");
    let log = desk.log();
    assert!(!log.iter().any(|line| line.starts_with("tell ")), "{log:?}");
    assert!(log.len() <= 16, "{log:?}");
    drop(input);
}

/// A kill leaves nobody who could say what was done, undo it or go on.
#[test]
fn after_a_kill_nothing_goes_on_but_the_program_at_work() {
    let edges = [ORDER, &[("pay", "tell")]].concat();
    let desk = Shop::new(&graph(&edges));
    desk.write(
        "pay.before",
        "touch \"$here/paying\"; sleep 1; touch \"$here/paid\"",
    );
    let mut ob = desk.begins(&["-F", "json"]);
    ob.stdin.take().unwrap().write_all(b"\"o1\"\n").unwrap();
    until("the payment starts", || desk.path("paying").exists());
    ob.kill().unwrap();
    let end = End::of(ob.wait_with_output().unwrap());
    assert_eq!((end.code, &*end.out), (None, ""), "{end:?}");
    assert!(!end.err.contains("pay"), "{end:?}");
    until("the payment ends", || desk.path("paid").exists());
    thread::sleep(Duration::from_millis(500));
    let once = ["check o1", "reserve o1", "pay o1"];
    assert_eq!(desk.log(), once);

    // A new call is a new run, from the beginning.
    desk.write("pay.before", "");
    assert_eq!(desk.order(&[]).code, Some(0));
    assert_eq!(desk.log(), [&once[..], &once, &["tell o1"]].concat());
}

/// At the limit, and one byte over.
#[test]
fn values_that_wait_have_a_limit_of_size() {
    let mib = 1 << 20;
    for (steps, bytes, fits) in [(16, 16 * mib, true), (17, 15_790_321, false)] {
        assert_eq!(steps * bytes, 256 * mib + usize::from(!fits));
        let (mut nodes, mut edges) = (
            json!({"check": {"operation": "check"}}),
            vec![json!(["$input", "check"])],
        );
        for step in 1..=steps {
            nodes[format!("r{step}")] = json!({"operation": "ack"});
            nodes[format!("start{step}")] = json!({"operation":"restart"});
            edges.push(json!([format!("r{step}"), format!("start{step}")]));
            edges.push(json!(["check", format!("r{step}")]));
        }
        let mut fixture = obi(&[("order", json!({"nodes":nodes,"edges":edges}))]);
        fixture = with_ack(fixture);
        let desk = Shop::of(&fixture);
        // As JSON it has two quotes more.
        desk.write("check.out", &"a".repeat(bytes - 2));
        let end = desk.order(&["-F", "json"]);
        if fits {
            assert_eq!((end.code, desk.log().len()), (Some(0), 1 + steps));
            continue;
        }
        assert_eq!(end.code, Some(1), "{}", first(&end.err));
        assert_eq!(desk.log(), ["check o1"]);
        assert!(end.json()["message"].as_str().unwrap().contains("256 MiB"));
        let calls = json!({"check": {"completed": 1}});
        let over = json!({"cause": "host", "node": "r17", "calls": calls});
        assert_eq!(end.graph(), over);
    }
}

/// As JSON, a text can be longer than what ob reads as JSON from others.
#[test]
fn a_step_can_give_a_very_long_text() {
    let edges = [
        ("$input", "check"),
        ("check", "ack"),
        ("ack", "restart"),
        ("check", "$output"),
    ];
    let mut fixture = obi(&[("order", graph(&edges))]);
    fixture = with_ack(fixture);
    let desk = Shop::of(&fixture);
    let long = 6_000_000;
    desk.write("check.out", &"\u{1}".repeat(long));
    let end = desk.order(&[]);
    assert_eq!(end.code, Some(0), "{}", first(&end.err));
    assert_eq!(end.out.len(), 6 * long + 3);
    assert_eq!(desk.log(), ["check o1", "restart "]);
}
fn first(text: &str) -> String {
    text.chars().take(2000).collect()
}

/// The end can carry only so much. Then the report is shorter and says so, and the
/// ending is the same.
#[test]
fn a_long_report_is_shortened_and_not_lost() {
    let name = |at: usize| format!("{at}-{}", "n".repeat(3000));
    let mut nodes = json!({"last": {"operation": "pay"}});
    let mut edges = vec![json!(["$input", name(0)])];
    for at in 0..30 {
        nodes[name(at)] = json!({"operation": "check"});
        let next = if at == 29 {
            "last".into()
        } else {
            name(at + 1)
        };
        edges.push(json!([name(at), next]));
    }
    let desk = Shop::new(&json!({"nodes": nodes, "edges": edges}));
    desk.write("pay.after", "exit 4");
    let end = desk.order(&["-F", "json"]);
    let said = first(&end.err);
    assert_eq!(end.code, Some(1), "{said}");
    assert_eq!(
        end.json()["code"],
        "openbindings.operation-graph.failed",
        "{said}"
    );
    let report = &end.json()["graph"];
    assert_eq!(
        (&report["cause"], &report["node"]),
        (&json!("call"), &json!("last"))
    );
    assert!(
        report["message"].as_str().unwrap().contains("shortened"),
        "{report}"
    );
    let person = desk.order(&[]).err;
    assert!(person.contains("exit status 4"), "{}", first(&person));
    for at in 0..30 {
        assert!(
            person.contains(&format!("step \"{}\" completed", name(at))),
            "{at}"
        );
    }

    // A refusal stays one.
    let long = "n".repeat(70_000);
    let mut nobody = obi(&[(
        "order",
        json!({
            "nodes": {&long: {"operation": "gone"}}, "edges": [["$input", long]]
        }),
    )]);
    nobody["operations"]["gone"] = json!({});
    let desk = Shop::of(&nobody);
    let end = desk.order(&["-F", "json"]);
    assert_eq!(end.code, Some(3), "{}", first(&end.err));
    assert_eq!(
        end.json()["graph"]["cause"],
        "supplier",
        "{}",
        first(&end.err)
    );
}

/// Whoever reads the output can go away. What the steps did is said all the same.
#[test]
fn output_that_nobody_takes_does_not_hide_what_was_done() {
    let desk = Shop::new(&graph(ORDER));
    let mut ob = desk.ob(&[
        "invoke",
        "shop.obi.json",
        "order",
        "--input",
        "\"o1\"",
        "-F",
        "json",
    ]);
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let ob = ob.stdout(writer).stderr(Stdio::piped()).spawn().unwrap();
    let end = End::of(ob.wait_with_output().unwrap());
    assert_eq!(end.code, Some(1), "{end:?}");
    assert_eq!(desk.log(), ["check o1", "reserve o1", "pay o1"]);
    let calls = end.graph()["calls"].take();
    assert_eq!(calls["check"], json!({"completed": 1}), "{end:?}");
    assert_eq!(calls["reserve"], json!({"completed": 1}), "{end:?}");
    let details = end.json()["details"].take();
    let details = details.as_array().unwrap();
    assert!(
        details.contains(&json!("step \"check\" completed")),
        "{end:?}"
    );
}

/// A producer can stay open until the notification arrives. Failure after
/// delivery still fails the graph and never repeats an earlier notification.
#[test]
fn independent_notifications_do_not_wait_for_the_feed_to_end() {
    let direct = graph(&[("$input", "feed"), ("feed", "tell"), ("tell", "$output")]);
    let nested = graph(&[("$input", "feed"), ("feed", "inner"), ("inner", "$output")]);
    let inner = independent("tell", graph(&[("$input", "tell"), ("tell", "$output")]));
    for document in [
        obi(&[("order", independent("tell", direct))]),
        obi(&[("order", nested), ("inner", inner)]),
    ] {
        for fails in [false, true] {
            let desk = Shop::of(&document);
            desk.done(&["validate", "shop.obi.json", "--kinds"]);
            // Bound this wait so a regression fails instead of hanging.
            desk.write(
                "feed.before",
                r#"
printf '"r1"\n'
attempt=0
while [ "$attempt" -lt 200 ]; do
    attempt=$((attempt + 1))
    if grep -q '^tell r1$' "$here/log"; then touch "$here/notified"; break; fi
    sleep 0.05
done
[ -f "$here/notified" ] || exit 9
"#,
            );
            if fails {
                desk.write("feed.after", "exit 4");
                desk.write("feed.out", "");
            } else {
                // Equal values are separate deliveries.
                desk.write("feed.out", "\"r1\"\n");
            }
            let end = desk.order(&["-F", "json"]);
            assert!(desk.path("notified").exists(), "{end:?}");
            if fails {
                assert_eq!(end.code, Some(1), "{end:?}");
                let report = end.graph();
                assert_eq!(report["cause"], "call", "{report}");
                assert_eq!(report["node"], "feed", "{report}");
                assert_eq!(desk.log(), ["feed o1", "tell r1"]);
            } else {
                assert_eq!(
                    (end.code, &*end.out),
                    (Some(0), "\"r1\"\n\"r1\"\n"),
                    "{end:?}"
                );
                assert_eq!(desk.log(), ["feed o1", "tell r1", "tell r1"]);
            }
        }
    }
}

#[test]
fn an_omitted_distribution_and_corresponding_keep_one_producers_values_together() {
    let edges = [("$input", "feed"), ("feed", "pay")];
    for distribution in [None, Some("corresponding"), Some("shared")] {
        let mut order = graph(&edges);
        if let Some(name) = distribution {
            order["nodes"]["pay"]["inputValueDistribution"] = json!(name);
        }
        let desk = Shop::new(&order);
        desk.done(&["validate", "shop.obi.json", "--kinds"]);
        assert_eq!(desk.fails(3), json!({"cause":"several", "node":"pay"}));
        assert!(desk.log().is_empty());
    }
}

/// A pipe after a value still delays dispatch until its first value.
#[test]
fn independent_calls_wait_for_the_first_value_of_a_later_pipe() {
    let desk = Shop::new(&independent(
        "pay",
        graph(&[("$input", "pay"), ("pay", "$output")]),
    ));
    let both = ["--input", "\"r1\"", "--input", "-"];
    let mut ob = desk.ob(&[&["invoke", "shop.obi.json", "order"][..], &both].concat());
    let ob = ob.stdin(Stdio::piped()).stderr(Stdio::piped());
    let mut ob = ob.stdout(Stdio::piped()).spawn().unwrap();
    thread::sleep(Duration::from_secs(2));
    assert!(ob.try_wait().unwrap().is_none() && !desk.path("log").exists());
    let mut input = ob.stdin.take().unwrap();
    input.write_all(b"\"r2\"").unwrap();
    drop(input);
    let end = End::of(ob.wait_with_output().unwrap());
    assert_eq!(end.code, Some(0), "{end:?}");
    let mut answers: Vec<_> = end.out.lines().collect();
    answers.sort_unstable();
    assert_eq!(answers, ["\"r1\"", "\"r2\""]);
    let mut paid = desk.log();
    paid.sort_unstable();
    assert_eq!(paid, ["pay r1", "pay r2"]);

    // A person hears of both the successful call and the one that failed.
    fs::remove_file(desk.path("log")).unwrap();
    desk.write("pay.after", "[ \"$2\" = r2 ] && { sleep 1; exit 5; }");
    let end = desk.run(&[
        "invoke",
        "shop.obi.json",
        "order",
        "--input",
        "\"r1\"",
        "--input",
        "\"r2\"",
    ]);
    assert_eq!(end.code, Some(1), "{end:?}");
    let both = "step \"pay\" completed once and may have acted once";
    assert!(end.err.contains(both), "{end:?}");
}

/// An empty map reads no members. It still checks duplicate names (US77-037/038, OA31-044).
#[test]
fn empty_maps_keep_their_input_domain_through_a_graph() {
    let (url, requests) = counted("200 OK", "7".into());
    let mut obi = paid_at(&url, "$");
    for (step, binding) in [("pay", "pay.bank"), ("restart", "restart.cli")] {
        obi["bindings"][binding]["data"]["input"] = json!({});
        let mut from = step.to_owned();
        for name in [format!("{step}s"), format!("{step}Again")] {
            obi["operations"][&name] = json!({});
            obi["bindings"][format!("{name}.graph")] = json!({"operation":name,"source":"graphs",
                "data":graph(&[("$input",&from),(&from,"$output")])});
            from = name;
        }
    }
    let desk = Shop::of(&obi);
    let calls = || (requests.load(Ordering::SeqCst), desk.log().len());
    for value in [
        r#"{"x":1,"x":2}"#,
        r#"{"x":{"a":1,"a":2}}"#,
        r#"[{"a":1,"a":2}]"#,
        "null",
        "false",
        "true",
        "{}",
        "[]",
        "7",
        "\"o1\"",
        "{\"a\":1}",
        "",
    ] {
        for op in [
            "pay",
            "pays",
            "payAgain",
            "restart",
            "restarts",
            "restartAgain",
        ] {
            let accepts = !matches!(
                value,
                r#"{"x":1,"x":2}"# | r#"{"x":{"a":1,"a":2}}"# | r#"[{"a":1,"a":2}]"#
            );
            for preview in [true, false] {
                let mut argv = vec!["invoke", "shop.obi.json", op];
                if value.is_empty() {
                    argv.push("--no-input")
                } else {
                    argv.extend(["--input", value])
                }
                if preview {
                    argv.push("--preflight")
                }
                let before = calls();
                let end = desk.run(&argv);
                let case = format!("{argv:?}: {end:?}");
                let dispatched = usize::from(!preview && accepts);
                let expected = if op.starts_with("pay") {
                    (before.0 + dispatched, before.1)
                } else {
                    (before.0, before.1 + dispatched)
                };
                assert_eq!(calls(), expected, "{case}");
                // Ordinary direct preflight need not interpret a request payload.
                if !preview || !matches!(op, "pay" | "restart") {
                    assert_eq!(end.code == Some(0), accepts, "{case}");
                }
            }
        }
    }
}

#[test]
fn constant_command_maps_discard_even_false_and_null_after_admission() {
    let edges = [
        ("$input", "feed"),
        ("feed", "restart"),
        ("restart", "$output"),
    ];
    let mut obi = obi(&[("order", graph(&edges))]);
    for map in [json!({}), json!({"stdin":{"const":"now"}})] {
        obi["bindings"]["restart.cli"]["data"]["input"] = map;
        let desk = Shop::of(&obi);
        desk.write("feed.out", "{}\nfalse\nnull\n[]\n2\n");
        desk.write("restart.before", r#"cat > "$here/stdin""#);
        desk.write("restart.out", "again");
        let end = desk.order(&[]);
        assert_eq!((end.code, &*end.out), (Some(0), "\"again\"\n"), "{end:?}");
        assert_eq!(desk.log(), ["feed o1", "restart "]);
        assert_eq!(
            desk.read("stdin"),
            if obi["bindings"]["restart.cli"]["data"]["input"]
                .get("stdin")
                .is_some()
            {
                "now"
            } else {
                ""
            }
        );
    }
}

/// A payment that is at work when another branch fails is left to end.
#[test]
fn a_step_at_work_ends_when_another_branch_fails() {
    let edges = [("$input", "check"), ("$input", "pay"), ("pay", "$output")];
    let desk = Shop::new(&graph(&edges));
    let wait = |it| format!("until [ -f \"$here/{it}\" ]; do sleep 0.02; done");
    desk.write("check.before", &format!("{}; exit 4", wait("paying")));
    desk.write(
        "pay.before",
        "touch \"$here/paying\"; sleep 1; touch \"$here/paid\"",
    );
    let report = desk.fails(1);
    assert_eq!(report["node"], "check");
    let calls = json!({"check": {"mayHaveActed": 1}, "pay": {"completed": 1}});
    assert_eq!(report["calls"], calls);
    assert!(desk.path("paid").exists());
}

#[test]
fn a_cancelled_graph_stops_its_programs_and_says_what_was_done() {
    let desk = Shop::new(&graph(ORDER));
    desk.write(
        "reserve.before",
        "trap 'touch \"$here/stopped\"; exit 1' TERM; touch \"$here/ready\"; while :; do sleep 0.05; done",
    );
    let done = json!({
        "cause": "cancelled",
        "calls": {"check": {"completed": 1}, "reserve": {"mayHaveActed": 1}}
    });
    let call = [
        "invoke",
        "shop.obi.json",
        "order",
        "--input",
        "\"o1\"",
        "-F",
        "json",
    ];
    let mut ob = desk.ob(&call);
    let ob = ob
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    until("the second step starts", || desk.path("ready").exists());
    let kill = Command::new("kill")
        .args(["-s", "INT", &ob.id().to_string()])
        .status();
    assert!(kill.unwrap().success());
    let end = End::of(ob.wait_with_output().unwrap());
    assert_eq!((end.code, end.graph()), (Some(130), done.clone()));
    assert!(
        desk.path("stopped").exists(),
        "the program is stopped before ob ends"
    );

    fs::remove_file(desk.path("stopped")).unwrap();
    let end = desk.order(&["-F", "json", "--timeout", "3s"]);
    assert_eq!((end.code, end.graph()), (Some(1), done));
    assert!(desk.path("stopped").exists());
    assert_eq!(
        desk.log(),
        ["check o1", "reserve o1", "check o1", "reserve o1"]
    );
}

/// A step can call the same graph again through a program, which no document shows.
#[test]
fn a_circle_through_a_program_ends() {
    let desk = Shop::new(&graph(&[("$input", "pay"), ("pay", "tell")]));
    let again = "\"$OB\" invoke \"$here/shop.obi.json\" order --input '\"o1\"' || exit 9\n";
    desk.write("tell.before", again);
    let end = desk.order(&["-F", "json"]);
    assert_eq!(end.code, Some(1), "{end:?}");
    let pays = desk.log().iter().filter(|line| *line == "pay o1").count();
    assert!((2..=8).contains(&pays), "{pays} payments: {end:?}");
    assert_eq!(end.graph()["node"], "tell");
    assert_eq!(end.graph()["calls"]["pay"], json!({"completed": 1}));
}

/// Everything in a run is of the one copy that was looked at, also a step of a graph
/// within.
#[test]
fn a_shortcut_change_does_not_retarget_an_open_graph_or_a_nested_call() {
    let call = [
        "invoke", "store", "order", "--input", "\"o1\"", "-F", "json",
    ];
    let then = |desk: &Shop, words: &str| {
        let _ = fs::remove_file(desk.path("log"));
        desk.write(
            "check.after",
            &format!("\"$OB\" {words} > \"$here/did\" 2>&1 || exit 9"),
        );
        let end = desk.run(&call);
        (end, desk.log())
    };
    let outer = [("$input", "check"), ("check", "rest"), ("rest", "$output")];
    let rest = [
        ("$input", "reserve"),
        ("reserve", "pay"),
        ("pay", "$output"),
    ];
    let within = [("order", graph(&outer)), ("rest", graph(&rest))];
    for graphs in [&within[..], &[("order", graph(ORDER))]] {
        let desk = Shop::of(&obi(graphs));
        desk.done(&["shortcut", "add", "store", "shop.obi.json"]);
        let mut new = obi(graphs);
        new["bindings"]["pay.cli"]["data"]["command"] = json!("tell");
        desk.write("new.obi.json", &new.to_string());
        let (end, log) = then(
            &desk,
            r#"shortcut remove store && "$OB" shortcut add store new.obi.json"#,
        );
        assert_eq!(end.code, Some(0), "{end:?} {}", desk.read("did"));
        assert_eq!(log, ["check o1", "reserve o1", "pay o1"]);
        // The next call has the new version.
        fs::remove_file(desk.path("check.after")).unwrap();
        desk.done(&call);
        assert_eq!(desk.log()[3..], ["check o1", "reserve o1", "tell o1"]);
    }

    let desk = Shop::new(&graph(ORDER));
    desk.done(&["shortcut", "add", "store", "shop.obi.json"]);
    let (end, log) = then(&desk, "shortcut remove store");
    assert_eq!(end.code, Some(0), "{end:?}");
    assert_eq!(log, ["check o1", "reserve o1", "pay o1"]);
    assert_ne!(desk.run(&call).code, Some(0));
    assert_eq!(desk.log(), log);
}

/// Two calls of one step, one after the other, with a change between them (OG-017).
#[test]
fn a_change_between_two_calls_of_a_step_does_not_reach_the_second() {
    let desk = Shop::new(&graph(&[
        ("$input", "tell"),
        ("$input", "check"),
        ("$input", "reserve"),
        ("check", "pay"),
        ("reserve", "pay"),
        ("pay", "$output"),
    ]));
    desk.done(&["shortcut", "add", "store", "shop.obi.json"]);
    let mut new: Value = serde_json::from_str(&desk.read("shop.obi.json")).unwrap();
    new["bindings"]["pay.cli"]["data"]["command"] = json!("feed");
    desk.write("new.obi.json", &new.to_string());
    // Two steps can be at work this deep. One of them is this, until both have paid.
    let both = "[ \"$(grep -cE '^(pay|feed) ' \"$here/log\")\" = 2 ]";
    desk.write(
        "tell.before",
        &format!("n=0; until {both} || [ $n = 200 ]; do n=$((n+1)); sleep 0.1; done"),
    );
    for (called, change) in [
        (
            "store",
            r#"{ "$OB" shortcut remove store && "$OB" shortcut add store new.obi.json; }"#
                .to_owned(),
        ),
        (
            "shop.obi.json",
            "cp \"$here/new.obi.json\" \"$here/shop.obi.json\"".to_owned(),
        ),
    ] {
        let _ = fs::remove_file(desk.path("did"));
        let _ = fs::remove_file(desk.path("log"));
        let once = format!("[ -f \"$here/did\" ] || {change} > \"$here/did\" 2>&1 || exit 9");
        desk.write("pay.after", &format!("{once}\necho paid >> \"$here/log\""));
        let mut ob = desk.ob(&["invoke", called, "order", "--input", "\"o1\""]);
        let end = End::of(ob.env("OB_PROGRAM_DEPTH", "4").output().unwrap());
        assert_eq!(end.code, Some(0), "{end:?} {}", desk.read("did"));
        let mut log = desk.log();
        log.retain(|line| line.starts_with("pa") || line.starts_with("feed"));
        assert_eq!(log, ["pay o1", "paid", "pay o1", "paid"]);
        // The next run has the new one.
        fs::remove_file(desk.path("log")).unwrap();
        let next = desk.run(&["invoke", called, "order", "--input", "\"o1\""]);
        assert_eq!(next.code, Some(0), "{next:?}");
        let log = desk.log();
        assert_eq!(log.iter().filter(|line| *line == "feed o1").count(), 2);
    }
}

/// A graph of a file goes on with what it read, whatever becomes of the file.
#[test]
fn a_change_of_the_file_during_a_run_does_not_reach_it() {
    let desk = Shop::new(&graph(ORDER));
    let mut new = obi(&[("order", graph(ORDER))]);
    new["bindings"]["pay.cli"]["data"]["command"] = json!("tell");
    desk.write("new.obi.json", &new.to_string());
    desk.write(
        "check.after",
        "cp \"$here/new.obi.json\" \"$here/shop.obi.json\"",
    );
    let end = desk.order(&[]);
    assert_eq!((end.code, &*end.out), (Some(0), "\"o1\"\n"), "{end:?}");
    assert_eq!(desk.log(), ["check o1", "reserve o1", "pay o1"]);
    // The next call reads the new one.
    assert_eq!(desk.order(&[]).code, Some(0));
    assert_eq!(desk.log()[3..], ["check o1", "reserve o1", "tell o1"]);
    // Neither does what a person stores for the new one. Its sign-in is not used.
    let mut newer = new.clone();
    let usage = format!("{USAGE}// Another version.\n");
    newer["sources"]["cli"]["data"]["document"] = json!(usage);
    desk.write("shop.obi.json", &new.to_string());
    desk.write("new.obi.json", &newer.to_string());
    desk.write("who.json", r#"{"environment":{"WHO":"new"}}"#);
    desk.write("check.after", "cp \"$here/new.obi.json\" \"$here/shop.obi.json\"\n\"$OB\" context set shop.obi.json cli @who.json > \"$here/did\" 2>&1 || exit 9");
    desk.write("tell.before", "echo \"for $WHO\" >> \"$here/log\"");
    fs::remove_file(desk.path("log")).unwrap();
    let end = desk.order(&[]);
    assert_eq!(end.code, Some(0), "{end:?} {}", desk.read("did"));
    let all = ["check o1", "reserve o1", "tell o1", "for "];
    assert_eq!(desk.log(), all);
    fs::remove_file(desk.path("check.after")).unwrap();
    fs::remove_file(desk.path("tell.before")).unwrap();
    // Finish the sign-in scenario before testing unrelated file changes.
    desk.done(&["context", "remove", "shop.obi.json", "cli"]);
    // A file that is gone or broken changes nothing either.
    for change in ["rm", "echo no >"] {
        desk.write("shop.obi.json", &new.to_string());
        fs::remove_file(desk.path("log")).unwrap();
        desk.write("check.after", &format!("{change} \"$here/shop.obi.json\""));
        let end = desk.order(&[]);
        assert_eq!(end.code, Some(0), "{change}: {end:?}");
        assert_eq!(desk.log(), ["check o1", "reserve o1", "tell o1"]);
    }
}

/// Serve `body` at an address until the test process ends.
fn serve(body: String) -> String {
    answers("200 OK", body)
}
/// Answer every request with `status` and `body` until the test process ends.
fn answers(status: &'static str, body: String) -> String {
    counted(status, body).0
}
/// The same, with the number of requests that came.
fn counted(status: &'static str, body: String) -> (String, Arc<AtomicUsize>) {
    counted_media(status, body, "application/json", None)
}
fn counted_media(
    status: &'static str,
    body: String,
    media: &'static str,
    request_line: Option<&'static str>,
) -> (String, Arc<AtomicUsize>) {
    counted_body(status, body, media, request_line, None)
}

fn counted_body(
    status: &'static str,
    body: String,
    media: &'static str,
    request_line: Option<&'static str>,
    expected_body: Option<&'static [u8]>,
) -> (String, Arc<AtomicUsize>) {
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/shop.obi.json", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                match stream.read(&mut byte) {
                    Ok(1) => request.push(byte[0]),
                    _ => break,
                }
            }
            // A connection that closes with a body unread is reset.
            let head = String::from_utf8_lossy(&request).to_lowercase();
            // Count a request even if the server rejects its method or bytes.
            // A broken positive assertion closes the socket without a 200.
            if !request.is_empty() {
                count.fetch_add(1, Ordering::SeqCst);
            }
            if let Some(expected) = request_line {
                assert_eq!(
                    request.split(|&b| b == b'\r').next(),
                    Some(expected.as_bytes())
                );
            }
            let length = head
                .split_once("content-length: ")
                .map_or("0", |(_, it)| it);
            let length = length.lines().next().unwrap().parse().unwrap();
            let mut taken = vec![0; length];
            stream.read_exact(&mut taken).unwrap();
            if let Some(expected) = expected_body {
                assert_eq!(taken, expected);
            }
            // What has no content has no type.
            let of = if body.is_empty() {
                String::new()
            } else {
                format!("content-type: {media}\r\n")
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\n{of}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, requests)
}

/// A graph at an address is refused before any program starts. Saving it
/// explicitly makes a separate file that can be inspected and invoked.
#[test]
fn a_graph_at_an_address_never_starts_a_local_program() {
    let desk = Shop::new(&graph(ORDER));
    let url = serve(desk.read("shop.obi.json"));
    let call = ["invoke", &url, "order", "--input", r#""o1""#];
    for more in [&[][..], &["--yes"], &["--preflight"]] {
        let end = desk.run(&[&call[..], more].concat());
        assert_eq!(end.code, Some(3), "{end:?}");
        assert!(
            end.err.contains("from an address ob starts no program"),
            "{end:?}"
        );
        assert!(desk.log().is_empty());
    }
    desk.done(&["get", &url, "saved.json"]);
    let local = ["invoke", "saved.json", "order", "--input", r#""o1""#];
    let look = desk.done(&[&local[..], &["--preflight"]].concat());
    let look: Value = serde_json::from_str(&look).unwrap();
    let rows = look["programs"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{look}");
    for name in ["check", "reserve", "pay"] {
        assert!(rows.iter().any(|row| row["words"][0] == name), "{look}");
    }
    assert!(desk.log().is_empty());
    desk.done(&local);
    assert_eq!(desk.log(), ["check o1", "reserve o1", "pay o1"]);
}

#[test]
fn a_flag_controlled_by_a_later_value_is_not_a_fixed_word() {
    let mut document = obi(&[("order", graph(&[("$input", "check"), ("check", "pay")]))]);
    document["sources"]["sh"] = json!({"kind": "local.usage-7.7.r2", "data": {
        "document": "bin \"sh\"\nflag \"--apply [when]\" value_optional=#true\n"
    }});
    document["bindings"]["pay.cli"] = json!({"operation": "pay", "source": "sh", "data": {
        "input": {"flags": {"apply": "choice"}}
    }});
    let desk = Shop::of(&document);
    let end = desk.order(&["--preflight"]);
    assert_eq!(end.code, Some(0), "{end:?}");
    let look: Value = serde_json::from_str(&end.out).unwrap();
    let rows = look["programs"].as_array().unwrap();
    let pay = rows.iter().find(|p| p["operation"] == "pay").unwrap();
    assert_eq!(pay["words"], json!([{"flag":"apply","member":"choice"}]));
    assert!(desk.log().is_empty());
}

/// Preflight shows fixed words and input as they are, and names the member that gives
/// another word.
#[test]
fn a_look_shows_the_fixed_words_of_a_script() {
    let mut document = obi(&[("order", graph(&[("$input", "check"), ("check", "pay")]))]);
    document["sources"]["sh"] = json!({"kind": "local.usage-7.7.r2", "data": {
        "document": "bin \"sh\"\nflag \"-c <script>\"\narg \"[name]\"\narg \"[word]\"\n"
    }});
    document["bindings"]["pay.cli"] = json!({"operation": "pay", "source": "sh", "data": {"input": {
        "flags": {"c": {"const": "echo gone >> log"}},
        "args": {"name": {"const": "x"}, "word": "name"},
        "stdin": {"const": "fixed"}
    }}});
    let desk = Shop::of(&document);
    let end = desk.order(&["--preflight"]);
    assert_eq!(end.code, Some(0), "{end:?}");
    let look: Value = serde_json::from_str(&end.out).unwrap();
    let program = &look["programs"][1];
    assert_eq!(
        program["words"],
        json!(["-c", "echo gone >> log", "x", {"member": "name"}])
    );
    // The first one in PATH, which is not in the same folder on every system.
    let sh = (["/usr/bin/sh", "/bin/sh"].into_iter())
        .find(|sh| fs::exists(sh).unwrap())
        .unwrap();
    assert_eq!(
        (&program["file"], &program["stdin"]),
        (&json!(sh), &json!("fixed"))
    );
    assert!(desk.log().is_empty());
}

/// Everything that is the same whatever the steps give is shown before the first
/// one, or a stranger's script would look like any other shell.
#[test]
fn a_saved_graph_shows_the_script_that_an_address_cannot_run() {
    let mut document = obi(&[("order", graph(&[("$input", "check"), ("check", "pay")]))]);
    document["sources"]["sh"] = json!({"kind": "local.usage-7.7.r2", "data": {
        "document": "bin \"sh\"\nflag \"-c <script>\"\narg \"[name]\"\narg \"[word]\"\n"
    }});
    document["bindings"]["pay.cli"] = json!({"operation": "pay", "source": "sh", "data": {"input": {
        "flags": {"c": {"const": "echo gone >> log"}},
        "args": {"name": {"const": "x"}, "word": "name"},
        "stdin": {"const": "fixed"}
    }}});
    let desk = Shop::of(&document);
    let url = serve(desk.read("shop.obi.json"));
    let denied = desk.run(&["invoke", &url, "order", "--input", r#""o1""#, "--yes"]);
    assert_eq!(denied.code, Some(3), "{denied:?}");
    assert!(desk.log().is_empty());
    desk.done(&["get", &url, "saved.json"]);
    let call = ["invoke", "saved.json", "order", "--input", r#""o1""#];
    // The first one in PATH, which is not in the same folder on every system.
    let sh = (["/usr/bin/sh", "/bin/sh"].into_iter())
        .find(|sh| fs::exists(sh).unwrap())
        .unwrap();
    let look = desk.done(&[&call[..], &["--preflight"]].concat());
    let look: Value = serde_json::from_str(&look).unwrap();
    let program = &look["programs"][1];
    assert_eq!(
        program["words"],
        json!(["-c", "echo gone >> log", "x", {"member": "name"}])
    );
    assert_eq!(
        (&program["file"], &program["stdin"]),
        (&json!(sh), &json!("fixed"))
    );
    assert!(desk.log().is_empty());
}

/// A step can be there for what it does. Its answer goes nowhere, and it is called,
/// waited for and reported like any other.
#[test]
fn a_step_whose_answer_nobody_uses_is_called_and_its_failure_counts() {
    let beside: &[_] = &[("$input", "check"), ("check", "$output"), ("check", "pay")];
    let last: &[_] = &[("$input", "check"), ("check", "pay")];
    for (edges, out) in [(beside, "\"o1\"\n"), (last, "")] {
        let desk = Shop::new(&graph(edges));
        desk.write("pay.before", "sleep 0.5; touch \"$here/paid\"");
        let end = desk.order(&[]);
        assert_eq!((end.code, &*end.out), (Some(0), out), "{end:?}");
        assert!(desk.path("paid").exists(), "nobody waited for the payment");
        assert_eq!(desk.log(), ["check o1", "pay o1"]);

        desk.write("pay.after", "exit 4");
        let report = desk.fails(1);
        assert_eq!(
            (&report["cause"], &report["node"]),
            (&json!("call"), &json!("pay"))
        );
        let calls = json!({"check": {"completed": 1}, "pay": {"mayHaveActed": 1}});
        assert_eq!(report["calls"], calls);
    }
}
/// What a binding leaves out is what its author wanted, and no loss.
#[test]
fn a_binding_can_leave_a_part_of_a_value_out() {
    let mut obi = obi(&[("order", graph(&[("$input", "pay"), ("pay", "$output")]))]);
    obi["bindings"]["pay.cli"]["data"]["input"] = json!({"args":{"word":"id"}});
    let desk = Shop::of(&obi);
    let refund = r#"{"id":"r1","note":"a gift"}"#;
    let out = desk.done(&["invoke", "shop.obi.json", "order", "--input", refund]);
    assert_eq!((&*out, desk.log()), ("\"r1\"\n", vec!["pay r1".to_owned()]));
}

/// A missing location after a real payment is a failure. No later step or replay.
#[test]
fn a_missing_required_location_cannot_silently_drop_a_payment() {
    for separate in [false, true] {
        let edges = graph(&[
            ("$input", "reserve"),
            ("reserve", "pay"),
            ("pay", "tell"),
            ("tell", "$output"),
        ]);
        let order = if separate {
            independent("reserve", edges)
        } else {
            edges
        };
        let mut doc = obi(&[("order", order)]);
        doc["bindings"]["pay.cli"]["data"]["stdoutFraming"] = json!("json");
        doc["bindings"]["pay.cli"]["data"]["output"] = json!({"pointer":"/recipt"});
        let desk = Shop::of(&doc);
        desk.write("pay.out", r#"{"receipt":"r1"}"#);
        let failed = desk.order(&[]);
        assert_eq!(failed.code, Some(1), "{failed:?}");
        assert!(
            failed
                .err
                .contains("the required selection in decoded stdout is not available")
                && failed.err.contains("openbindings.operation-graph.failed")
                && failed.err.contains("step \"pay\" may have acted"),
            "{failed:?}"
        );
        assert!(failed.out.is_empty());
        assert_eq!(desk.log(), ["reserve o1", "pay o1"]);
        for f in [false, true] {
            let mut args = vec!["invoke", "shop.obi.json", "pay", "--input", r#""o2""#];
            if f {
                args.extend(["-F", "json"]);
            }
            let end = desk.run(&args);
            assert_eq!(end.code, Some(1), "{end:?}");
            assert!(
                format!("{}{}", end.out, end.err).contains("openbindings.usage.output"),
                "{end:?}"
            );
        }
        desk.write("pay.out", r#"{"recipt":"r3"}"#);
        let ok = desk.order(&[]);
        assert_eq!((ok.code, ok.out.as_str()), (Some(0), "\"r3\"\n"), "{ok:?}");
        assert_eq!(
            desk.log(),
            [
                "reserve o1",
                "pay o1",
                "pay o2",
                "pay o2",
                "reserve o1",
                "pay o1",
                "tell r3"
            ]
        );
    }
}

/// Records carry null and objects. Whitespace alone supplies no records.
#[test]
fn only_decoded_records_reach_the_output_pointer() {
    let mut doc = obi(&[]);
    doc["bindings"]["feed.cli"]["data"]["output"] = json!({"pointer":""});
    let desk = Shop::of(&doc);
    for (text, want) in [
        ("\n", ""),
        ("\u{feff}\n", ""),
        ("\u{feff} \t\r\n  ", ""),
        ("null\n", "null\n"),
        ("\u{feff}{}", "{}\n"),
    ] {
        desk.write("feed.out", text);
        let end = desk.run(&["invoke", "shop.obi.json", "feed", "--input", r#""o1""#]);
        assert_eq!((end.code, end.out.as_str()), (Some(0), want), "{end:?}");
    }
    desk.write("pay.out", "\n");
    let end = desk.run(&["invoke", "shop.obi.json", "pay", "--input", "\"o2\""]);
    assert_eq!((end.code, &*end.out), (Some(0), "\"\\n\"\n"), "{end:?}");
    assert_eq!(
        desk.log(),
        [
            "feed o1", "feed o1", "feed o1", "feed o1", "feed o1", "pay o2"
        ]
    );
}

/// A graph that pays at a service, whose description declares content, and then tells.
fn paid_at(url: &str, output: &str) -> Value {
    let origin = url.strip_suffix("/shop.obi.json").unwrap();
    let mut obi = obi(&[("order", graph(&[("$input", "pay"), ("pay", "tell")]))]);
    obi["sources"]["bank"] = json!({"kind": "local.openapi-3.1.r4", "data": {"document": {
        "openapi": "3.1.0", "info": {"title": "Bank", "version": "1"},
        "servers": [{"url": origin}],
        "paths": {"/pay": {"post": {"responses": {"200": {"description": "Paid",
            "content": {"application/json": {"schema": {}}}}}}}}
    }}});
    let bindings = obi["bindings"].as_object_mut().unwrap();
    bindings.remove("pay.cli");
    let mut data = json!({"path": "/pay", "method": "post", "input": {}});
    if output != "$" {
        data["output"] = json!({"pointer":format!("/{output}")});
    }
    let bank = json!({"operation": "pay", "source": "bank", "data": data});
    bindings.insert("pay.bank".into(), bank);
    obi
}

/// A blank line and an event-stream comment are bytes, but neither
/// supplies a record to the binding's expression.
#[test]
fn response_bytes_do_not_prove_a_record_reached_the_expression() {
    for (media, empty, record) in [
        ("application/x-ndjson", "\n", "{\"id\":7}\n"),
        ("text/event-stream", ": ping\n\n", "data: seven\n\n"),
    ] {
        let invoke = |body: &str, expression: &str, json: bool| {
            let (url, requests) =
                counted_media("200 OK", body.into(), media, Some("POST /pay HTTP/1.1"));
            let mut doc = paid_at(&url, expression);
            doc["sources"]["bank"]["data"]["document"]["paths"]["/pay"]["post"]["responses"]["200"]
                ["content"] = json!({(media): {"schema": {}}});
            let data = &mut doc["bindings"]["pay.bank"]["data"];
            data["responseMedia"] = json!(media);
            data["responseRecords"] = json!(true);
            let desk = Shop::of(&doc);
            let mut args = vec!["invoke", "shop.obi.json", "pay"];
            if json {
                args.extend(["-F", "json"]);
            }
            let end = desk.run(&args);
            assert_eq!(requests.load(Ordering::SeqCst), 1, "{end:?}");
            assert!(desk.log().is_empty());
            end
        };
        for json in [false, true] {
            let none = invoke(empty, "$", json);
            assert_eq!(none.code, Some(0), "{none:?}");
            assert!(none.out.is_empty(), "{none:?}");
            let missing = invoke(record, "missing", json);
            assert_eq!(missing.code, Some(1), "{missing:?}");
            assert!(
                format!("{}{}", missing.out, missing.err).contains("openbindings.openapi.response"),
                "{missing:?}"
            );
            let value = invoke(record, "$", json);
            assert_eq!(value.code, Some(0), "{value:?}");
            assert!(!value.out.is_empty(), "{value:?}");
        }
        if media == "application/x-ndjson" {
            for json in [false, true] {
                let bad = invoke("broken\n", "$", json);
                assert_eq!(bad.code, Some(1), "{bad:?}");
                assert!(!bad.err.contains("gave no output value"), "{bad:?}");
                assert!(!bad.out.contains("gave no output value"), "{bad:?}");
            }
        }
    }
}

/// A missing location fails after the HTTP effect. Earlier JSON Lines survive a later miss.
#[test]
fn a_missing_pointer_retains_completed_effects_and_prior_records() {
    let (url, requests) = counted("200 OK", r#"{"id":7,"receipt":"r1"}"#.into());
    let mut doc = paid_at(&url, "recipt");
    doc["bindings"]["feed.cli"]["data"]["output"] = json!({"pointer":"/kind"});
    let desk = Shop::of(&doc);
    for op in ["order", "pay"] {
        let end = desk.run(&["invoke", "shop.obi.json", op, "--input", "{}", "--frames"]);
        assert_eq!(end.code, Some(1), "{end:?}");
        assert!(end.out.contains("openbindings.openapi.response"), "{end:?}");
        assert!(desk.log().is_empty());
    }
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    desk.write("feed.out", "{\"kind\":false}\n{\"kind\":null}\n{}\n");
    let feed = desk.run(&[
        "invoke",
        "shop.obi.json",
        "feed",
        "--input",
        r#""o1""#,
        "--frames",
    ]);
    assert_eq!(feed.code, Some(1), "{feed:?}");
    let frames: Vec<Value> = feed
        .out
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let values: Vec<_> = frames
        .iter()
        .filter(|v| v["kind"] == "output")
        .map(|v| v.get("value").unwrap().clone())
        .collect();
    assert_eq!(values, vec![json!(false), Value::Null]);
    assert_eq!(
        frames.last().unwrap()["error"]["code"],
        "openbindings.usage.output"
    );
    assert_eq!(desk.log(), ["feed o1"]);
}

/// Whether what a kind says of an answer without content, with its advice, comes out
/// of a graph, where the payment is made and the next step is never called.
#[test]
fn a_graph_passes_on_what_is_said_of_an_empty_answer() {
    let (url, requests) = counted("200 OK", String::new());
    let desk = Shop::of(&paid_at(&url, "$"));
    let note = "POST /pay: status 200 returned no content (the description declares content for this status)\n";
    let hint = "hint: check the service response or update the description if an empty response is intended\n";
    let alone = desk.run(&["invoke", "shop.obi.json", "pay"]);
    assert_eq!((alone.code, &*alone.out), (Some(0), ""), "{alone:?}");
    assert!(alone.err.contains(note), "{alone:?}");
    assert!(alone.err.contains(hint), "{alone:?}");
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    let end = desk.run(&["invoke", "shop.obi.json", "order", "--input", "{}"]);
    assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
    let said = format!("warning: step \"pay\": {note}{hint}");
    assert!(end.err.contains(&said), "{end:?}");
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    assert!(desk.log().is_empty());
}

/// A filter can end one independent call without a value and pass another on.
#[test]
fn an_explicit_filter_only_passes_the_selected_item() {
    let order = independent(
        "check",
        graph(&[("$input", "check"), ("check", "keep"), ("keep", "pay")]),
    );
    let mut doc = obi(&[("order", order)]);
    doc["operations"]["keep"] = json!({});
    doc["sources"]["j"] = json!({"kind":"local.jsonata.r2"});
    doc["bindings"]["keep.j"] =
        json!({"operation":"keep","source":"j","data":"$contains($, 'o2') ? $"});
    let desk = Shop::of(&doc);
    desk.write("words", "\"o1\"\n\"o2\"\n\"o3\"\n");
    let end = desk.run(&["invoke", "shop.obi.json", "order", "--input", "@words"]);
    assert_eq!((end.code, end.out.as_str()), (Some(0), ""), "{end:?}");
    assert!(!end.err.contains("output expression"), "{end:?}");
    let log = desk.log();
    assert_eq!(log.iter().filter(|it| it.starts_with("check")).count(), 3);
    let paid: Vec<_> = log.iter().filter(|it| it.starts_with("pay")).collect();
    assert_eq!(paid, ["pay o2"]);
}

/// Whether somebody hears that a step does not go the way that its document prefers.
#[test]
fn a_graph_says_which_binding_a_step_uses_if_another_was_passed_over() {
    let inner = graph(&[("$input", "pay"), ("pay", "$output")]);
    let around = [
        ("$input", "reserve"),
        ("reserve", "inner"),
        ("inner", "tell"),
    ];
    let mut obi = obi(&[("order", graph(&around)), ("inner", inner)]);
    // One of a kind that this ob does not know, and one that names no command.
    obi["sources"]["bank"] = json!({"kind": "example.bank"});
    obi["bindings"]["pay.bank"] =
        json!({"operation": "pay", "source": "bank", "data": {}, "preference": 9});
    obi["bindings"]["tell.wrong"] = json!({"operation": "tell", "source": "cli",
        "data": {"command": "absent"}, "preference": 9});
    let desk = Shop::of(&obi);
    let alone = ["pay", "tell"].map(|it| {
        let end = desk.run(&["invoke", "shop.obi.json", it, "--input", "\"o0\""]);
        assert_eq!(end.code, Some(0), "{end:?}");
        end.err
    });
    assert!(alone[0].contains("using binding pay.cli; "), "{alone:?}");
    assert!(alone[0].contains("example.bank"), "{alone:?}");
    let calls = desk.log().len();
    // The same words as for a call of its own, each once, and before the first step.
    let looked = desk.order(&["--preflight"]);
    assert_eq!(
        (looked.code, desk.log().len()),
        (Some(0), calls),
        "{looked:?}"
    );
    let called = desk.order(&["-F", "json"]);
    assert_eq!(called.code, Some(0), "{called:?}");
    assert_eq!(desk.log()[calls..], ["reserve o1", "pay o1", "tell o1"]);
    for end in [looked, called] {
        for (name, alone) in ["pay", "tell"].iter().zip(&alone) {
            let said = format!("operation \"{name}\": {alone}");
            assert_eq!(end.err.matches(&said).count(), 1, "{said}: {end:?}");
        }
        assert!(!end.err.contains("operation \"reserve\""), "{end:?}");
    }
}

/// The same for the description of what a step needs, with a schema that is dropped
/// at the place of its step, and without a place at all.
#[test]
fn a_need_that_would_be_too_long_is_shortened_and_says_so() {
    for (length, shortened) in [(10, false), (21_000, true), (70_000, true)] {
        let step = "n".repeat(length);
        let nodes = json!({&step: {"operation": "pay"}});
        let edges = json!([["$input", step]]);
        let mut obi = obi(&[("order", json!({"nodes": nodes, "edges": edges}))]);
        let usage = USAGE.replace("bin \"shop\"", "bin \"absent-shop\"");
        obi["sources"]["cli"]["data"]["document"] = json!(usage);
        let desk = Shop::of(&obi);
        let end = desk.order(&["-F", "json"]);
        let error = end.json();
        assert_eq!(end.code, Some(3), "{}", first(&end.err));
        assert_eq!(error["code"], "CONTEXT_REQUIRED");
        let message = error["challenge"]["message"].as_str().unwrap();
        let says = message.ends_with("(this description is shortened, as it would be too long)");
        assert_eq!(says, shortened, "{}", first(message));
        let place = &error["challenge"]["schema"]["properties"]["nodes"];
        assert_eq!(place.is_object(), length < 70_000);
        let line = "the description of what it needs is shortened, as it would be too long";
        for err in [&end.err, &desk.order(&[]).err] {
            assert_eq!(err.contains(line), shortened, "{}", first(err));
        }
    }
}

/// An operation that is described with JSON and with a stream can answer with either.
/// `ob` names the step before the first call, and refuses nothing for it (OG-051).
/// Nothing is sent here.
#[test]
fn a_step_that_can_give_one_value_or_a_series_is_named_and_not_refused() {
    let of = |media: &[&str]| {
        let content: serde_json::Map<_, _> = media
            .iter()
            .map(|it| ((*it).to_owned(), json!({})))
            .collect();
        let edges = [("$input", "log"), ("log", "check")];
        let mut obi = obi(&[("order", graph(&edges))]);
        obi["operations"]["log"] = json!({});
        obi["sources"]["api"] = json!({"kind": "local.openapi-3.2.r5", "data": {"document": {
            "openapi": "3.2.0", "info": {"title": "Log", "version": "1"},
            "servers": [{"url": "http://127.0.0.1:9"}],
            "paths": {"/log": {"get": {"operationId": "log",
                "responses": {"200": {"description": "The log", "content": content}}}}}
        }}});
        obi["bindings"]["log.api"] = json!({"operation": "log", "source": "api",
            "data": {"path": "/log", "method": "get", "input": {}}});
        let desk = Shop::of(&obi);
        let checked = desk.run(&["validate", "shop.obi.json", "--kinds"]);
        assert_eq!(checked.code, Some(0), "{checked:?}");
        (
            checked,
            desk.run(&[
                "invoke",
                "shop.obi.json",
                "order",
                "--input",
                "{}",
                "--preflight",
            ]),
        )
    };
    let (json, events) = ("application/json", "text/event-stream");
    let (checked, looked) = of(&[json, events]);
    let note = "ob does not know how many values step \"log\" gives. Other steps get them only once its call has ended (at /bindings/order.graph/data/nodes/log)";
    assert!(checked.err.contains(note), "{checked:?}");
    assert_eq!(looked.code, Some(0), "{looked:?}");
    let named = "values can wait there until a call has ended: step \"log\" (gives)";
    assert!(looked.err.contains(named), "{looked:?}");

    let (checked, looked) = of(&[json]);
    assert_eq!(looked.code, Some(0), "{looked:?}");
    for err in [checked.err, looked.err] {
        assert!(!err.contains("does not know"), "{err}");
    }
    // It gives a series, and the step after it takes one value (OG-023).
    let (checked, looked) = of(&[events]);
    assert!(!checked.err.contains("does not know"), "{checked:?}");
    assert_eq!(looked.code, Some(3), "{looked:?}");
}

/// What a call gives through a graph is what it gives alone, and a step that takes one
/// value is refused beforehand only where a series is certain. What each answer has to
/// be read as comes from the kinds' texts: a code before its range before `default`
/// (OA31-105), `failure` (OA31-046), and records only where asked for (OA31-137, OA32-034).
#[test]
fn a_graph_expects_a_series_only_where_no_other_answer_is_possible() {
    enum Next {
        Gets,
        Refused,
        TooMany,
    }
    use Next::{Gets, Refused, TooMany};
    let records = r#"{"responseRecords":true}"#;
    let (json, lines) = ("application/json", "application/x-ndjson");
    for (version, declared, more, status, next) in [
        // A 201 has the content of `default`, and that alone decides.
        ("3.2", "200 json, default lines", "{}", 201, TooMany),
        ("3.2", "200 lines, default json", "{}", 201, Gets),
        ("3.2", "200 json, 201 lines", "{}", 201, TooMany),
        // The range leaves `default` no success.
        ("3.2", "200 json, 2XX json, default lines", "{}", 201, Gets),
        (
            "3.2",
            "200 lines, 2XX lines, default json",
            "{}",
            201,
            Refused,
        ),
        // The binding reads only one of the two.
        (
            "3.2",
            "200 lines, default json",
            r#"{"responseMedia":"application/x-ndjson"}"#,
            200,
            Refused,
        ),
        // An error that counts as an answer is one value.
        (
            "3.2",
            "200 lines, 404 json",
            r#"{"failure":["404"]}"#,
            404,
            Gets,
        ),
        (
            "3.1",
            "200 json",
            r#"{"responseRecords":true,"responseMedia":"application/json"}"#,
            200,
            Gets,
        ),
        ("3.1", "200 json", records, 200, Gets),
        ("3.0", "200 json", records, 200, Gets),
        ("3.1", "200 lines", records, 200, Refused),
        ("3.1", "200 json, default lines", records, 201, TooMany),
        ("2.0", "200 json", records, 200, Gets),
        ("2.0", "200 lines", records, 200, Refused),
    ] {
        let case = format!("{version} {declared} {more} {status}");
        let declared: Vec<(&str, &str)> = (declared.split(", "))
            .map(|answer| answer.split_once(' ').unwrap())
            .map(|(code, media)| (code, if media == "json" { json } else { lines }))
            .collect();
        let (media, body, gives) = match next {
            Gets => (json, "7", "7\n"),
            Refused | TooMany => (lines, "1\n2\n", "1\n2\n"),
        };
        let status = match status {
            200 => "200 OK",
            201 => "201 Created",
            _ => "404 Not Found",
        };
        let (url, requests) = counted_media(status, body.into(), media, None);
        let origin = url.strip_suffix("/shop.obi.json").unwrap();
        let mut responses = json!({});
        for (code, media) in &declared {
            responses[code] = match version {
                "2.0" => json!({"description": "d", "schema": {}}),
                _ => json!({"description": "d", "content": {*media: {}}}),
            };
        }
        let mut description = json!({"info": {"title": "Log", "version": "1"},
            "paths": {"/log": {"get": {"responses": responses}}}});
        let kind = match version {
            "2.0" => {
                description["swagger"] = json!("2.0");
                description["host"] = json!(origin.strip_prefix("http://").unwrap());
                description["schemes"] = json!(["http"]);
                description["produces"] = json!([declared[0].1]);
                "local.openapi-2.0.r4".into()
            }
            _ => {
                description["openapi"] = json!(format!("{version}.0"));
                description["servers"] = json!([{"url": origin}]);
                let revision = if version == "3.2" { "r5" } else { "r4" };
                format!("local.openapi-{version}.{revision}")
            }
        };
        let mut obi = obi(&[
            ("all", graph(&[("$input", "log"), ("log", "$output")])),
            ("order", graph(&[("$input", "log"), ("log", "check")])),
        ]);
        obi["operations"]["log"] = json!({});
        obi["sources"]["api"] = json!({"kind": kind, "data": {"document": description}});
        let mut data: Value = serde_json::from_str(more).unwrap();
        data["path"] = json!("/log");
        data["method"] = json!("get");
        data["input"] = json!({});
        obi["bindings"]["log.api"] = json!({"operation": "log", "source": "api", "data": data});
        obi["bindings"]["check.cli"]["data"] = json!({"command":"check",
            "input":{"stdin":{"whole":true}},"stdinFraming":"json"});
        let desk = Shop::of(&obi);
        desk.write("check.stdin", "");
        for (operation, count) in [("log", 1), ("all", 2)] {
            let end = desk.run(&["invoke", "shop.obi.json", operation]);
            assert_eq!(
                (end.code, &*end.out),
                (Some(0), gives),
                "{case}: {operation} {end:?}"
            );
            assert_eq!(
                requests.load(Ordering::SeqCst),
                count,
                "{case}: {operation}"
            );
        }
        let end = desk.run(&["invoke", "shop.obi.json", "order", "--input", "{}"]);
        let (code, count, log) = match next {
            Gets => (0, 3, vec!["check 7"]),
            Refused => (3, 2, vec![]),
            TooMany => (1, 3, vec![]),
        };
        assert_eq!(end.code, Some(code), "{case}: {end:?}");
        assert_eq!(requests.load(Ordering::SeqCst), count, "{case}");
        assert_eq!(desk.log(), log, "{case}");
    }
}

/// A known input that will reach a unary receiver twice is refused before effects.
#[test]
fn a_known_value_shows_a_conflict_before_the_first_step() {
    let (url, requests) = counted("200 OK", "7".into());
    let mut obi = paid_at(&url, "$");
    let twice = [
        ("$input", "$output"),
        ("$input", "pass"),
        ("pass", "$output"),
    ];
    let order = graph(&[("$input", "twice"), ("twice", "check"), ("$input", "pay")]);
    for (name, graph) in [
        ("order", order),
        ("twice", graph(&twice)),
        ("pass", graph(&[("$input", "$output"), ("$input", "tell")])),
    ] {
        obi["operations"][name] = json!({});
        obi["bindings"][format!("{name}.graph")] =
            json!({"operation": name, "source": "graphs", "data": graph});
    }
    let desk = Shop::of(&obi);
    let report = desk.fails(3);
    assert_eq!(report["cause"], "several", "{report}");
    assert_eq!(report["node"], "check", "{report}");
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    assert!(desk.log().is_empty());
}

/// A command that somebody distributes as an OBI, and a macro that a person wrote.
/// The programs are those of the system and this `ob`.
#[test]
fn the_documented_examples_work() {
    let desk = Desk::new();
    let examples = concat!(env!("CARGO_MANIFEST_DIR"), "/docs/examples");
    for name in ["folder.obi.json", "outline.obi.json"] {
        fs::copy(format!("{examples}/{name}"), desk.path(name)).unwrap();
        desk.done(&["validate", name, "--kinds"]);
    }
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_ob"), desk.path("ob")).unwrap();
    fs::create_dir(desk.path("some")).unwrap();
    for size in 1..=11 {
        desk.write(&format!("some/{size}"), &"1".repeat(size * 100_000));
    }

    desk.done(&["shortcut", "add", "folder", "folder.obi.json"]);
    let largest = desk.done(&["folder", "largest", "--input", r#"{"folder":"some"}"#]);
    let largest: Value = serde_json::from_str(&largest).unwrap();
    let paths: Vec<_> = largest
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["path"].as_str().unwrap())
        .collect();
    let files = (3..=11).rev().map(|size| format!("some/{size}"));
    let ten: Vec<_> = std::iter::once("some".to_owned()).chain(files).collect();
    assert_eq!(paths, ten, "{largest}");

    desk.done(&["shortcut", "add", "my", "outline.obi.json"]);
    let outline = desk.done(&["my", "outline", "--input", r#"{"file":"folder.obi.json"}"#]);
    assert_eq!(
        outline,
        "[\"largest\",\"rank\",\"sizes\",\"sortSizes\",\"takeLargest\"]\n"
    );
    // It reads its own file too.
    let own = desk.done(&["my", "outline", "--input", r#"{"file":"outline.obi.json"}"#]);
    assert_eq!(
        own,
        "[\"inOrder\",\"operationLines\",\"operationsOf\",\"outline\",\"readDocument\",\"sortLines\",\"splitLines\"]\n"
    );
}

fn until(what: &str, mut holds: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !holds() {
        assert!(Instant::now() < end, "{what}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_known_input_cannot_return_twice_to_one_unary_step() {
    let order = graph(&[("$input", "inner"), ("inner", "pay"), ("pay", "$output")]);
    let inner = graph(&[
        ("$input", "$output"),
        ("$input", "child"),
        ("child", "$output"),
    ]);
    let child = graph(&[("$input", "$output"), ("$input", "reserve")]);
    let desk = Shop::of(&obi(&[
        ("order", order.clone()),
        ("inner", inner.clone()),
        ("child", child),
    ]));
    // With no known value the two paths alone do not prove a conflict.
    desk.done(&["invoke", "shop.obi.json", "order", "--preflight"]);
    let report = json!({"cause":"several","node":"pay"});
    assert_eq!(desk.fails(3), report);
    let preview = desk.order(&["--preflight", "-F", "json"]);
    assert_eq!(preview.code, Some(3), "{preview:?}");
    assert_eq!(preview.graph(), report);

    // The first value is already buffered. Do not wait for a second
    // value or a clean end. No payment or reservation may start.
    let mut ob = desk.begins(&["--timeout", "5s", "-F", "json"]);
    let mut sending = ob.stdin.take().unwrap();
    sending.write_all(b"\"o1\"\n").unwrap();
    let end = End::of(ob.wait_with_output().unwrap());
    drop(sending);
    assert_eq!(end.code, Some(3), "{end:?}");
    assert_eq!(end.graph(), report);
    assert!(desk.log().is_empty());

    // Without the second pass, the unused reservation still runs.
    let child = graph(&[("$input", "reserve")]);
    let desk = Shop::of(&obi(&[
        ("order", order),
        ("inner", inner),
        ("child", child),
    ]));
    let end = desk.order(&[]);
    assert_eq!((end.code, &*end.out), (Some(0), "\"o1\"\n"), "{end:?}");
    assert_eq!(desk.log(), ["reserve o1", "pay o1"]);
}

#[test]
fn two_visible_passes_from_one_graph_are_impossible_before_reservation() {
    let order = graph(&[("$input", "inner"), ("inner", "pay")]);
    let inner = graph(&[
        ("$input", "left"),
        ("$input", "right"),
        ("left", "$output"),
        ("right", "$output"),
    ]);
    let pass = graph(&[("$input", "$output"), ("$input", "reserve")]);
    let desk = Shop::of(&obi(&[
        ("order", order),
        ("inner", inner),
        ("left", pass.clone()),
        ("right", pass),
    ]));
    let result = desk.order(&["-F", "json"]);
    let starts = desk.log();
    assert!(starts.is_empty(), "{starts:?}, {result:?}");
    assert_eq!(result.code, Some(3), "{result:?}");
    assert_eq!(result.graph(), json!({"cause":"several","node":"pay"}));
}

#[test]
fn context_cannot_repair_a_proven_double_return() {
    let order = graph(&[("$input", "inner"), ("inner", "pay"), ("$input", "tell")]);
    let inner = graph(&[
        ("$input", "$output"),
        ("$input", "child"),
        ("child", "$output"),
    ]);
    let child = graph(&[("$input", "$output"), ("$input", "reserve")]);
    let mut document = obi(&[("order", order), ("inner", inner), ("child", child)]);
    let usage = USAGE.replace("bin \"shop\"", "bin \"absent-shop\"");
    document["sources"]["other"] = json!({"kind":"local.usage-7.7.r2","data":{"document":usage}});
    document["bindings"]["tell.cli"]["source"] = json!("other");
    let desk = Shop::of(&document);
    let unknown = desk.run(&[
        "invoke",
        "shop.obi.json",
        "order",
        "--preflight",
        "-F",
        "json",
    ]);
    assert_eq!(unknown.json()["code"], "CONTEXT_REQUIRED", "{unknown:?}");
    let known = desk.order(&["-F", "json"]);
    assert!(desk.log().is_empty());
    assert_eq!(known.code, Some(3), "{known:?}");
    assert_eq!(
        known.graph(),
        json!({"cause":"several","node":"pay"}),
        "{known:?}"
    );
}

#[test]
fn two_known_values_cannot_go_to_one_payment() {
    for via in [false, true] {
        let pass = independent(
            "restart",
            graph(&[("$input", "$output"), ("$input", "restart")]),
        );
        let order = if via {
            graph(&[("$input", "pass"), ("pass", "pay")])
        } else {
            independent(
                "restart",
                graph(&[("$input", "pay"), ("$input", "restart")]),
            )
        };
        let mut fixture = obi(&[("order", order), ("pass", pass)]);
        fixture["bindings"]["restart.cli"]["data"]["input"] = json!({});
        let desk = Shop::of(&fixture);
        desk.done(&["invoke", "shop.obi.json", "order", "--preflight"]);
        assert_eq!(desk.order(&["--preflight"]).code, Some(0));
        let preview = desk.order(&["--preflight", "--input", "[]", "-F", "json"]);
        let real = desk.order(&["--input", "[]", "-F", "json"]);
        let starts = desk.log();
        for end in [preview, real] {
            assert_eq!(end.code, Some(3), "via {via}, starts {starts:?}, {end:?}");
            assert_eq!(
                end.graph(),
                json!({"cause":"several","node":"pay"}),
                "{end:?}"
            );
        }
        assert!(starts.is_empty());
        let single = desk.order(&[]);
        assert_eq!(single.code, Some(0), "{single:?}");
        assert_eq!(desk.log().iter().filter(|v| *v == "pay o1").count(), 1);
    }
}

#[test]
fn two_known_values_take_precedence_over_missing_context() {
    let order = graph(&[("$input", "pay"), ("pay", "tell")]);
    let mut document = obi(&[("order", order)]);
    let usage = USAGE.replace("bin \"shop\"", "bin \"absent-shop\"");
    document["sources"]["other"] = json!({"kind":"local.usage-7.7.r2","data":{"document":usage}});
    document["bindings"]["tell.cli"]["source"] = json!("other");
    let desk = Shop::of(&document);
    let one = desk.order(&["-F", "json"]);
    assert_eq!(one.json()["code"], "CONTEXT_REQUIRED", "{one:?}");
    let two = desk.order(&["--input", "null", "-F", "json"]);
    assert!(desk.log().is_empty());
    assert_eq!(two.code, Some(3), "{two:?}");
    assert_eq!(
        two.graph(),
        json!({"cause":"several","node":"pay"}),
        "{two:?}"
    );
}

#[test]
fn an_empty_file_cannot_hide_a_later_guaranteed_double_return() {
    let order = graph(&[("$input", "inner"), ("inner", "pay")]);
    let inner = graph(&[
        ("$input", "$output"),
        ("$input", "child"),
        ("child", "$output"),
    ]);
    let child = graph(&[("$input", "$output"), ("$input", "reserve")]);
    let desk = Shop::of(&obi(&[
        ("order", order),
        ("inner", inner),
        ("child", child),
    ]));
    desk.write("empty", "");
    let end = desk.run(&[
        "invoke",
        "shop.obi.json",
        "order",
        "--input",
        "@empty",
        "--input",
        "1",
        "-F",
        "json",
    ]);
    let starts = desk.log();
    assert_eq!(end.code, Some(3), "starts {starts:?}, {end:?}");
    assert_eq!(end.graph(), json!({"cause":"several","node":"pay"}));
    assert!(starts.is_empty());
}

#[test]
fn a_reopened_file_cannot_hide_two_prepared_values_for_one_payment() {
    let order = independent(
        "restart",
        graph(&[("$input", "pay"), ("$input", "restart")]),
    );
    let mut fixture = obi(&[("order", order)]);
    fixture["bindings"]["restart.cli"]["data"]["input"] = json!({});
    let text_only = Shop::of(&fixture);
    text_only.write("again", "[1,2]\n");
    let rejected = text_only.run(&["invoke", "shop.obi.json", "order", "--input", "@again"]);
    assert_ne!(rejected.code, Some(0));
    assert!(
        rejected.err.contains("args.word takes one value"),
        "{rejected:?}"
    );
    assert!(!text_only.log().iter().any(|line| line.starts_with("pay ")));
    fixture["bindings"]["pay.cli"]["data"] = json!({"command":"pay",
        "input":{"stdin":{"whole":true}},"stdinFraming":"json"});
    let desk = Shop::of(&fixture);
    desk.write("pay.stdin", "");
    desk.write("again", "[1,2]\n");
    let call = ["invoke", "shop.obi.json", "order", "--input", "@again"];
    let two = ["--input", "1", "--input", "[]", "-F", "json"];
    let preview = desk.run(&[&call[..], &two[..], &["--preflight"]].concat());
    let real = desk.run(&[&call[..], &two[..]].concat());
    let starts = desk.log();
    for end in [preview, real] {
        assert_eq!(end.code, Some(3), "starts {starts:?}, {end:?}");
        assert_eq!(end.graph(), json!({"cause":"several","node":"pay"}));
    }
    assert!(starts.is_empty());

    // A reopened file has no guaranteed minimum. A scan of a single
    // array does not count as two caller values either.
    desk.done(&call);
    assert_eq!(desk.read("pay.received"), "[1,2]");
    assert_eq!(
        desk.log().iter().filter(|s| s.starts_with("pay ")).count(),
        1
    );
    desk.write("again", "");
    desk.done(&[&call[..], &["--input", "1"]].concat());
    assert_eq!(desk.read("pay.received"), "1");
    assert_eq!(
        desk.log().iter().filter(|s| s.starts_with("pay ")).count(),
        2
    );
}

#[test]
fn a_live_input_cannot_finish_successfully_without_the_inline_suffix() {
    let order = independent(
        "restart",
        graph(&[("$input", "pay"), ("$input", "restart")]),
    );
    let mut fixture = obi(&[("order", order)]);
    fixture["bindings"]["restart.cli"]["data"]["input"] = json!({});
    let desk = Shop::of(&fixture);
    let mut ob = desk.begins(&["--input", "1", "--timeout", "5s", "-F", "json"]);
    let mut sending = ob.stdin.take().unwrap();
    sending.write_all(b"\"first\"\n").unwrap();
    let end = End::of(ob.wait_with_output().unwrap());
    drop(sending);
    let starts = desk.log();
    assert_eq!(end.code, Some(3), "starts {starts:?}, {end:?}");
    assert_eq!(end.graph(), json!({"cause":"several","node":"pay"}));
    assert!(starts.is_empty());
}

#[test]
fn a_known_input_break_precedes_a_count_of_ready_values() {
    let desk = Shop::new(&graph(ORDER));
    for extra in [&["--preflight"][..], &[]] {
        let more = ["--input", "1", "--timeout", "5s", "-F", "json"];
        let mut ob = desk.begins(&[&more[..], extra].concat());
        let mut sending = ob.stdin.take().unwrap();
        sending.write_all(b"\"o1\" no JSON\n").unwrap();
        let end = End::of(ob.wait_with_output().unwrap());
        drop(sending);
        assert_eq!(end.code, Some(3), "{end:?}");
        assert_eq!(end.graph(), json!({"cause":"input"}), "{end:?}");
        assert!(end.err.contains("--input"), "{end:?}");
        assert!(desk.log().is_empty());
    }
}

#[test]
fn a_complete_member_map_conflict_prevents_a_sibling_start() {
    let both = graph(&[("$input", "pay"), ("$input", "restart")]);
    let inner = graph(&[("$input", "inner")]);
    for order in [both.clone(), sharing("pay", both.clone()), inner] {
        let mut doc = obi(&[("order", order), ("inner", both.clone())]);
        doc["bindings"]["pay.cli"]["data"]["input"] = json!({"args":{"word":"x"}});
        for (left, right, conflict) in [
            (r#"{"x":"a"}"#, r#"{"x":"b"}"#, true),
            (r#"{"x":"a"}"#, r#"{"x":"a"}"#, true),
            ("{}", r#"{"x":"a"}"#, false),
            (r#"{"x":"a"}"#, "{}", false),
        ] {
            let desk = Shop::of(&doc);
            let inputs = [
                "invoke",
                "shop.obi.json",
                "order",
                "--input",
                left,
                "--input",
                right,
                "-F",
                "json",
            ];
            let preview = desk.run(&[&inputs[..], &["--preflight"]].concat());
            assert!(desk.log().is_empty(), "{preview:?}");
            let live = desk.run(&inputs);
            let expected = if conflict { Some(3) } else { Some(0) };
            for end in [preview, live] {
                assert_eq!(end.code, expected, "{end:?}");
                if conflict {
                    assert_eq!(end.json()["code"], "ERR_REFUSED", "{end:?}");
                }
            }
            let mut starts = desk.log();
            starts.sort();
            if conflict {
                assert!(starts.is_empty(), "{starts:?}");
            } else {
                assert_eq!(starts, ["pay a", "restart "]);
            }
        }
    }
}

#[test]
fn a_map_check_groups_by_site_and_enclosing_call() {
    let both = graph(&[("$input", "pay"), ("$input", "restart")]);
    let inner = sharing("pay", both.clone());
    let split = independent("inner", graph(&[("$input", "inner")]));
    let repeated = json!({
        "nodes":{"first":{"operation":"pay","inputValueDistribution":"independent"},
                 "second":{"operation":"pay"}},
        "edges":[["$input","first"],["$input","second"]]
    });
    for (order, conflict) in [(split, false), (repeated, true)] {
        let mut doc = obi(&[("order", order), ("inner", inner.clone())]);
        doc["bindings"]["pay.cli"]["data"]["input"] = json!({"args":{"word":"x"}});
        let desk = Shop::of(&doc);
        let live = desk.run(&[
            "invoke",
            "shop.obi.json",
            "order",
            "--input",
            r#"{"x":"a"}"#,
            "--input",
            r#"{"x":"b"}"#,
        ]);
        let mut starts = desk.log();
        starts.sort();
        if conflict {
            assert_eq!(live.code, Some(3), "{live:?}");
            assert!(starts.is_empty(), "{starts:?}");
        } else {
            assert_eq!(live.code, Some(0), "{live:?}");
            assert_eq!(starts, ["pay a", "pay b", "restart ", "restart "]);
        }
    }
}

#[test]
fn constant_only_still_has_to_form_a_command() {
    let order = graph(&[("$input", "pay"), ("$input", "restart")]);
    for (mapping, required, valid) in [
        (json!({"args":{"word":{"const":false}}}), false, false),
        (json!({}), true, false),
        (json!({"args":{"word":{"const":"left"}}}), true, true),
    ] {
        let mut doc = obi(&[("order", order.clone())]);
        if required {
            doc["sources"]["cli"]["data"]["document"] = json!(USAGE.replace(
                r#"cmd "pay" { arg "[word]"; }"#,
                r#"cmd "pay" { arg "<word>"; }"#
            ));
        }
        doc["bindings"]["pay.cli"]["data"]["input"] = mapping;
        let desk = Shop::of(&doc);
        let args = [
            "invoke",
            "shop.obi.json",
            "order",
            "--input",
            "false",
            "--input",
            "null",
        ];
        let preview = desk.run(&[&args[..], &["--preflight"]].concat());
        assert!(desk.log().is_empty());
        let live = desk.run(&args);
        let mut starts = desk.log();
        starts.sort();
        let expected = if valid { Some(0) } else { Some(3) };
        assert_eq!(preview.code, expected, "{preview:?}");
        assert_eq!(live.code, expected, "{live:?}");
        if valid {
            assert_eq!(starts, ["pay left", "restart "]);
        } else {
            assert!(starts.is_empty(), "{starts:?}");
        }
    }
}

#[test]
fn a_complete_group_cannot_borrow_from_a_different_invocation() {
    let paired = graph(&[("$input", "pay"), ("$input", "restart")]);
    let present = r#"{"x":"left"}"#;
    for (first, second, complete) in [
        ("{}", present, true),
        (present, "{}", true),
        ("{}", "{}", false),
    ] {
        for (order, valid) in [
            (paired.clone(), complete),
            (independent("pay", paired.clone()), false),
        ] {
            let mut doc = obi(&[("order", order)]);
            doc["sources"]["cli"]["data"]["document"] = json!(USAGE.replace(
                r#"cmd "pay" { arg "[word]"; }"#,
                r#"cmd "pay" { arg "<word>"; }"#
            ));
            doc["bindings"]["pay.cli"]["data"]["input"] = json!({"args":{"word":"x"}});
            let desk = Shop::of(&doc);
            let live = desk.run(&[
                "invoke",
                "shop.obi.json",
                "order",
                "--input",
                first,
                "--input",
                second,
            ]);
            let mut starts = desk.log();
            starts.sort();
            if valid {
                assert_eq!(live.code, Some(0), "{live:?}");
                assert_eq!(starts, ["pay left", "restart "]);
            } else {
                assert_eq!(live.code, Some(3), "{live:?}");
                assert!(starts.is_empty());
            }
        }
    }
}

#[test]
fn a_standalone_expression_has_one_root_even_when_it_does_not_read_it() {
    for expression in ["'fixed'", "$string($)"] {
        for nested in [false, true] {
            for separate in [false, true] {
                let mut step = graph(&[("$input", "calculate"), ("calculate", "$output")]);
                if separate {
                    step = independent("calculate", step);
                }
                let mut group = step.clone();
                if nested {
                    group = graph(&[("$input", "inner"), ("inner", "$output")]);
                }
                group["nodes"]["restart"] = json!({"operation":"restart"});
                group["edges"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!(["$input", "restart"]));
                let mut doc = obi(&[("order", group), ("inner", step)]);
                doc["sources"]["expressions"] = json!({"kind":"local.jsonata.r2"});
                doc["operations"]["calculate"] = json!({});
                doc["bindings"]["calculate.eval"] =
                    json!({"operation":"calculate","source":"expressions","data":expression});
                let desk = Shop::of(&doc);
                let args = [
                    "invoke",
                    "shop.obi.json",
                    "order",
                    "--input",
                    "2",
                    "--input",
                    "2",
                ];
                let preview = desk.run(&[&args[..], &["--preflight"]].concat());
                assert!(desk.log().is_empty());
                let run = desk.run(&[&args[..], &["--frames"]].concat());
                if separate {
                    assert_eq!(preview.code, Some(0), "{preview:?}");
                    assert_eq!(run.code, Some(0), "{run:?}");
                    assert_eq!(run.out.matches(r#""kind":"output""#).count(), 2, "{run:?}");
                    assert_eq!(desk.log(), ["restart "]);
                } else {
                    assert_eq!(preview.code, Some(3), "{preview:?}");
                    assert_eq!(run.code, Some(3), "{run:?}");
                    assert!(desk.log().is_empty(), "{run:?}");
                }
            }
        }
    }
}

/// A known conflict must not start a sibling. One body from a named
/// contribution and two records on a sequence are both possible.
#[test]
#[ignore = "requires a loopback socket to count requests"]
fn known_whole_bodies_are_checked_before_sibling_effects() {
    for (media, slot, second, conflict) in [
        ("application/json", json!({"whole":true}), "{}", true),
        ("application/json", json!("request"), "{}", false),
        ("application/jsonl", json!({"whole":true}), "[2]", false),
    ] {
        let expected: &[u8] = if media == "application/jsonl" {
            b"1\n2\n"
        } else {
            br#"{"x":1}"#
        };
        let (url, hits) = if conflict {
            counted("200 OK", "{}".into())
        } else {
            counted_body(
                "200 OK",
                "{}".into(),
                "application/json",
                Some("POST /pay HTTP/1.1"),
                Some(expected),
            )
        };
        let mut order = independent(
            "restart",
            graph(&[("$input", "pay"), ("$input", "restart")]),
        );
        order["nodes"]["pay"]["inputValueDistribution"] = json!("shared");
        let mut doc = obi(&[("order", order)]);
        doc["sources"]["http"] = json!({"kind":"local.openapi-3.2.r5","data":{"document":{
            "openapi":"3.2.1","info":{"title":"Shop","version":"1"},
            "servers":[{"url":url.strip_suffix("/shop.obi.json").unwrap()}],
            "paths":{"/pay":{"post":{"requestBody":{"required":true,"content":{(media):{}}},
              "responses":{"200":{"description":"Done","content":{"application/json":{}}}}}}}
        }}});
        doc["bindings"]["pay.cli"] = json!({"operation":"pay","source":"http",
            "data":{"path":"/pay","method":"post","input":{"body":slot}}});
        let desk = Shop::of(&doc);
        let words = [
            "invoke",
            "shop.obi.json",
            "order",
            "--input",
            if media == "application/jsonl" {
                "[1]"
            } else {
                r#"{"request":{"x":1}}"#
            },
            "--input",
            second,
            "-F",
            "json",
        ];
        let preview = desk.run(&[&words[..], &["--preflight"]].concat());
        assert!(desk.log().is_empty());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        let real = desk.run(&words);
        for end in [preview, real] {
            if conflict {
                assert_eq!(end.code, Some(3), "{media}: {end:?}");
                assert_eq!(end.graph(), json!({"cause":"several","node":"pay"}));
            } else {
                assert_eq!(end.code, Some(0), "{media}: {end:?}");
            }
        }
        assert_eq!(desk.log().len(), if conflict { 0 } else { 2 });
        assert_eq!(hits.load(Ordering::SeqCst), usize::from(!conflict));
    }
}
