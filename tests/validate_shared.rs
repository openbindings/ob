//! `ob_validate` called in process, with no part of the CLI, beside the
//! actual `ob validate` on the same bytes. ob links the same crate, so these
//! fail when the CLI's own path decides something apart from it: an external
//! schema dropped or moved, another limit on the search for them, an example
//! counted differently. What the right answers are, and ob's admission limits
//! in numbers, are pinned in tests/validate.rs and tests/schema.rs.
use ob_validate::{document_limits, externals, verdict};
use openbindings::{Conformance, ConformantDocument};
use serde_json::{Value, json};
use std::process::{Command, Stdio};

const TASKS: &str = include_str!("fixtures/validate/tasks.obi.json");
const ACME: &str = include_str!("fixtures/validate/acme-tasks.obi.json");
const DRAFT: &str = include_str!("fixtures/validate/draft.obi.json");

/// Three external schemas, one resolved against an enclosing `$id`, and one
/// referenced twice.
const EXTERNAL: &str = r##"{"openbindings":"0.2.0","operations":{
"a":{"input":{"$ref":"https://schemas.example.com/common.json#/$defs/date"},
"output":{"$ref":"https://schemas.example.com/problem.json"}},
"b":{"input":{"$ref":"https://schemas.example.com/common.json"}}},
"schemas":{"Nested":{"$id":"https://schemas.example.com/nested/root.json",
"properties":{"when":{"$ref":"when.json"}}}}}"##;

/// Failing values on both sides and in two operations, among values that
/// hold and one whose side states no schema.
const EXAMPLES: &str = r#"{"openbindings":"0.2.0","operations":{
"b":{"input":{"type":"string"},"output":{"type":"integer"},
"examples":{"x":{"input":1,"output":"no"},"y":{"input":"yes","output":2}}},
"a":{"input":{"type":"string"},"examples":{"e":{"input":123,"output":4}}}}}"#;

/// `ob validate - -F json <args>` with `bytes` on standard input: its exit
/// status and its report's one document.
fn ob(bytes: &[u8], args: &[&str]) -> (i32, Value) {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let input = dir.path().join("t.obi.json");
    std::fs::write(&input, bytes).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ob"))
        .args(["validate", "-", "-F", "json"])
        .args(args)
        .current_dir(dir.path())
        .env("OB_CONFIG_DIR", dir.path().join("config"))
        .env("NO_COLOR", "1")
        .stdin(Stdio::from(std::fs::File::open(&input).unwrap()))
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    (
        output.status.code().unwrap(),
        report["documents"][0].clone(),
    )
}

/// A document that references one external schema beside one of `properties`
/// properties.
fn wide(properties: usize) -> String {
    let properties: Vec<_> = (0..properties).map(|i| format!(r#""p{i}":{{}}"#)).collect();
    format!(
        r#"{{"openbindings":"0.2.0","operations":{{"a":{{"input":{{"$ref":"https://schemas.example.com/one.json"}}}}}},"schemas":{{"Wide":{{"properties":{{{}}}}}}}}}"#,
        properties.join(",")
    )
}

/// The external schemas as ob's report lists them: each with the places of
/// its references, the column left out, which ob counts in characters.
fn listed(document: &ConformantDocument) -> Value {
    let found = externals::of(document).expect("within ob's reference limits");
    assert!(!found.incomplete);
    let schemas = found.schemas.iter().map(|schema| {
        let references = schema.references.iter().map(|(_, at)| {
            let pointer = at.pointer.as_ref().and_then(|p| p.as_str());
            json!({"offset": at.byte_offset, "line": at.line, "pointer": pointer})
        });
        json!({"uri": schema.resource, "references": references.collect::<Vec<_>>()})
    });
    schemas.collect()
}

#[test]
fn the_shared_decisions_answer_as_the_actual_cli() {
    let deep = format!(
        r#"{{"openbindings":"0.2.0","operations":{{"a":{{"input":{}{}}}}}}}"#,
        "[".repeat(10_001),
        "]".repeat(10_001)
    );
    // Past the SDK's own reference limit, 100,000 schema nodes, and within
    // ob's.
    let wide = wide(120_000);
    for (name, bytes, concluded) in [
        ("tasks", TASKS, Conformance::Conformant),
        ("acme", ACME, Conformance::Conformant),
        ("external", EXTERNAL, Conformance::Conformant),
        ("wide", &wide, Conformance::Conformant),
        ("examples", EXAMPLES, Conformance::Conformant),
        ("draft", DRAFT, Conformance::NonConformant),
        (
            "malformed",
            r#"{"openbindings":"#,
            Conformance::NonConformant,
        ),
        ("deep", &deep, Conformance::Undetermined),
    ] {
        let validation = document_limits::validate(bytes.as_bytes()).unwrap();
        assert_eq!(validation.report().conclusion, concluded, "{name}");
        let (status, mut entry) = ob(bytes.as_bytes(), &[]);
        let expected = match concluded {
            Conformance::Conformant => (0, "conformant"),
            Conformance::NonConformant => (1, "non-conformant"),
            Conformance::Undetermined => (4, "undetermined"),
        };
        assert_eq!(
            (status, entry["conclusion"].as_str().unwrap()),
            expected,
            "{name}"
        );
        let Some(document) = validation.conformant() else {
            assert!(entry.get("externalSchemas").is_none(), "{name}");
            assert!(entry.get("failingExampleValues").is_none(), "{name}");
            continue;
        };
        for schema in entry["externalSchemas"].as_array_mut().unwrap() {
            for reference in schema["references"].as_array_mut().unwrap() {
                reference.as_object_mut().unwrap().remove("column").unwrap();
            }
        }
        assert_eq!(entry["externalSchemas"], listed(&document), "{name}");
        let count = verdict::failing_examples(&document);
        assert_eq!(entry["failingExampleValues"], count, "{name}");
    }
}

#[test]
fn a_version_outside_the_line_is_refused_not_judged() {
    let bytes = br#"{"openbindings":"0.3.0","operations":{}}"#;
    let refusal = document_limits::validate(bytes).err().unwrap();
    assert_eq!(refusal.declared(), "0.3.0");
    assert_eq!(ob(bytes, &[]).1["conclusion"], "not-checked");
}

/// The count is of the values `--examples` lists as failing, and the external
/// schemas are the ones the document names.
#[test]
fn the_shared_facts_keep_what_the_cli_counts() {
    let conformant = |text: &str| {
        let validation = document_limits::validate(text.as_bytes()).unwrap();
        validation.conformant().unwrap()
    };
    assert_eq!(verdict::failing_examples(&conformant(EXAMPLES)), 3);
    let (status, entry) = ob(EXAMPLES.as_bytes(), &["--examples"]);
    assert_eq!(status, 1);
    let shown = (entry["examples"].as_array().unwrap().iter())
        .filter(|result| result["outcome"] == "fails");
    assert_eq!(shown.count(), 3);

    let schemas = externals::of(&conformant(EXTERNAL)).unwrap().schemas;
    let named: Vec<_> = (schemas.iter())
        .map(|schema| (schema.resource.as_str(), schema.references.len()))
        .collect();
    assert_eq!(
        named,
        [
            ("https://schemas.example.com/common.json", 2),
            ("https://schemas.example.com/problem.json", 1),
            ("https://schemas.example.com/nested/when.json", 1),
        ]
    );
}

/// Past ob's reference limit (140,000 schema nodes) the external schemas are
/// unknown, which the shared crate says and is not the same as none. ob
/// lists none.
#[test]
fn unknown_external_schemas_are_told_apart_from_none() {
    let wide = wide(150_000);
    let validation = document_limits::validate(wide.as_bytes()).unwrap();
    let document = validation
        .conformant()
        .expect("only the references pass a limit");
    assert!(externals::of(&document).is_none());
    let (status, entry) = ob(wide.as_bytes(), &[]);
    assert_eq!((status, &entry["externalSchemas"]), (0, &json!([])));
}

/// The shared crate depends on the SDK's document model and evaluator alone:
/// no argument parser, network stack or async runtime. Cargo.lock records
/// its dependencies of every kind and target.
#[test]
fn the_shared_crate_depends_on_the_sdk_alone() {
    let package = (include_str!("../Cargo.lock").split("[[package]]"))
        .find(|package| package.contains("name = \"ob-validate\""))
        .unwrap();
    let (_, dependencies) = package.split_once("dependencies = [").unwrap();
    let names: Vec<_> = dependencies.split('"').skip(1).step_by(2).collect();
    assert_eq!(
        names,
        ["openbindings", "openbindings-json-schema-evaluator"]
    );
}
