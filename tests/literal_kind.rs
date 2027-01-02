//! Bindings whose data is the answer, with `ob` as a person runs it, and what tells them from
//! others without input. What a value has to be is tested where the kind is.
#![cfg(unix)]
use openbindings::JsonValue;
use openbindings_cli::kinds::{LITERAL_KIND, MCP_KIND, Recalled, Registry, register_literal};
use serde_json::{Value, json};
use std::{net::TcpListener, process::Stdio};

#[path = "support/desk.rs"]
#[allow(dead_code, reason = "tests/graph.rs needs more of it")]
mod desk;
use desk::{Desk, End};

const FILE: &str = "hours.obi.json";
const NO_ANSWER: &str = "the binding has no data, so it states no answer; use null to answer null";
const IGNORED: &str = "binding a uses no input, so ob ignores it\n";
const SOURCE_DATA: &str =
    "a source of this kind has no data; the answer belongs in the binding's data";

/// An interface with one operation, whose bindings are these.
fn obi(source: &Value, bindings: &[(&str, &str)]) -> String {
    let bindings: Vec<_> = (bindings.iter())
        .map(|(key, data)| format!(r#""{key}":{{"operation":"hours","source":"fixed"{data}}}"#))
        .collect();
    format!(
        r#"{{"openbindings":"0.2.0","operations":{{"hours":{{}}}},"sources":{{"fixed":{source}}},"bindings":{{{}}}}}"#,
        bindings.join(",")
    )
}
fn source() -> Value {
    json!({"kind": LITERAL_KIND})
}

#[test]
fn a_source_is_added_without_data_and_has_nothing_to_pull() {
    let desk = Desk::new();
    let empty = r#"{"openbindings":"0.2.0","operations":{}}"#;
    let add = ["source", "add", FILE, "fixed", "--kind", LITERAL_KIND];
    let nothing = format!("sources of {LITERAL_KIND} carry no data, so there is nothing to pull");
    desk.write(FILE, empty);
    for (more, code, said) in [
        (&["--data", "1"][..], 2, "carry no data"),
        (&["--pull"][..], 3, &*nothing),
    ] {
        let end = desk.run(&[&add[..], more].concat());
        assert_eq!(end.code, Some(code), "{end:?}");
        assert!(end.err.contains(said), "{end:?}");
        assert_eq!(desk.read(FILE), empty);
    }
    let end = desk.run(&add);
    assert_eq!(end.code, Some(0), "{end:?}");
    assert!(!end.err.contains("ob source pull"), "{end:?}");
    let added = desk.read(FILE);
    let document: Value = serde_json::from_str(&added).unwrap();
    assert_eq!(document["sources"], json!({"fixed": source()}));
    // A pull of every source passes over it.
    for (key, code) in [(&["fixed"][..], 3), (&[][..], 4)] {
        let end = desk.run(&[&["source", "pull", FILE][..], key].concat());
        assert_eq!(end.code, Some(code), "{end:?}");
        assert!([end.out, end.err].concat().contains(&nothing));
        assert_eq!(desk.read(FILE), added);
    }
}

#[test]
fn a_call_gives_the_data_of_the_binding_as_one_value() {
    let desk = Desk::new();
    let call = ["invoke", FILE, "hours"];
    for answer in [
        "null",
        "[]",
        "[1,null]",
        "0.1",
        "123456789012345678901234567890",
        r#"{"open":"9:00"}"#,
    ] {
        desk.write(
            FILE,
            &obi(&source(), &[("a", &format!(r#","data":{answer}"#))]),
        );
        desk.done(&["validate", FILE, "--kinds"]);
        assert_eq!(desk.done(&call), format!("{answer}\n"));
        let framed = desk.done(&[&call[..], &["--frames"]].concat());
        assert!(
            framed.contains(&format!(r#""value":{answer}}}"#)),
            "{framed}"
        );
    }
}

/// Input changes nothing, and none of it is opened. Nobody writes to the pipe or closes it.
#[test]
fn a_call_ignores_whatever_input_comes() {
    let desk = Desk::new();
    let mut document: Value =
        serde_json::from_str(&obi(&source(), &[("a", r#","data":1"#)])).unwrap();
    document["operations"]["hours"]["input"] = json!({"properties": {"day": {}}});
    desk.write(FILE, &document.to_string());
    desk.write("empty", "");
    for input in ["-", "@empty", "@missing", "{no JSON", "5", r#"{"day":1}"#] {
        for (look, out) in [(&[][..], Some("1\n")), (&["--preflight"][..], None)] {
            let call = [
                "invoke",
                FILE,
                "hours",
                "--timeout",
                "30s",
                "--input",
                input,
            ];
            let mut ob = desk.ob(&[&call[..], look].concat());
            let ob = ob.stdin(Stdio::piped()).stdout(Stdio::piped());
            let mut ob = ob.stderr(Stdio::piped()).spawn().unwrap();
            let open = ob.stdin.take();
            let end = End::of(ob.wait_with_output().unwrap());
            drop(open);
            assert_eq!(end.code, Some(0), "{input}: {end:?}");
            assert!(out.is_none_or(|out| end.out == out), "{input}: {end:?}");
            assert_eq!(end.err.matches(IGNORED).count(), 1, "{input}: {end:?}");
        }
    }
    // Nobody names --input here.
    let end = desk.run(&[FILE, "hours", "--day", "1"]);
    assert_eq!((end.code, &*end.out), (Some(0), "1\n"), "{end:?}");
    assert_eq!(end.err.matches(IGNORED).count(), 1, "{end:?}");
    let end = desk.run(&["validate", FILE, "--kinds"]);
    assert_eq!(end.code, Some(0), "{end:?}");
    let said = "the operation declares input member \"day\", and this binding does not use it";
    assert!([end.out, end.err].concat().contains(said));
    // A member of the answer is no map of the input.
    document["bindings"]["a"]["data"] = json!({"input": {"day": 1}});
    desk.write(FILE, &document.to_string());
    let end = desk.run(&["validate", FILE, "--kinds"]);
    let said = format!("{said}. That can be intended (at /bindings/a/data)");
    assert!([&*end.out, &end.err].concat().contains(&said), "{end:?}");
}

/// The answer was not read, and the call did nothing else. The steps of a graph can act.
#[test]
fn a_fixed_answer_that_nobody_reads_had_no_effect() {
    let desk = Desk::new();
    let mut document: Value =
        serde_json::from_str(&obi(&source(), &[("a", r#","data":1"#)])).unwrap();
    document["operations"]["all"] = json!({});
    document["sources"]["steps"] = json!({"kind": "local.operation-graph.r1"});
    let edges = json!([["$input", "a"], ["a", "$output"]]);
    document["bindings"]["all"] = json!({"operation": "all", "source": "steps",
        "data": {"nodes": {"a": {"operation": "hours"}}, "edges": edges}});
    desk.write(FILE, &document.to_string());
    for (name, effect) in [("hours", false), ("all", true)] {
        for more in [&[][..], &["--frames"], &["-F", "json"]] {
            let (reader, writer) = std::io::pipe().unwrap();
            drop(reader);
            let mut ob = desk.ob(&[&["invoke", FILE, name][..], more].concat());
            let end = End::of(ob.stdout(writer).output().unwrap());
            assert_eq!(end.code, Some(1), "{end:?}");
            let why = "the output reader closed before ob could deliver the result";
            assert!(end.err.contains(why), "{end:?}");
            for said in ["may have taken effect", "check the service"] {
                assert_eq!(end.err.contains(said), effect, "{end:?}");
            }
            if more == ["-F", "json"] {
                assert_eq!(end.json()["mayHaveTakenEffect"], effect, "{end:?}");
            }
        }
    }
}

/// A tool can act, also one without input. So it is not called where the step before in a
/// pipe has failed, or the command line is wrong. Neither kind of server hears of it.
#[test]
fn a_tool_without_input_is_not_called_after_unusable_input() {
    let (desk, listener) = (Desk::new(), TcpListener::bind("127.0.0.1:0").unwrap());
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    desk.script("notes-mcp", "#!/bin/sh\necho started >> log\n");
    for server in [
        json!({"url": format!("http://127.0.0.1:{port}/mcp")}),
        json!({"command": "notes-mcp", "args": []}),
    ] {
        let document = json!({
            "openbindings": "0.2.0",
            "operations": {"purge": {}},
            "sources": {"notes": {"kind": MCP_KIND,
                "data": {"server": server, "revisions": ["2025-11-25"]}}},
            "bindings": {"a": {"operation": "purge", "source": "notes",
                "data": {"tool": "purge", "input": "none", "output": "text"}}}
        });
        desk.write(FILE, &document.to_string());
        // Standard input is empty.
        for input in ["-", "@missing", "{no JSON"] {
            for look in [&[][..], &["--preflight"][..]] {
                let call = ["invoke", FILE, "purge", "--timeout=10s", "--input", input];
                let end = desk.run(&[&call[..], look].concat());
                assert_eq!((end.code, &*end.out), (Some(2), ""), "{input}: {end:?}");
                assert!(!end.err.contains(IGNORED), "{input}: {end:?}");
                assert!(listener.accept().is_err(), "{input}: {end:?}");
                assert!(desk.log().is_empty(), "{input}: {end:?}");
            }
        }
    }
}

/// Every value that reaches such a step counts as taken, and it answers once.
#[test]
fn a_step_answers_whatever_reaches_it() {
    let desk = Desk::new();
    let nodes = json!({"look": {"operation": "look"}, "hours": {"operation": "hours"}});
    let edges = json!([["$input", "look"], ["look", "hours"], ["hours", "$output"]]);
    let document = json!({
        "openbindings": "0.2.0",
        "operations": {"look": {}, "hours": {}, "all": {}},
        "sources": {"fixed": source(), "steps": {"kind": "local.operation-graph.r1"}},
        "bindings": {
            "look": {"operation": "look", "source": "fixed", "data": [5]},
            "hours": {"operation": "hours", "source": "fixed", "data": "9:00"},
            "all": {"operation": "all", "source": "steps",
                "data": {"nodes": nodes, "edges": edges}},
        }
    });
    desk.write(FILE, &document.to_string());
    let checked = desk.run(&["validate", FILE, "--kinds"]);
    assert_eq!(checked.code, Some(0), "{checked:?}");
    // A look has nothing to start and nothing to ask.
    let look = desk.done(&["invoke", FILE, "all", "--preflight"]);
    let look: Value = serde_json::from_str(&look).unwrap();
    assert_eq!(look["challenge"], Value::Null, "{look}");
    assert_eq!(look["programs"], json!([]), "{look}");
    let one = ["--input", "1"];
    let two = ["--input", "1", "--input", r#"{"day":2}"#];
    for inputs in [&[][..], &one, &two] {
        let end = desk.run(&[&["invoke", FILE, "all"][..], inputs].concat());
        assert_eq!((end.code, &*end.out), (Some(0), "\"9:00\"\n"), "{end:?}");
        for said in [&end.err, &checked.err, &checked.out] {
            assert!(!said.contains("does not know how many"), "{said}");
        }
    }
}

/// The reason and what to do are said before a call, in it, and where another binding is
/// taken or offered. `ob validate --kinds` finds the same.
#[test]
fn a_binding_without_an_answer_is_told_with_what_to_do() {
    let desk = Desk::new();
    let with_data = json!({"kind": LITERAL_KIND, "data": null});
    let add = "add data to binding a, null for a null answer";
    let remove = "remove the data of source fixed";
    for (source, data, reason, why, next) in [
        (&source(), "", "binding-data", NO_ANSWER, add),
        (
            &with_data,
            r#","data":1"#,
            "source-data",
            SOURCE_DATA,
            remove,
        ),
        (&with_data, "", "source-data", SOURCE_DATA, remove),
    ] {
        desk.write(FILE, &obi(source, &[("a", data)]));
        for look in [&[][..], &["--preflight"][..]] {
            let call = [&["invoke", FILE, "hours"][..], look].concat();
            let end = desk.run(&call);
            assert_eq!((end.code, &*end.out), (Some(3), ""), "{end:?}");
            for said in [why, &format!("hint: {next}\n"), "ERR_REFUSED"] {
                assert!(end.err.contains(said), "{said}: {end:?}");
            }
            let end = desk.run(&[&call[..], &["-F", "json"]].concat());
            assert_eq!(end.json()["code"], "ERR_REFUSED", "{end:?}");
            assert!(end.err.contains(why), "{end:?}");
        }
        let framed = desk.run(&["invoke", FILE, "hours", "--frames"]);
        let data = format!(r#"{{"reason":"{reason}"}}"#);
        assert!(framed.out.contains(&data), "{framed:?}");
        let checked = desk.run(&["validate", FILE, "--kinds"]);
        assert_eq!(checked.code, Some(1), "{checked:?}");
    }
    // The other binding is called or offered, and ob says why.
    desk.write(FILE, &obi(&source(), &[("a", ""), ("b", r#","data":1"#)]));
    let end = desk.run(&["invoke", FILE, "hours"]);
    assert_eq!((end.code, &*end.out), (Some(0), "1\n"), "{end:?}");
    for said in ["using binding b", NO_ANSWER, add] {
        assert!(end.err.contains(said), "{said}: {end:?}");
    }
    let end = desk.run(&["invoke", FILE, "hours", "--binding", "fixed"]);
    assert_eq!((end.code, &*end.out), (Some(3), ""), "{end:?}");
    for said in [
        "hours has 1 binding this ob can invoke through source fixed",
        NO_ANSWER,
    ] {
        assert!(end.err.contains(said), "{said}: {end:?}");
    }
}

/// How the kind compares answers when the binding data changes.
#[test]
fn an_update_tells_another_answer_and_no_other_spelling() {
    let mut registry = Registry::default();
    register_literal(&mut registry);
    let kind = registry.for_invoke(LITERAL_KIND).unwrap();
    let other = |what: &str| Recalled::Other(format!("now gives {what} answer"));
    for (was, is, said) in [
        ([None, Some("1.5")], [None, Some("1.50")], Recalled::Same),
        ([None, Some("null")], [None, Some("null")], Recalled::Same),
        ([None, Some("1")], [None, Some("2")], other("another")),
        ([None, None], [None, Some("null")], other("another")),
        ([None, Some("null")], [None, None], other("no")),
        ([None, Some("1")], [Some("null"), Some("1")], other("no")),
    ] {
        let [was, is] =
            [was, is].map(|data| data.map(|it| it.map(|it| JsonValue::parse(it).unwrap())));
        let [was, is] = [&was, &is].map(|[source, binding]| {
            (
                source.as_ref().map(JsonValue::view),
                binding.as_ref().map(JsonValue::view),
            )
        });
        assert_eq!(kind.recalled(was, is), Some(said));
    }
}
