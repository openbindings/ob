//! Pull the same four schema proposals against different confirmation reports.
use super::{Session, Value, json};

fn report(copies: &str) -> Value {
    let mut existing = Vec::new();
    for name in ['A', 'B', 'C', 'D'] {
        existing.push(json!({"binding":format!("bind{name}"), "status":"current"}));
        if copies.contains(name) {
            existing.push(json!({"schema":format!("desk.{name}"),"status":"current"}));
        } else {
            existing.push(json!({"schema":name,"status":"stale","change":"breaking",
                "proposal":{"schema":{"type":"integer"}}}));
        }
    }
    json!({"added":[], "exhaustive":true, "existing":existing})
}

fn document(reports: Value) -> Value {
    let mut doc = json!({"openbindings":"0.2.0","sources":{
        "desk":{"kind":"test@1","x-ob-pull":{"prefix":"desk."},"data":{"reportsByCopy":reports}},
        "catalog":{"kind":"test@1"}}});
    for name in ['A', 'B', 'C', 'D'] {
        doc["schemas"][name.to_string()] = json!({"type":"string"});
        for (owner, op, binding) in [
            ("desk", format!("desk.read{name}"), format!("bind{name}")),
            ("catalog", format!("read{name}"), format!("catalog{name}")),
        ] {
            doc["operations"][&op] = json!({"output":{"$ref":format!("#/schemas/{name}")}});
            doc["bindings"][binding] = json!({"source":owner, "operation":op});
        }
    }
    doc["schemas"]["Other"] = json!({});
    doc
}

fn check(reports: Value, expected: &str, pulls: &[&str]) {
    let s = Session::new();
    s.put("doc", &document(reports).to_string());
    let r = s.cmd(&["pull", "doc", "desk", "--check", "-Fjson"]);
    assert!(matches!(r.code, 1 | 4), "{}", r.stderr);
    let j = r.json();
    let offered: Vec<_> = j["sources"][0]["prefixProposals"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| p["entry"].as_str().unwrap())
        .collect();
    assert_eq!(s.text("pulls").lines().collect::<Vec<_>>(), pulls);
    assert_eq!(
        offered,
        expected
            .chars()
            .map(|n| format!("schemas/desk.{n}"))
            .collect::<Vec<_>>()
    );
}

#[test]
fn partial_and_unsupported_reports_need_no_confirming_pull() {
    for partial in [true, false] {
        let mut first = report("");
        if partial {
            first["exhaustive"] = json!(false);
            first["limitation"] = json!({"code":"partial","message":"Only part was read."});
        } else {
            first["omitted"] = json!([{"status":"implementation-unsupported","reasonCode":"gap","message":"Cannot read this."}]);
        }
        check(json!({"":first, "ABCD":first}), "", &[""]);
    }
}

#[test]
fn earlier_conflicts_and_unassessed_entries_survive_one_confirmation() {
    for conflict in [true, false] {
        let mut first = report("");
        let mut next = report("ABCD");
        for r in [&mut first, &mut next] {
            if conflict {
                r["omitted"] = json!([{"status":"conflict","existing":"schemas/Other","item":"schemas/Other","offered":false,"reasonCode":"occupied","message":"Another shape."}]);
            } else {
                r["existing"].as_array_mut().unwrap().push(json!({"schema":"Other","status":"unassessed","reasonCode":"unknown","message":"Cannot judge this."}));
            }
        }
        check(json!({"":first, "ABCD":next}), "ABCD", &["", "ABCD"]);
    }
}

#[test]
fn a_clean_report_needs_only_one_confirmation_even_if_names_are_missing() {
    for recognized in ["", "AD"] {
        check(
            json!({"":report(""), "ABCD":report(recognized)}),
            recognized,
            &["", "ABCD"],
        );
    }
}

#[test]
fn new_binding_drift_identifies_the_split_that_moved_its_operation() {
    let mut next = report("ABCD");
    let row = next["existing"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| r["binding"] == "bindC")
        .unwrap();
    *row = json!({"binding":"bindC","status":"unassessed","reasonCode":"unknown","message":"Cannot judge this."});
    check(
        json!({"":report(""),"ABCD":next,"C":null,"ABD":report("ABD")}),
        "ABD",
        &["", "ABCD", "C", "ABD"],
    );
}

#[test]
fn apply_only_splits_confirmed_in_the_same_pull() {
    let s = Session::new();
    // The puller cannot produce a report for the four copies together.
    let doc = document(json!({"":report(""),"ABCD":null,"AB":report("AB"),"CD":report("CD")}));
    s.put("doc", &doc.to_string());
    let options = [
        "--apply=schemas/desk.A",
        "--apply=schemas/desk.B",
        "--apply=schemas/desk.C",
        "--apply=schemas/desk.D",
    ];
    for mode in [&["--dry-run"][..], &[]] {
        let r = s
            .cmd(&[&["pull", "doc", "desk"][..], &options, mode].concat())
            .code(3);
        for message in [
            "apply these prefixed schema proposals in separate runs",
            "ob source pull doc desk --apply=schemas/desk.A --apply=schemas/desk.B",
            "ob source pull doc desk --apply=schemas/desk.C --apply=schemas/desk.D",
        ] {
            assert!(r.stderr.contains(message), "{}", r.stderr);
        }
        assert_eq!(s.doc(), doc);
    }
    s.cmd(&[&["pull", "doc", "desk"][..], &options[..2]].concat())
        .code(0);
    let after = s.doc();
    assert_eq!(after["schemas"]["desk.A"], json!({"type":"integer"}));
    assert_eq!(
        after["operations"]["desk.readB"]["output"]["$ref"],
        "#/schemas/desk.B"
    );
    assert_eq!(
        after["operations"]["desk.readC"],
        doc["operations"]["desk.readC"]
    );
}
