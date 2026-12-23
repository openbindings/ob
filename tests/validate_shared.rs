//! `ob_validate` called in process, with no part of the CLI, beside the
//! actual `ob validate` on the same bytes. ob links the same crate, so these
//! fail when the CLI's own path decides something apart from it: another
//! admission limit, an external schema dropped or moved, an example counted
//! differently. What the right answers are is pinned in tests/validate.rs.
use ob_validate::{document_limits, externals, verdict};
use openbindings::{Conformance, ConformantDocument};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    process::{Command, Stdio},
};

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

/// Each example value `ob_validate` finds failing: operation, example, side.
fn failing(document: &ConformantDocument) -> Vec<[String; 3]> {
    let mut failing = Vec::new();
    verdict::each_failing_example(document, |operation, example, side| {
        failing.push([operation.key(), example.key(), side].map(str::to_owned));
    });
    failing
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
    for (name, bytes, concluded) in [
        ("tasks", TASKS, Conformance::Conformant),
        ("acme", ACME, Conformance::Conformant),
        ("external", EXTERNAL, Conformance::Conformant),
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
        let count = failing(&document).len();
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

/// The count's members are the values `--examples` lists as failing, and the
/// external schemas are the ones the document names.
#[test]
fn the_shared_facts_keep_what_the_cli_counts() {
    let conformant = |text: &str| {
        let validation = document_limits::validate(text.as_bytes()).unwrap();
        validation.conformant().unwrap()
    };
    let mut found = failing(&conformant(EXAMPLES));
    assert_eq!(
        found,
        [
            ["a", "e", "input"],
            ["b", "x", "input"],
            ["b", "x", "output"]
        ]
    );
    let (status, entry) = ob(EXAMPLES.as_bytes(), &["--examples"]);
    assert_eq!(status, 1);
    let mut shown: Vec<_> = (entry["examples"].as_array().unwrap().iter())
        .filter(|result| result["outcome"] == "fails")
        .map(|result| {
            ["operation", "example", "side"].map(|name| result[name].as_str().unwrap().to_owned())
        })
        .collect();
    shown.sort();
    found.sort();
    assert_eq!(shown, found);

    let schemas = externals::of(&conformant(EXTERNAL)).ok().unwrap().schemas;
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
    let properties: Vec<_> = (0..150_000).map(|i| format!(r#""p{i}":{{}}"#)).collect();
    let wide = format!(
        r#"{{"openbindings":"0.2.0","operations":{{}},"schemas":{{"Wide":{{"properties":{{{}}}}}}}}}"#,
        properties.join(",")
    );
    let validation = document_limits::validate(wide.as_bytes()).unwrap();
    let document = validation
        .conformant()
        .expect("only the references pass a limit");
    assert!(externals::of(&document).is_err());
    let (status, entry) = ob(wide.as_bytes(), &[]);
    assert_eq!((status, &entry["externalSchemas"]), (0, &json!([])));
}

/// The shared crate reaches none of the CLI's argument parsing, network
/// stack or runtime in Cargo.lock, which records dependencies of every kind
/// and target. The CLI reaches them all, which shows the names are right.
#[test]
fn the_shared_crate_links_no_part_of_the_cli() {
    let lock = include_str!("../Cargo.lock");
    let mut packages: HashMap<&str, Vec<&str>> = HashMap::new();
    for block in lock.split("[[package]]").skip(1) {
        let quoted = |line: &'static str| line.split('"').nth(1).unwrap();
        let name = (block.lines()).find(|line| line.starts_with("name = "));
        let listed = (block.split_once("dependencies = ["))
            .map_or("", |(_, rest)| rest.split(']').next().unwrap());
        let names = (listed.lines().filter(|line| line.contains('"')))
            .map(|line| quoted(line).split(' ').next().unwrap());
        // Versions of one package are taken together.
        let held = packages.entry(quoted(name.unwrap())).or_default();
        held.extend(names);
    }
    let reached = |root: &'static str| {
        let (mut seen, mut next) = (BTreeSet::new(), vec![root]);
        while let Some(name) = next.pop() {
            if seen.insert(name) {
                next.extend(&packages[name]);
            }
        }
        seen
    };
    let (cli, shared) = (reached("openbindings-cli"), reached("ob-validate"));
    for name in [
        "clap",
        "tokio",
        "reqwest",
        "hyper",
        "rustls",
        "openbindings-invocation",
    ] {
        assert!(cli.contains(name), "the CLI does not reach {name}");
        assert!(!shared.contains(name), "ob-validate reaches {name}");
    }
}
