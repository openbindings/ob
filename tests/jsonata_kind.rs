//! Exercise the actual installed provider surface and ordinary graph dispatch.
#![cfg(unix)]
#[path = "support/desk.rs"]
#[allow(dead_code, reason = "shared with graph and literal tests")]
mod desk;
use desk::Desk;
use serde_json::{Value, json};

const FILE: &str = "compute.obi.json";

fn setup(expression: Value) -> Desk {
    let desk = Desk::new();
    let obi = json!({
        "openbindings":"0.2.0",
        "operations":{"apply":{},"via":{}},
        "sources":{"expr":{"kind":"local.jsonata.r2"},"g":{"kind":"local.operation-graph.r1"}},
        "bindings":{
            "compute":{"operation":"apply","source":"expr","data":expression},
            "order":{"operation":"via","source":"g","data":{
                "nodes":{"one":{"operation":"apply"}},
                "edges":[["$input","one"],["one","$output"]]
            }}
        }
    });
    desk.write(FILE, &obi.to_string());
    desk
}

#[test]
fn one_reference_value_or_no_output() {
    for (expression, output) in [
        ("$$", Some(r#"{"n":9007199254740992}"#)),
        ("[n,n]", Some("[9007199254740992,9007199254740992]")),
        ("null", Some("null")),
        ("missing", None),
    ] {
        let desk = setup(json!(expression));
        desk.done(&["validate", FILE, "--kinds"]);
        for op in ["apply", "via"] {
            let args = [
                "invoke",
                FILE,
                op,
                "--input",
                r#"{"n":9007199254740993}"#,
                "--timeout",
                "15s",
            ];
            desk.done(&[&args[..], &["--preflight"]].concat());
            let text = desk.done(&[&args[..], &["--frames"]].concat());
            let frames: Vec<Value> = text
                .lines()
                .map(|s| serde_json::from_str(s).unwrap())
                .collect();
            assert_eq!(frames.last().unwrap()["kind"], "complete", "{text}");
            let given: Vec<_> = frames
                .iter()
                .filter(|f| f["kind"] == "output")
                .map(|f| {
                    f.get("value")
                        .expect("output must contain a value")
                        .to_string()
                })
                .collect();
            assert_eq!(given, output.into_iter().collect::<Vec<_>>(), "{text}");
        }
    }
}

#[test]
fn syntax_and_evaluation_are_separate() {
    for invalid in [json!("("), json!(false)] {
        let desk = setup(invalid);
        let check = desk.run(&["validate", FILE, "--kinds"]);
        assert_ne!(check.code, Some(0), "{check:?}");
    }
    let desk = setup(json!("$error('requested failure')"));
    desk.done(&["validate", FILE, "--kinds"]);
    desk.done(&["invoke", FILE, "apply", "--input", "{}", "--preflight"]);
    let live = desk.run(&["invoke", FILE, "apply", "--input", "{}", "--frames"]);
    assert_eq!(live.code, Some(3), "{live:?}");
    let only: Value = serde_json::from_str(&live.out).unwrap();
    assert_eq!(only["kind"], "error", "{live:?}");
    assert_eq!(only["error"]["code"], "ERR_REFUSED", "{live:?}");
    assert_eq!(only["error"]["data"]["reason"], "failed", "{live:?}");
    assert_eq!(
        only["error"]["data"]["error"], "requested failure",
        "{live:?}"
    );
    assert!(!live.err.contains("requested failure"), "{live:?}");
}

#[test]
fn one_root_is_not_a_sequence_of_two() {
    for (expr, result) in [
        ("$sum($)", "5"),
        ("$type($)", r#""array""#),
        ("'fixed'", r#""fixed""#),
    ] {
        let desk = setup(json!(expr));
        for op in ["apply", "via"] {
            let one = desk.done(&["invoke", FILE, op, "--input", "[2,3]", "-F", "json"]);
            assert_eq!(one.trim(), result);
            let two = desk.run(&[
                "invoke", FILE, op, "--input", "2", "--input", "3", "--frames",
            ]);
            assert_eq!(two.code, Some(3), "{two:?}");
            assert!(!two.out.contains(r#""kind":"output""#), "{two:?}");
        }
    }
}

#[test]
fn paired_surrogates_produce_one_character() {
    let desk = setup(json!(r#""\ud83d" & "\ude00""#));
    for op in ["apply", "via"] {
        let value = desk.done(&["invoke", FILE, op, "--input", "1", "-F", "json"]);
        assert_eq!(serde_json::from_str::<Value>(&value).unwrap(), json!("😀"));
    }
}

#[test]
fn syntax_and_work_prediction_without_a_call() {
    let deep = "(".repeat(100_000) + "1" + &")".repeat(100_000);
    for (expr, reason) in [("(", "binding-data"), (deep.as_str(), "implementation")] {
        let desk = setup(json!(expr));
        let direct = desk.run(&["invoke", FILE, "apply", "--input", "1", "--frames"]);
        assert_eq!(direct.code, Some(3), "{direct:?}");
        let frame: Value = serde_json::from_str(&direct.out).unwrap();
        assert_eq!(frame["error"]["data"]["reason"], reason);
        let via = desk.run(&[
            "invoke",
            FILE,
            "via",
            "--input",
            "\"private marker\"",
            "--frames",
        ]);
        assert_eq!(via.code, Some(3), "{via:?}");
        let frame: Value = serde_json::from_str(&via.out).unwrap();
        let data = &frame["error"]["data"];
        assert_eq!(data["cause"], "host");
        assert_eq!(data["node"], "one");
        assert!(
            data["message"].as_str().unwrap().contains(reason),
            "{via:?}"
        );
        assert!(data.get("calls").is_none() && data.get("outcome").is_none());
        assert!(!via.out.contains("private marker") && !via.err.contains("private marker"));
    }
}

#[test]
fn nested_siblings_receive_isolated_values() {
    let desk = Desk::new();
    let doc = json!({
        "openbindings":"0.2.0",
        "operations":{"observe":{},"group":{},"via":{},"both":{}},
        "sources":{"expr":{"kind":"local.jsonata.r2"},"g":{"kind":"local.operation-graph.r1"}},
        "bindings":{
            "read":{"operation":"observe","source":"expr","data":"$count(L)"},
            "group":{"operation":"group","source":"expr","data":"($a:=$$.L;$a{\"k\":1};$count($$.L))"},
            "via":{"operation":"via","source":"g","data":{"nodes":{"a":{"operation":"group"}},
                "edges":[["$input","a"],["a","$output"]]}},
            "siblings":{"operation":"both","source":"g","data":{
                "nodes":{"a":{"operation":"via"},"b":{"operation":"observe"}},
                "edges":[["$input","a"],["$input","b"],["a","$output"],["b","$output"]]}}
        }
    });
    desk.write(FILE, &doc.to_string());
    let reply = desk.done(&["invoke", FILE, "both", "--input", r#"{"L":[]}"#, "--frames"]);
    let frames: Vec<Value> = reply
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(frames.last().unwrap()["kind"], "complete");
    let mut values: Vec<_> = frames
        .iter()
        .filter(|f| f["kind"] == "output")
        .map(|f| f["value"].as_u64().unwrap())
        .collect();
    values.sort_unstable();
    assert_eq!(values, [0, 1]);
}
