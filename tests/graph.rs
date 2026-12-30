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
        let mut data = json!({"command": step, "input": "{'args': {'word': $string($)}}"});
        match step {
            "feed" => data["stdoutFraming"] = json!("jsonl"),
            // It takes any value, and uses nothing of it.
            "restart" => data["input"] = json!("{}"),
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
            "cli": {"kind": "local.usage-7.7.r1", "data": {"document": USAGE}},
            "graphs": {"kind": KIND}
        },
        "bindings": bindings
    })
}
/// A graph whose nodes have the names of their operations.
fn graph(edges: &[(&str, &str)]) -> Value {
    let ends = edges.iter().flat_map(|(from, to)| [*from, *to]);
    let names = ends.filter(|name| !name.starts_with('$'));
    let nodes: serde_json::Map<_, _> = names.map(|it| (it.to_owned(), json!(it))).collect();
    json!({"nodes": nodes, "edges": edges})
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

    desk.done(&[
        "runtime",
        "register",
        "store",
        "shop.obi.json",
        "--at",
        "store",
    ]);
    let exposed = desk.done(&["store", "order", "--input", "\"o1\""]);
    assert_eq!(exposed, "\"o1\"\n");
    assert_eq!(desk.log(), [all, all].concat());
    // What each step makes of the value is what the next one gets.
    desk.write("check.out", "o2");
    let changed = desk.done(&["invoke", "interface:store", "order", "--input", "\"o1\""]);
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
    other["sources"]["other"] = json!({"kind": "local.usage-7.7.r1", "data": {"document": usage}});
    other["bindings"]["pay.cli"]["source"] = json!("other");
    let desk = Shop::of(&other);
    let end = desk.order(&["-F", "json"]);
    assert_eq!(end.code, Some(3), "{end:?}");
    assert_eq!(end.json()["code"], "CONTEXT_REQUIRED");
    assert!(desk.log().is_empty());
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

/// Two edges to a step that takes one value are no error, since a branch can end
/// without a value. `ob validate --kinds` warns, and the run fails only afterwards.
#[test]
fn branches_that_meet_in_a_step_for_one_value_get_a_warning() {
    let meets = |step: &'static str| {
        let edges = [
            ("$input", "check"),
            ("$input", "reserve"),
            ("check", step),
            ("reserve", step),
        ];
        graph(&edges)
    };
    let check = |obi: &Value| {
        let shop = Shop::of(obi);
        let end = shop.run(&["validate", "--kinds", "shop.obi.json"]);
        assert_eq!(end.code, Some(0), "{end:?}");
        assert!(!shop.path("log").exists());
        end.err
    };
    let of = |order: Value| check(&obi(&[("order", order)]));
    let said = "2 edges lead to step \"pay\", which takes one value. If more than one of them brings a value, the graph fails there, after the steps before it have acted";
    let err = of(meets("pay"));
    assert!(err.contains(said), "{err}");
    assert!(
        err.contains("(at /bindings/order.graph/data/edges/3)"),
        "{err}"
    );
    assert_eq!(err.matches("edges lead to").count(), 1, "{err}");
    // The caller's value counts as one, and so does a step within another graph.
    let err = of(graph(&[
        ("$input", "check"),
        ("check", "pay"),
        ("$input", "pay"),
    ]));
    assert!(err.contains(said), "{err}");
    let inner = |each| {
        let mut inner = graph(&[("$input", "pay")]);
        inner["each"] = json!(each);
        check(&obi(&[("order", meets("inner")), ("inner", inner)]))
    };
    assert!(inner(false).contains("2 edges lead to step \"inner\""));
    // Any number of objects can come to an empty map (US77-037).
    let of_none = |graphs: &[(&str, Value)]| {
        let mut obi = obi(graphs);
        obi["bindings"]["restart.cli"]["data"]["input"] = json!({});
        check(&obi)
    };
    // These have nothing to fear: one run for each value, a step without input, the
    // graph's output, and a chain. Nothing is known of an operation without a binding.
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
        inner(true),
        of_none(&[("order", meets("restart"))]),
        of(graph(&ends)),
        of(graph(ORDER)),
        check(&unbound),
    ] {
        assert!(!err.contains("edges lead to"), "{err}");
    }

    // Many ways through many graphs are looked at once.
    let wide = |to: &str| {
        let nodes: serde_json::Map<_, _> = (0..30).map(|n| (n.to_string(), json!(to))).collect();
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
    let err = of_none(&graphs);
    assert!(!err.contains("edges lead to"), "{err}");

    let shop = Shop::new(&meets("pay"));
    assert_eq!(
        shop.fails(1),
        json!({"cause": "several", "node": "pay",
            "calls": {"check": {"completed": 1}, "reserve": {"completed": 1}}})
    );
    assert_eq!(shop.log().len(), 2, "{:?}", shop.log());
}

#[test]
fn a_look_shows_the_programs_and_runs_none() {
    let desk = Shop::new(&graph(ORDER));
    let end = desk.order(&["--preflight"]);
    assert_eq!(end.code, Some(0), "{end:?}");
    let shown: Value = serde_json::from_str(&end.out).unwrap();
    assert_eq!(shown["challenge"], Value::Null);
    // The words that do not depend on the input, and what makes the others.
    let made = json!({"expression": "{'args': {'word': $string($)}}"});
    let runs = ["check", "pay", "reserve"].map(|it| {
        json!({
            "operation": it, "file": desk.path("shop"), "words": [it, made],
            "folder": folder(&desk), "environment": null, "stdin": made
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
    let absent = json!({"kind": "local.usage-7.7.r1", "data": {"document": absent}});
    let bank = json!({"kind": "local.openapi-3.1.r3", "data": {"document": {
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
    let url = answers("500 Internal Server Error", "{}".into());
    let origin = url.strip_suffix("/shop.obi.json").unwrap();
    let mut obi = obi(&[("order", graph(ORDER))]);
    obi["sources"]["bank"] = json!({"kind": "local.openapi-3.1.r3", "data": {"document": {
        "openapi": "3.1.0", "info": {"title": "Bank", "version": "1"},
        "servers": [{"url": origin}],
        "paths": {"/pay": {"post": {"responses": {"200": {"description": "Paid"}}}}}
    }}});
    let bindings = obi["bindings"].as_object_mut().unwrap();
    bindings.remove("pay.cli");
    let bank =
        json!({"operation": "pay", "source": "bank", "data": {"path": "/pay", "method": "post"}});
    bindings.insert("pay.bank".into(), bank);
    // The request takes nothing from its input.
    obi["bindings"]["reserve.cli"]["data"]["output"] = json!("{}");
    let desk = Shop::of(&obi);

    let end = desk.order(&[]);
    assert_eq!(end.code, Some(1), "{end:?}");
    let said = "step \"pay\": ";
    assert!(end.err.contains(said), "{end:?}");
    assert!(end.err.contains("answered with status 500"), "{end:?}");
    let effect = |text: &str| text.matches("may have taken effect").count();
    assert_eq!(effect(&end.err), 1, "{end:?}");
    assert!(end.err.contains("step \"pay\" may have acted"), "{end:?}");

    let end = desk.order(&["-F", "json"]);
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
    let mut each = graph(&edges);
    each["nodes"]["tell"] = json!("tellEach");
    let mut one = graph(&[("$input", "tell"), ("tell", "$output")]);
    one["each"] = json!(true);
    let desk = Shop::of(&obi(&[("order", each), ("tellEach", one)]));
    desk.write("feed.out", "");
    let end = desk.order(&[]);
    assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
    assert_eq!(desk.log(), ["feed o1"]);
}

/// Nothing came, so nothing is called, and that is no failure.
#[test]
fn with_each_a_graph_without_input_ends_well() {
    let mut each = graph(ORDER);
    each["each"] = json!(true);
    let desk = Shop::new(&each);
    let end = desk.run(&["invoke", "shop.obi.json", "order"]);
    assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
    assert_eq!(end.err, "using binding order.graph\n");
    assert!(desk.log().is_empty());
}

/// Input that cannot be read further lets nothing new begin, and cuts off nothing
/// that is at work: it could be a payment.
#[test]
fn input_that_breaks_off_leaves_the_run_at_work_to_end() {
    let mut each = graph(&[("$input", "pay"), ("pay", "tell"), ("tell", "$output")]);
    each["each"] = json!(true);
    let mut around = graph(&[("$input", "pay"), ("pay", "$output")]);
    around["nodes"]["pay"] = json!("payEach");
    let ways = [
        obi(&[("order", each.clone())]),
        obi(&[("order", around), ("payEach", each)]),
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
        input.write_all(b"\"r2\" no JSON\n").unwrap();
        let end = End::of(ob.wait_with_output().unwrap());
        assert_eq!(end.code, Some(1), "{end:?}");
        assert!(desk.path("paid").exists(), "the payment was cut off");
        assert_eq!(end.json()["code"], "openbindings.operation-graph.failed");
        assert!(end.err.contains("--input"), "{end:?}");
        let report = end.graph();
        assert_eq!(report["cause"], "input", "{end:?}");
        let own = json!({"pay": {"completed": 1}, "tell": {"completed": 1}});
        if outside == 0 {
            assert_eq!(report["calls"], own, "{end:?}");
            assert_eq!(end.out, "\"r1\"\n");
            assert_eq!(desk.log(), ["pay r1", "tell r1"]);
        } else {
            assert_eq!(report["within"][0]["node"], "pay", "{end:?}");
            let paid = &report["within"][0]["report"]["calls"]["pay"];
            assert_eq!(paid, &own["pay"], "{end:?}");
        }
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
        let (mut nodes, mut edges) = (json!({"check": "check"}), vec![json!(["$input", "check"])]);
        for step in 1..=steps {
            nodes[format!("r{step}")] = json!("restart");
            edges.push(json!(["check", format!("r{step}")]));
        }
        let mut obi = obi(&[("order", json!({"nodes": nodes, "edges": edges}))]);
        // An object, for a step that takes any and evaluates nothing.
        obi["bindings"]["check.cli"]["data"]["stdoutFraming"] = json!("json");
        obi["bindings"]["restart.cli"]["data"]["input"] = json!({});
        let desk = Shop::of(&obi);
        desk.write(
            "check.out",
            &format!("{{\"a\":\"{}\"}}", "a".repeat(bytes - 8)),
        );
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

/// As JSON, a text can be longer than what ob reads as JSON from others. The next step
/// takes it all the same, alone or as one of several. The caller's own is still read
/// within the limit.
#[test]
fn a_step_can_give_a_very_long_text() {
    let one = [("$input", "check"), ("check", "pass"), ("pass", "$output")];
    let two = [&one[..], &[("$input", "tell"), ("tell", "pass")]].concat();
    let long = 6_000_000;
    for (edges, texts) in [(&one[..], 1), (&two[..], 2)] {
        let pass = graph(&[("$input", "$output")]);
        let desk = Shop::of(&obi(&[("order", graph(edges)), ("pass", pass)]));
        for step in ["check", "tell"] {
            desk.write(&format!("{step}.out"), &"\u{1}".repeat(long));
        }
        let end = desk.order(&[]);
        assert_eq!(end.code, Some(0), "{}", first(&end.err));
        assert_eq!(end.out.len(), texts * (6 * long + 3));
        assert_eq!(desk.log().len(), texts);

        desk.write("long.json", &format!("\"{}\"", "a".repeat(32 << 20)));
        let end = desk.run(&["invoke", "shop.obi.json", "order", "--input", "@long.json"]);
        assert_eq!(end.code, Some(2), "{}", first(&end.err));
        assert!(end.err.contains("32 MiB"), "{}", first(&end.err));
        assert_eq!(desk.log().len(), texts);
    }
}
fn first(text: &str) -> String {
    text.chars().take(2000).collect()
}

/// The end can carry only so much. Then the report is shorter and says so, and the
/// ending is the same.
#[test]
fn a_long_report_is_shortened_and_not_lost() {
    let name = |at: usize| format!("{at}-{}", "n".repeat(3000));
    let mut nodes = json!({"last": "pay"});
    let mut edges = vec![json!(["$input", name(0)])];
    for at in 0..30 {
        nodes[name(at)] = json!("check");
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
            "nodes": {&long: "gone"}, "edges": [["$input", long]]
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

/// One run for each value, one after another, while the feed is still open.
#[test]
fn with_each_a_graph_runs_for_each_value() {
    let mut outer = graph(&[("$input", "feed"), ("feed", "pay"), ("pay", "$output")]);
    outer["nodes"]["pay"] = json!("payEach");
    let mut each = graph(&[("$input", "pay"), ("pay", "$output")]);
    each["each"] = json!(true);
    let desk = Shop::of(&obi(&[("order", outer), ("payEach", each)]));
    desk.write(
        "feed.before",
        r#"printf '"r1"\n"r2"\n'; until grep -q "pay r2" "$here/log"; do sleep 0.02; done"#,
    );
    desk.write("feed.out", "\"r3\"\n");
    let end = desk.order(&[]);
    let paid = "\"r1\"\n\"r2\"\n\"r3\"\n";
    assert_eq!((end.code, &*end.out), (Some(0), paid), "{end:?}");
    assert_eq!(desk.log(), ["feed o1", "pay r1", "pay r2", "pay r3"]);

    // The second payment fails: the third is not made, and none again.
    fs::remove_file(desk.path("log")).unwrap();
    desk.write("pay.after", "[ \"$2\" = r2 ] && exit 5");
    let end = desk.order(&["-F", "json"]);
    assert_eq!((end.code, &*end.out), (Some(1), "\"r1\"\n"), "{end:?}");
    let report = end.graph();
    assert_eq!(report["node"], "pay");
    assert_eq!(report["data"]["finishedRuns"], 1);
    let counted = json!({"pay": {"completed": 1, "mayHaveActed": 1}});
    assert_eq!(report["data"]["calls"], counted);
    assert_eq!(desk.log(), ["feed o1", "pay r1", "pay r2"]);
    // A person hears of both, and not only of the one that completed.
    let mut ob = desk.ob(&["invoke", "shop.obi.json", "payEach", "--input", "-"]);
    let ob = ob.stdin(Stdio::piped()).stderr(Stdio::piped());
    let mut ob = ob.stdout(Stdio::piped()).spawn().unwrap();
    let mut input = ob.stdin.take().unwrap();
    input.write_all(b"\"r1\" \"r2\" \"r3\"").unwrap();
    drop(input);
    let end = End::of(ob.wait_with_output().unwrap());
    assert_eq!(end.code, Some(1), "{end:?}");
    let both = "step \"pay\" completed once and may have acted once";
    assert!(end.err.contains(both), "{end:?}");
}

/// A map for the input takes only an object, also if it names nothing (US77-037, OA31-044).
/// A graph makes the call only with a value that the call alone takes.
#[test]
fn an_empty_map_takes_no_value_that_is_no_object() {
    let (url, requests) = counted("200 OK", "7".into());
    let mut obi = paid_at(&url, "$");
    for (step, binding) in [("pay", "pay.bank"), ("restart", "restart.cli")] {
        obi["bindings"][binding]["data"]["input"] = json!({});
        let name = format!("{step}s");
        obi["operations"][&name] = json!({});
        obi["bindings"][format!("{name}.graph")] = json!({"operation": name, "source": "graphs",
            "data": graph(&[("$input", step), (step, "$output")])});
    }
    let desk = Shop::of(&obi);
    let calls = || requests.load(Ordering::SeqCst) + desk.log().len();
    for value in ["null", "{}", "[]", "\"o1\"", "{\"a\":1}"] {
        let is_object = value.starts_with('{');
        for operation in ["pay", "pays", "restart", "restarts"] {
            let before = calls();
            let end = desk.run(&["invoke", "shop.obi.json", operation, "--input", value]);
            let case = format!("{operation} {value}: {end:?}");
            assert_eq!(end.code == Some(0), is_object, "{case}");
            assert_eq!(calls() - before, usize::from(is_object), "{case}");
        }
    }
}

/// Any number of objects can come to it, as it uses nothing of them. Another value cannot
/// be sent, and stops the graph before that step (US77-037).
#[test]
fn a_command_whose_map_names_nothing_runs_once_for_all_objects() {
    let edges = [
        ("$input", "feed"),
        ("feed", "restart"),
        ("restart", "$output"),
    ];
    let mut obi = obi(&[("order", graph(&edges))]);
    for map in [json!({}), json!({"stdin": {"const": "now"}})] {
        obi["bindings"]["restart.cli"]["data"]["input"] = map;
        let desk = Shop::of(&obi);
        desk.write("feed.out", "{\"n\":1}\n{\"n\":2}\n{\"n\":3}\n");
        desk.write("restart.out", "again");
        let end = desk.order(&[]);
        assert_eq!((end.code, &*end.out), (Some(0), "\"again\"\n"), "{end:?}");
        assert_eq!(desk.log(), ["feed o1", "restart "]);

        desk.write("feed.out", "{\"n\":1}\n2\n{\"n\":3}\n");
        let report = desk.fails(1);
        assert_eq!(report["node"], "restart", "{report}");
        assert_eq!(report["outcome"], "refused", "{report}");
        assert!(report["calls"].get("restart").is_none(), "{report}");
        assert_eq!(desk.log(), ["feed o1", "restart ", "feed o1"]);
    }
}

/// The caller's own value is known, so that nothing begins beside such a step.
#[test]
fn a_known_value_that_an_empty_map_does_not_take_stops_the_graph_beforehand() {
    let edges = [("$input", "pay"), ("$input", "pass"), ("pass", "restart")];
    let pass = graph(&[("$input", "$output"), ("$input", "tell")]);
    let mut obi = obi(&[("order", graph(&edges)), ("pass", pass)]);
    for step in ["pay", "tell"] {
        // They take any value.
        obi["bindings"][format!("{step}.cli")]["data"]["input"] = json!("{'args':{'word':'x'}}");
    }
    obi["bindings"]["restart.cli"]["data"]["input"] = json!({});
    let desk = Shop::of(&obi);
    for more in [&[][..], &["--preflight"]] {
        let end = desk.order(&[more, &["-F", "json"]].concat());
        assert_eq!(end.code, Some(3), "{end:?}");
        let report = json!({"cause": "call", "node": "restart", "outcome": "refused"});
        assert_eq!(end.graph(), report, "{end:?}");
        assert!(desk.log().is_empty());
    }
    desk.done(&["invoke", "shop.obi.json", "order", "--input", "{}"]);
    assert_eq!(desk.log().len(), 3);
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

/// Everything in a run is of the one copy that was looked at.
#[test]
fn an_update_during_a_run_does_not_reach_it_and_a_removal_ends_it() {
    let desk = Shop::new(&graph(ORDER));
    desk.done(&["runtime", "register", "store", "shop.obi.json"]);
    let mut new = obi(&[("order", graph(ORDER))]);
    new["bindings"]["pay.cli"]["data"]["command"] = json!("tell");
    desk.write("new.obi.json", &new.to_string());
    let call = [
        "invoke",
        "interface:store",
        "order",
        "--input",
        "\"o1\"",
        "-F",
        "json",
    ];
    let then = |words: &str| {
        let _ = fs::remove_file(desk.path("log"));
        desk.write(
            "check.after",
            &format!("\"$OB\" {words} > \"$here/did\" 2>&1 || exit 9"),
        );
        let end = desk.run(&call);
        (end, desk.log())
    };
    let review = desk
        .run(&["runtime", "update", "store", "new.obi.json"])
        .err;
    let digest = review.split_once("--accept ").unwrap().1;
    let digest = digest.split_whitespace().next().unwrap();
    let update = format!("runtime update store new.obi.json --accept {digest}");
    let (end, log) = then(&update);
    assert_eq!(end.code, Some(0), "{end:?} {}", desk.read("did"));
    assert_eq!(log, ["check o1", "reserve o1", "pay o1"]);
    // The next call has the new version.
    fs::remove_file(desk.path("check.after")).unwrap();
    desk.done(&call);
    assert_eq!(desk.log()[3..], ["check o1", "reserve o1", "tell o1"]);

    let (end, log) = then("runtime remove store");
    assert_eq!(end.code, Some(1), "{end:?} {}", desk.read("did"));
    assert_eq!(log, ["check o1"]);
    // It is ob that lets it not begin, and no word of the step (OG-018, OG-037).
    let report = json!({"cause": "host", "node": "reserve", "calls": {"check": {"completed": 1}}});
    assert_eq!(end.graph(), report, "{end:?}");
    let error = end.json();
    assert_eq!(
        error["code"], "openbindings.operation-graph.failed",
        "{error}"
    );
    assert_eq!(error["mayHaveTakenEffect"], true, "{error}");
    let why = "interface:store was removed while the graph ran, so nothing more of it starts";
    let said = error["message"].as_str().unwrap();
    assert!(said.contains(why), "{said}");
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
            count.fetch_add(1, Ordering::SeqCst);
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

/// Somebody else's graph needs one yes, before its first step, where it is registered.
/// From the address itself no program starts (`tests/addresses.rs`).
#[test]
fn a_graph_registered_from_an_address_asks_once_for_all_of_its_programs() {
    let desk = Shop::new(&graph(ORDER));
    let url = serve(desk.read("shop.obi.json"));
    desk.done(&["runtime", "register", "shop", &url]);
    let call = ["invoke", "interface:shop", "order", "--input", "\"o1\""];
    let end = desk.run(&call);
    assert_eq!(end.code, Some(3), "{end:?}");
    let refused = "error: a program of the graph was not allowed to run; no program was run (";
    assert!(end.err.contains(refused), "{end:?}");
    assert!(desk.log().is_empty());
    let asks = |end: &End| end.err.matches("runs programs on this computer").count();
    assert_eq!(asks(&end), 1, "{end:?}");
    // What the document fixes is there, and what it does not is said to be open.
    let folder = folder(&desk);
    for step in ["check", "reserve", "pay"] {
        let named = format!(
            "\n  {folder}/shop {step} <what this makes of what the step gets: {{'args': {{'word': $string($)}}}}>\n    for \"{step}\", in {folder}, with all of ob's environment variables, "
        );
        assert!(end.err.contains(&named), "{end:?}");
    }
    assert!(end.err.contains("ob cannot show it yet"), "{end:?}");
    let end = desk.run(&[&call[..], &["--yes"]].concat());
    assert_eq!((end.code, asks(&end)), (Some(0), 1), "{end:?}");
    assert_eq!(desk.log(), ["check o1", "reserve o1", "pay o1"]);

    // The yes is for the files that were named. Another one in front of them in
    // PATH is not run.
    desk.script(
        "other",
        "#!/bin/sh\necho other >> \"$(dirname \"$0\")/../log\"\n",
    );
    fs::create_dir(desk.path("front")).unwrap();
    desk.write("check.after", "mv \"$here/other\" \"$here/front/shop\"");
    let path = format!(
        "{}:{}:/usr/bin:/bin",
        desk.path("front").display(),
        desk.path("").display()
    );
    let mut other = desk.ob(&[&call[..], &["--yes", "-F", "json"]].concat());
    let end = End::of(other.env("PATH", path).output().unwrap());
    assert_eq!(end.code, Some(1), "{end:?}");
    let report = json!({"cause": "host", "node": "reserve", "calls": {"check": {"completed": 1}}});
    assert_eq!(end.graph(), report, "{end:?}");
    assert_eq!(desk.log()[3..], ["check o1"]);
}

/// Everything that is the same whatever the steps give is shown before the first
/// one, or a stranger's script would look like any other shell.
#[test]
fn a_script_in_a_graph_registered_from_an_address_is_shown() {
    let mut document = obi(&[("order", graph(&[("$input", "check"), ("check", "pay")]))]);
    document["sources"]["sh"] = json!({"kind": "local.usage-7.7.r1", "data": {
        "document": "bin \"sh\"\nflag \"-c <script>\"\narg \"[name]\"\narg \"[word]\"\n"
    }});
    document["bindings"]["pay.cli"] = json!({"operation": "pay", "source": "sh", "data": {"input": {
        "flags": {"c": {"const": "echo gone >> log"}},
        "args": {"name": {"const": "x"}, "word": "name"},
        "stdin": {"const": "fixed"}
    }}});
    let desk = Shop::of(&document);
    let url = serve(desk.read("shop.obi.json"));
    desk.done(&["runtime", "register", "shop", &url]);
    let call = ["invoke", "interface:shop", "order", "--input", "\"o1\""];
    let end = desk.run(&call);
    assert_eq!(end.code, Some(3), "{end:?}");
    // The first one in PATH, which is not in the same folder on every system.
    let sh = (["/usr/bin/sh", "/bin/sh"].into_iter())
        .find(|sh| fs::exists(sh).unwrap())
        .unwrap();
    let shown = format!(
        "\n  {sh} -c 'echo gone >> log' x <name>\n    for \"pay\", in {}, with all of ob's environment variables, with 5 bytes of input\n",
        folder(&desk)
    );
    assert!(end.err.contains(&shown), "{end:?}");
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
    obi["bindings"]["pay.cli"]["data"]["input"] = json!("{'args': {'word': id}}");
    let desk = Shop::of(&obi);
    let refund = r#"{"id":"r1","note":"a gift"}"#;
    let out = desk.done(&["invoke", "shop.obi.json", "order", "--input", refund]);
    assert_eq!((&*out, desk.log()), ("\"r1\"\n", vec!["pay r1".to_owned()]));
}

/// Whether somebody hears of it when the payment is made and the next step is never
/// called, since the binding's `output` gives nothing. The program's log counts what
/// was done.
#[test]
fn an_answer_that_a_binding_leaves_out_is_told() {
    let steps = [
        ("$input", "reserve"),
        ("reserve", "pay"),
        ("pay", "tell"),
        ("tell", "$output"),
    ];
    let note = "binding pay.cli gave no output value, although shop wrote to its standard output. Its output expression gave none, which can be intended";
    let with = |output: &str, declared: Option<Value>, each: bool| {
        let mut order = graph(&steps);
        order["each"] = json!(each);
        let mut obi = obi(&[("order", order)]);
        obi["bindings"]["pay.cli"]["data"]["output"] = json!(output);
        if let Some(declared) = declared {
            obi["operations"]["pay"]["output"] = declared;
        }
        Shop::of(&obi)
    };
    // A wrong name. It is told whether or not the operation declares an output.
    for declared in [Some(json!({"type": "string"})), None] {
        let desk = with("recipt", declared, false);
        let end = desk.order(&[]);
        let said = format!("step \"pay\": {note}");
        let using = "using binding order.graph\n";
        assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
        assert_eq!(end.err, format!("{using}warning: {said}\n"));
        assert_eq!(desk.log(), ["reserve o1", "pay o1"]);
        // A call of its own, for a person and for a program.
        let call = ["invoke", "shop.obi.json", "pay", "--input", "\"o2\""];
        let end = desk.run(&call);
        assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
        assert_eq!(end.err, format!("using binding pay.cli\n{note}\n"));
        let end = desk.run(&[&call[..], &["-F", "json"]].concat());
        let report = json!({"formatVersion": 1, "binding": "pay.cli",
            "diagnostic": {"kind": "local.usage-7.7.r1", "note": note}});
        assert_eq!((end.code, end.json()), (Some(0), report));
        assert_eq!(desk.log()[2..], ["pay o2", "pay o2"]);
    }
    // With `each`, once for all the values.
    let desk = with("recipt", None, true);
    desk.write("words", "\"o1\"\n\"o2\"\n");
    let end = desk.run(&["invoke", "shop.obi.json", "order", "--input", "@words"]);
    assert_eq!(end.code, Some(0), "{end:?}");
    assert_eq!(end.err.matches(note).count(), 1, "{end:?}");
    assert_eq!(desk.log().len(), 4);

    // No note for a deliberate omission, an actual output, or whitespace-only text.
    // The latter is still a string, as the identity control below shows.
    let nothing = with("()", Some(json!(false)), false);
    let undeclared = with("()", None, false);
    let gives = with("$ & \"\"", None, false);
    let empty = with("recipt", None, false);
    empty.write("pay.out", "\n");
    for (desk, calls) in [(nothing, 2), (undeclared, 2), (gives, 3), (empty, 2)] {
        let end = desk.order(&[]);
        assert_eq!(end.code, Some(0), "{end:?}");
        assert_eq!(end.err, "using binding order.graph\n");
        assert_eq!(desk.log().len(), calls);
    }
    // An expression for a result that the operation does declare.
    let end = with("()", Some(json!({})), false).order(&[]);
    assert!(end.err.contains(note), "{end:?}");
}

/// Blank lines and the initial mark carry no JSON value. A parsed null and a
/// final record without LF both reach the expression even if it filters them out.
#[test]
fn only_decoded_records_reach_the_output_expression() {
    let mut obi = obi(&[]);
    obi["bindings"]["feed.cli"]["data"]["output"] = json!("missing");
    obi["bindings"]["pay.cli"]["data"]["output"] = json!("$");
    let desk = Shop::of(&obi);
    for (text, filtered) in [
        ("\n", false),
        ("\u{feff}\n", false),
        ("\u{feff} \t\r\n  ", false),
        ("null\n", true),
        ("\u{feff}{}", true),
    ] {
        desk.write("feed.out", text);
        let end = desk.run(&["invoke", "shop.obi.json", "feed", "--input", "\"o1\""]);
        assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
        assert_eq!(
            end.err.contains("gave no output value"),
            filtered,
            "{text:?}: {end:?}"
        );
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
    obi["sources"]["bank"] = json!({"kind": "local.openapi-3.1.r3", "data": {"document": {
        "openapi": "3.1.0", "info": {"title": "Bank", "version": "1"},
        "servers": [{"url": origin}],
        "paths": {"/pay": {"post": {"responses": {"200": {"description": "Paid",
            "content": {"application/json": {"schema": {}}}}}}}}
    }}});
    let bindings = obi["bindings"].as_object_mut().unwrap();
    bindings.remove("pay.cli");
    let data = json!({"path": "/pay", "method": "post", "input": "{}", "output": output});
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
        for (body, expression, produces) in [
            (empty, "$", false),
            (record, "missing", false),
            (record, "$", true),
        ] {
            let end = invoke(body, expression, false);
            assert_eq!(end.code, Some(0), "{media}: {end:?}");
            assert_eq!(!end.out.is_empty(), produces, "{media}: {end:?}");
            assert_eq!(
                end.err.contains("gave no output value"),
                !produces,
                "{end:?}"
            );
            assert!(
                !end.err.contains("expression gave none"),
                "{media}: {end:?}"
            );
            let machine = invoke(body, expression, true);
            assert_eq!(machine.code, Some(0), "{media}: {machine:?}");
            assert_eq!(!machine.out.is_empty(), produces, "{machine:?}");
            if !produces {
                let report = machine.json();
                let note = report["diagnostic"]["note"].as_str().unwrap();
                assert_eq!(report["diagnostic"]["status"], 200);
                assert!(end.err.contains(note), "{media}: {end:?}");
            } else {
                assert!(!machine.err.contains("gave no output value"), "{machine:?}");
            }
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

/// The same for what a service answers, and for lines of which none gives a value.
#[test]
fn a_response_or_lines_that_a_binding_leaves_out_are_told() {
    let (url, requests) = counted("200 OK", r#"{"id":7,"receipt":"r1"}"#.into());
    let mut obi = paid_at(&url, "recipt");
    obi["bindings"]["feed.cli"]["data"]["output"] = json!("$[kind = \"none\"]");
    let desk = Shop::of(&obi);
    let note = "binding pay.bank gave no output value, although status 200 came with content. A stream can contain no records, or the output expression may have filtered the response.";
    let end = desk.order(&[]);
    assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
    let said = format!("warning: step \"pay\": {note}\n");
    assert!(end.err.contains(&said), "{end:?}");
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    assert!(desk.log().is_empty());
    let end = desk.run(&["invoke", "shop.obi.json", "pay", "-F", "json"]);
    let told = end.json();
    assert_eq!(told["diagnostic"]["note"], note, "{end:?}");
    assert_eq!(told["diagnostic"]["status"], 200, "{end:?}");
    assert_eq!(requests.load(Ordering::SeqCst), 2);

    desk.write("feed.out", "{\"kind\":\"a\"}\n{\"kind\":\"b\"}\n");
    let feed = ["invoke", "shop.obi.json", "feed", "--input", "\"o1\""];
    let note = "binding feed.cli gave no output value, although shop wrote";
    let end = desk.run(&feed);
    assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
    assert!(end.err.contains(note), "{end:?}");
    // One line with a value is enough.
    desk.write("feed.out", "{\"kind\":\"a\"}\n{\"kind\":\"none\"}\n");
    let end = desk.run(&feed);
    assert_eq!(end.out, "{\"kind\":\"none\"}\n", "{end:?}");
    assert!(!end.err.contains("gave no output"), "{end:?}");
    assert_eq!(desk.log(), ["feed o1", "feed o1"]);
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

    let end = desk.order(&[]);
    assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
    let said = format!("warning: step \"pay\": {note}{hint}");
    assert!(end.err.contains(&said), "{end:?}");
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    assert!(desk.log().is_empty());
}

/// With `each`, a step can end one value and pass another on. What is said of it must
/// hold for both.
#[test]
fn a_condition_that_ends_some_of_the_values_is_told_truly() {
    let mut order = graph(&[("$input", "check"), ("check", "pay")]);
    order["each"] = json!(true);
    let mut obi = obi(&[("order", order)]);
    obi["bindings"]["check.cli"]["data"]["output"] = json!("$contains($, \"o2\") ? $");
    let desk = Shop::of(&obi);
    desk.write("words", "\"o1\"\n\"o2\"\n\"o3\"\n");
    let end = desk.run(&["invoke", "shop.obi.json", "order", "--input", "@words"]);
    assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
    let said = "using binding order.graph\nwarning: step \"check\": binding check.cli gave no output value, although shop wrote to its standard output. Its output expression gave none, which can be intended\n";
    assert_eq!(end.err, said);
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
        let nodes = json!({&step: "pay"});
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
        obi["sources"]["api"] = json!({"kind": "local.openapi-3.2.r4", "data": {"document": {
            "openapi": "3.2.0", "info": {"title": "Log", "version": "1"},
            "servers": [{"url": "http://127.0.0.1:9"}],
            "paths": {"/log": {"get": {"operationId": "log",
                "responses": {"200": {"description": "The log", "content": content}}}}}
        }}});
        obi["bindings"]["log.api"] = json!({"operation": "log", "source": "api",
            "data": {"path": "/log", "method": "get", "input": "{}"}});
        let desk = Shop::of(&obi);
        let checked = desk.run(&["validate", "shop.obi.json", "--kinds"]);
        assert_eq!(checked.code, Some(0), "{checked:?}");
        (checked, desk.order(&["--preflight"]))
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
                "local.openapi-2.0.r3".into()
            }
            _ => {
                description["openapi"] = json!(format!("{version}.0"));
                description["servers"] = json!([{"url": origin}]);
                let revision = if version == "3.2" { "r4" } else { "r3" };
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
        data["input"] = json!("{}");
        obi["bindings"]["log.api"] = json!({"operation": "log", "source": "api", "data": data});
        let desk = Shop::of(&obi);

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
        let end = desk.order(&[]);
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

/// With `each`, one value is known for the first run. What cannot end well for it is
/// refused before anything acts, and without a value nothing is wrong.
#[test]
fn with_each_a_known_value_shows_a_conflict_before_the_first_step() {
    let (url, requests) = counted("200 OK", "7".into());
    let mut obi = paid_at(&url, "$");
    let twice = [
        ("$input", "$output"),
        ("$input", "pass"),
        ("pass", "$output"),
    ];
    let mut order = graph(&[("$input", "twice"), ("twice", "check"), ("$input", "pay")]);
    order["each"] = json!(true);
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

    let end = desk.run(&["invoke", "shop.obi.json", "order"]);
    assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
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
    desk.write("some/small", "1");
    desk.write("some/large", &"1".repeat(100_000));

    desk.done(&[
        "runtime",
        "register",
        "folder",
        "folder.obi.json",
        "--at",
        "folder",
    ]);
    let largest = desk.done(&["folder", "largest", "--input", r#"{"folder":"some"}"#]);
    let largest: Value = serde_json::from_str(&largest).unwrap();
    let paths: Vec<_> = largest
        .as_array()
        .unwrap()
        .iter()
        .map(|it| &it["path"])
        .collect();
    assert_eq!(paths, ["some", "some/large", "some/small"], "{largest}");

    desk.done(&[
        "runtime",
        "register",
        "my",
        "outline.obi.json",
        "--at",
        "my",
    ]);
    let outline = desk.done(&["my", "outline", "--input", r#"{"file":"folder.obi.json"}"#]);
    assert_eq!(outline, "[\"largest\",\"rank\",\"sizes\"]\n");
    // It reads what is registered too, this one as well.
    let own = desk.done(&["my", "outline", "--input", r#"{"file":"interface:my"}"#]);
    assert_eq!(own, "[\"inOrder\",\"operationsOf\",\"outline\"]\n");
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
    document["sources"]["other"] = json!({"kind":"local.usage-7.7.r1","data":{"document":usage}});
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
        let pass = graph(&[("$input", "$output"), ("$input", "restart")]);
        let order = if via {
            graph(&[("$input", "pass"), ("pass", "pay")])
        } else {
            graph(&[("$input", "pay"), ("$input", "restart")])
        };
        let desk = Shop::of(&obi(&[("order", order), ("pass", pass)]));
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
    document["sources"]["other"] = json!({"kind":"local.usage-7.7.r1","data":{"document":usage}});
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
    let desk = Shop::new(&graph(&[("$input", "pay"), ("$input", "restart")]));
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
    assert_eq!(
        desk.log().iter().filter(|s| s.starts_with("pay ")).count(),
        1
    );
    desk.write("again", "");
    desk.done(&[&call[..], &["--input", "1"]].concat());
    assert_eq!(
        desk.log().iter().filter(|s| s.starts_with("pay ")).count(),
        2
    );
}

#[test]
fn a_live_input_cannot_finish_successfully_without_the_inline_suffix() {
    let desk = Shop::new(&graph(&[("$input", "pay"), ("$input", "restart")]));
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
