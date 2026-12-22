//! AC-14 experiment: what plain `ob validate` decides, in process, beside
//! the actual `ob validate`: rule conformance, external schemas and failing
//! example values. The built-in kind data count is the CLI's alone (see
//! crates/validate-host). The in-process consumer, `ob_validate_host`, and
//! the actual ob both link `ob_validate`, the one copy of those decisions:
//! nothing here is compiled by path. The consumer's own tests
//! (crates/validate-host/tests) show it builds without ob's terminal,
//! argument parsing or runtime. These show that it answers as the CLI does
//! where it answers, and keeps what the CLI words or groups away.
use ob_validate::externals::Externals;
use ob_validate_host::{self as embedded, FailingExample, Host, Outcome};
use openbindings::{
    Conformance, Evidence, Finding, ReferenceRefusal, SourceLocation, ValueProblemDetails,
};
use openbindings_cli::{document_limits, text::visible};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};

const TASKS: &str = include_str!("fixtures/validate/tasks.obi.json");
const ACME: &str = include_str!("fixtures/validate/acme-tasks.obi.json");
const DRAFT: &str = include_str!("fixtures/validate/draft.obi.json");

/// ob's validate tests' document with no openbindings or operations: the
/// derived schema's required misses two members at one object.
const PACKAGE: &str = "{\n  \"name\": \"not-an-obi\"\n}\n";
const V03: &str = r#"{"openbindings":"0.3.0","operations":{}}"#;
/// An operation key holding a control character (U+0007). Operation keys
/// are permissive, so this conforms.
const CONTROL: &str = r#"{"openbindings":"0.2.0","operations":{"a\u0007b":{}}}"#;
/// The same key over an operation with a field OpenBindings does not define
/// for one (as draft.obi.json's "summary"), so a finding lies beneath it.
const CONTROL_INVALID: &str =
    r#"{"openbindings":"0.2.0","operations":{"a\u0007b":{"summary":"x"}}}"#;
/// ob's validate tests' document for choice 66: three external schemas, one
/// of them resolved against an enclosing $id.
const SHARED: &str = r##"{
  "openbindings": "0.2.0",
  "operations": {
    "a": {
      "input": { "$ref": "https://schemas.example.com/common.json#/$defs/date" },
      "output": { "$ref": "https://schemas.example.com/problem.json" }
    },
    "b": { "input": { "$ref": "https://schemas.example.com/common.json" } }
  },
  "schemas": {
    "Nested": {
      "$id": "https://schemas.example.com/nested/root.json",
      "properties": { "when": { "$ref": "when.json" } }
    }
  }
}"##;
/// An external reference after multibyte characters on its line, so byte
/// and character columns differ.
const WIDE_LINE: &str = r#"{"openbindings":"0.2.0","operations":{"a":{"description":"日本語","input":{"$ref":"https://schemas.example.com/a.json"}}}}"#;
/// Two conformant documents of one length that differ only in one example
/// value, which fails its operation's input schema in the first (review F1).
const FAILING_EXAMPLE: &str = r#"{"openbindings":"0.2.0","operations":{"a":{"input":{"type":"string"},"examples":{"e":{"input":123}}}}}"#;
const PASSING_EXAMPLE: &str = r#"{"openbindings":"0.2.0","operations":{"a":{"input":{"type":"string"},"examples":{"e":{"input":"1"}}}}}"#;
/// Failing example values on both sides of one operation, after one of
/// another operation that comes first by key; the values that satisfy
/// their schemas are not given.
const FAILING_EXAMPLES: &str = r#"{"openbindings":"0.2.0","operations":{
  "b":{"input":{"type":"integer"},"output":{"type":"integer"},"examples":{"x":{"input":"one","output":"two"},"y":{"input":1,"output":2}}},
  "a":{"input":{"type":"string"},"examples":{"e":{"input":123}}}}}"#;

/// ob's validate tests' document nested past the SDK's default depth.
fn too_deep() -> String {
    format!(
        r#"{{"openbindings":"0.2.0","operations":{{"a":{{"input":{}{}}}}}}}"#,
        "[".repeat(10_001),
        "]".repeat(10_001)
    )
}

/// ob's validate tests' embedded OpenAPI source (tests/validate.rs,
/// `embedded`) with one binding, whose path the embedded document holds or
/// lacks: one it lacks fails the built-in kind's check beyond its schema.
fn kind_data(path: &str) -> String {
    serde_json::json!({
        "openbindings": "0.2.0",
        "operations": {"list": {}},
        "sources": {"api": {"kind": "local.openapi-3.1.r3", "data": {"document": {
            "openapi": "3.1.0",
            "info": {"title": "Notes", "version": "1"},
            "paths": {"/notes": {"get": {"responses": {"200": {"description": "The notes"}}}}}
        }}}},
        "bindings": {"list.0": {"operation": "list", "source": "api",
            "data": {"path": path, "method": "get"}}}
    })
    .to_string()
}

// ---- The actual CLI

/// A fresh directory under Cargo's target tmpdir, removed with what it holds.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        fs::create_dir_all(&root).unwrap();
        let path = root.join(format!(
            "ob-validate-embedding-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
        command
            .arg("validate")
            .current_dir(&self.0)
            .env("OB_CONFIG_DIR", self.0.join("config"))
            .env("NO_COLOR", "1");
        command
    }

    /// `ob validate <name> <args>`, with `bytes` written to `name`.
    fn ob(&self, name: &str, bytes: &[u8], args: &[&str]) -> Cli {
        fs::write(self.0.join(name), bytes).unwrap();
        let output = (self.command().arg(name).args(args))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        Cli::from(output)
    }

    /// `ob validate - <args>`, with `bytes` on standard input.
    fn ob_stdin(&self, bytes: &[u8], args: &[&str]) -> Cli {
        let mut child = (self.command().arg("-").args(args))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(bytes).unwrap();
        Cli::from(child.wait_with_output().unwrap())
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Cli {
    code: i32,
    stdout: Vec<u8>,
    stderr: String,
}

impl From<std::process::Output> for Cli {
    fn from(output: std::process::Output) -> Self {
        Self {
            code: output.status.code().unwrap(),
            stdout: output.stdout,
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }
}

impl Cli {
    /// The one document's entry of `-F json`.
    fn entry(&self) -> serde_json::Value {
        let report: serde_json::Value = serde_json::from_slice(&self.stdout).unwrap();
        assert_eq!(report["documents"].as_array().unwrap().len(), 1);
        report["documents"][0].clone()
    }
}

// ---- What the CLI decides from an outcome, in the test alone

/// ob's exit status for an outcome (exit.rs). The embedding makes none.
fn status(outcome: &Outcome) -> i32 {
    match outcome {
        Outcome::Unsupported(_) => 3,
        Outcome::Judged { validation, .. } => match validation.report().conclusion {
            Conformance::Conformant => 0,
            Conformance::NonConformant => 1,
            Conformance::Undetermined => 4,
        },
    }
}

fn conclusion(conclusion: Conformance) -> &'static str {
    match conclusion {
        Conformance::Conformant => "conformant",
        Conformance::NonConformant => "non-conformant",
        Conformance::Undetermined => "undetermined",
    }
}

fn word(evidence: Evidence) -> &'static str {
    match evidence {
        Evidence::Met => "met",
        Evidence::Violated => "violated",
        Evidence::Inconclusive => "inconclusive",
        Evidence::NotApplicable => "not-applicable",
    }
}

fn pointer(at: &SourceLocation) -> Option<&str> {
    at.pointer.as_ref().and_then(|p| p.as_str())
}

/// The CLI shows a finding where the SDK locates it: the same byte offset
/// and pointer, or neither.
fn same_place(finding: &Finding, shown: &serde_json::Value) -> bool {
    match (&finding.location, shown.get("location")) {
        (Some(at), Some(location)) => {
            location["offset"] == at.byte_offset
                && location.get("pointer").and_then(|p| p.as_str()) == pointer(at)
        }
        (None, None) => true,
        _ => false,
    }
}

/// Everything an outcome holds that a caller reads, to compare two outcomes.
fn summary(outcome: &Outcome) -> Vec<String> {
    let (validation, external, failing_examples) = match outcome {
        Outcome::Unsupported(refusal) => {
            let line = format!(
                "unsupported {} {}",
                refusal.declared(),
                refusal.supported_line
            );
            return vec![line];
        }
        Outcome::Judged {
            validation,
            external,
            failing_examples,
        } => (validation, external, failing_examples),
    };
    let report = validation.report();
    let mut lines = vec![format!(
        "{:?} {} {} {} {}",
        report.conclusion,
        report.release,
        report.revision,
        report.findings_truncated,
        report.contradiction
    )];
    lines.extend(
        report
            .evidence
            .iter()
            .map(|(rule, e)| format!("{rule} {e:?}")),
    );
    lines.extend(report.findings.iter().map(|f| {
        let at = f.location.as_ref().map(|at| {
            (
                at.byte_offset,
                at.line,
                at.byte_column,
                pointer(at).map(str::to_owned),
            )
        });
        format!(
            "{} {:?} {} {at:?} {:?} {:?} {}",
            f.rule, f.status, f.code, f.keyword, f.details, f.message
        )
    }));
    lines.extend(
        (report.observations.iter())
            .map(|o| format!("{:?} {:?} {} {}", o.rule, o.status, o.code, o.message)),
    );
    match external {
        None => {}
        Some(Err(refusal)) => lines.push(format!("unknown {}", refusal.code)),
        Some(Ok(Externals {
            schemas,
            incomplete,
        })) => {
            lines.push(format!("incomplete {incomplete}"));
            for schema in schemas {
                lines.push(schema.resource.clone());
                for (uri, at) in &schema.references {
                    lines.push(format!("{uri} {} {:?}", at.byte_offset, pointer(at)));
                }
            }
        }
    }
    lines.extend(
        (failing_examples.iter().flatten())
            .map(|f| format!("failing {} {} {}", f.operation, f.example, f.side)),
    );
    lines
}

/// The embedding's outcome for `bytes` against the actual CLI's JSON entry,
/// warnings and status for the same bytes. Returns both.
fn assert_equivalent(name: &str, bytes: &[u8]) -> (Outcome, serde_json::Value) {
    let cli = Dir::new().ob(name, bytes, &["-F", "json"]);
    let outcome = embedded::validate(bytes);
    let entry = cli.entry();
    assert_eq!(cli.code, status(&outcome), "{name}: {}", cli.stderr);
    match &outcome {
        Outcome::Unsupported(refusal) => {
            assert_eq!(entry["conclusion"], "not-checked", "{name}");
            assert_eq!(entry["error"]["code"], "ERR_UNSUPPORTED_VERSION", "{name}");
            let said = format!(
                "declares OpenBindings {}, outside the {} line",
                visible(refusal.declared()),
                refusal.supported_line
            );
            let message = entry["error"]["message"].as_str().unwrap();
            assert!(message.contains(&said), "{name}: {message}");
        }
        Outcome::Judged {
            validation,
            external,
            failing_examples,
        } => {
            let report = validation.report();
            assert_eq!(entry["conclusion"], conclusion(report.conclusion), "{name}");
            assert_eq!(entry["specification"]["release"], report.release);
            let revision = report.revision.get(..7).unwrap_or(report.revision);
            assert_eq!(entry["specification"]["revision"], revision);
            let rules: serde_json::Map<String, serde_json::Value> = (report.evidence.iter())
                .map(|(rule, e)| (rule.to_string(), word(*e).into()))
                .collect();
            assert_eq!(entry["rules"], serde_json::Value::Object(rules), "{name}");
            assert_eq!(entry["findingsTruncated"], report.findings_truncated);
            let shown = entry["findings"].as_array().unwrap();
            // Each finding the CLI shows is one of the SDK's, under its rule.
            for c in shown {
                let found = report.findings.iter().any(|f| {
                    f.rule == c["rule"]
                        && word(f.status) == c["status"]
                        && f.code == c["code"]
                        && same_place(f, c)
                });
                assert!(found, "{name}: the embedding lacks {c}");
            }
            // Each SDK finding is in one of the CLI's runs, which share
            // status, code and place: the embedding invents nothing.
            for f in &report.findings {
                let grouped = shown.iter().any(|c| {
                    word(f.status) == c["status"] && f.code == c["code"] && same_place(f, c)
                });
                assert!(
                    grouped,
                    "{name}: the CLI shows no run for {} {}",
                    f.rule, f.code
                );
            }
            match (report.conclusion, external, failing_examples) {
                (Conformance::Conformant, Some(external), Some(failing)) => {
                    assert_externals(name, bytes, external, &entry, &cli.stderr);
                    assert_examples(name, failing, &entry, &cli.stderr);
                    // The CLI takes the kind data count too; the embedding
                    // does not (a_built_in_kind_diagnostic_is_the_clis_alone).
                    assert!(entry.get("failingKindData").is_some(), "{name}: {entry}");
                }
                (Conformance::Conformant, ..) => {
                    panic!("{name}: no external schemas or examples")
                }
                (_, None, None) => {
                    assert!(entry.get("externalSchemas").is_none(), "{name}");
                    assert!(entry.get("failingExampleValues").is_none(), "{name}");
                }
                _ => {
                    panic!("{name}: a conformant document's members, of one that does not conform")
                }
            }
        }
    }
    (outcome, entry)
}

/// The embedding's external schemas against the CLI's `externalSchemas`
/// and its warnings: the same schemas, references and places, the CLI's
/// columns counted in characters where the SDK's count bytes.
fn assert_externals(
    name: &str,
    bytes: &[u8],
    external: &Result<Externals, Box<ReferenceRefusal>>,
    entry: &serde_json::Value,
    stderr: &str,
) {
    let listed = entry["externalSchemas"].as_array().unwrap();
    let warned = (stderr.lines())
        .filter(|line| {
            line.starts_with("warning: ")
                && line.ends_with(" references a schema it does not contain")
        })
        .count();
    let short = stderr.contains("could not inspect every referenced operation schema");
    let (schemas, incomplete) = match external {
        Err(_) => (&[][..], false),
        Ok(Externals {
            schemas,
            incomplete,
        }) => (&schemas[..], *incomplete),
    };
    assert_eq!(
        (listed.len(), warned, short),
        (schemas.len(), schemas.len(), incomplete),
        "{name}"
    );
    for (schema, shown) in schemas.iter().zip(listed) {
        assert_eq!(shown["uri"], schema.resource.as_str(), "{name}");
        let references = shown["references"].as_array().unwrap();
        assert_eq!(references.len(), schema.references.len(), "{name}");
        for ((_, at), shown) in schema.references.iter().zip(references) {
            assert_eq!(shown["offset"], at.byte_offset, "{name}");
            assert_eq!(shown["line"], at.line, "{name}");
            assert_eq!(shown.get("pointer").and_then(|p| p.as_str()), pointer(at));
            let start = at.byte_offset + 1 - at.byte_column;
            let characters = String::from_utf8_lossy(&bytes[start..at.byte_offset]);
            assert_eq!(shown["column"], characters.chars().count() + 1, "{name}");
        }
    }
}

/// The embedding's failing example values against the CLI's
/// `failingExampleValues` and its one warning, worded for the count.
fn assert_examples(
    name: &str,
    failing: &[FailingExample],
    entry: &serde_json::Value,
    stderr: &str,
) {
    assert_eq!(
        entry["failingExampleValues"],
        failing.len(),
        "{name}: {entry}"
    );
    let warned: Vec<_> = (stderr.lines())
        .filter(|line| line.starts_with("warning: ") && line.contains("example value"))
        .collect();
    let said = match failing.len() {
        0 => None,
        1 => Some("warning: an example value fails its schema; ".to_owned()),
        n => Some(format!("warning: {n} example values fail their schemas; ")),
    };
    match said {
        None => assert!(warned.is_empty(), "{name}: {stderr}"),
        Some(said) => {
            assert_eq!(warned.len(), 1, "{name}: {stderr}");
            assert!(warned[0].starts_with(&said), "{name}: {stderr}");
        }
    }
}

fn judged(
    outcome: &Outcome,
) -> (
    &openbindings::ValidationReport,
    Option<&Result<Externals, Box<ReferenceRefusal>>>,
) {
    match outcome {
        Outcome::Judged {
            validation,
            external,
            ..
        } => (validation.report(), external.as_ref()),
        Outcome::Unsupported(_) => panic!("judged expected"),
    }
}

/// A conformant document's failing example values.
fn failing(outcome: &Outcome) -> &[FailingExample] {
    match outcome {
        Outcome::Judged {
            failing_examples: Some(failing),
            ..
        } => failing,
        _ => panic!("a conformant document expected"),
    }
}

fn example(operation: &str, example: &str, side: &'static str) -> FailingExample {
    FailingExample {
        operation: operation.into(),
        example: example.into(),
        side,
    }
}

// ---- Equivalence

#[test]
fn rule_conformance_external_schemas_and_failing_examples_answer_as_the_actual_cli() {
    let deep = too_deep();
    let cases: [(&str, &[u8]); 12] = [
        ("tasks.obi.json", TASKS.as_bytes()),
        ("acme-tasks.obi.json", ACME.as_bytes()),
        ("draft.obi.json", DRAFT.as_bytes()),
        ("package.obi.json", PACKAGE.as_bytes()),
        ("v03.obi.json", V03.as_bytes()),
        ("deep.obi.json", deep.as_bytes()),
        ("control.obi.json", CONTROL.as_bytes()),
        ("shared.obi.json", SHARED.as_bytes()),
        ("wide-line.obi.json", WIDE_LINE.as_bytes()),
        ("syntax.json", br#"{"openbindings":"0.2.0","operations":{"#),
        (
            "repeated.json",
            br#"{"openbindings":"0.2.0","operations":{},"operations":{}}"#,
        ),
        (
            "bytes.json",
            b"{\"openbindings\":\"0.2.0\",\"operations\":{},\"x-n\":\"\xff\"}",
        ),
    ];
    // The consumer's own composition of the selected OBI's operation.
    let host = Host::selected().unwrap();
    for (name, bytes) in cases {
        let (outcome, entry) = assert_equivalent(name, bytes);
        // No source of these documents has a kind ob builds in, so a
        // conformant one's count is 0, not merely present (BOUNDARY.md K2).
        if entry["conclusion"] == "conformant" {
            assert_eq!(entry["failingKindData"], 0, "{name}: {entry}");
        }
        // Through the composed host, by key and by alias, the same outcome.
        for operation in ["validateDocument", "validate"] {
            let hosted = host.call(Some(operation), bytes).unwrap();
            assert_eq!(summary(&hosted), summary(&outcome), "{name} {operation}");
        }
    }
    let concluded = |bytes: &[u8]| judged(&embedded::validate(bytes)).0.conclusion;
    assert_eq!(concluded(TASKS.as_bytes()), Conformance::Conformant);
    assert_eq!(concluded(DRAFT.as_bytes()), Conformance::NonConformant);
    assert_eq!(concluded(deep.as_bytes()), Conformance::Undetermined);
    // Malformed bytes are judged, never refused, and never conform.
    for (_, bytes) in &cases[9..] {
        assert_ne!(concluded(bytes), Conformance::Conformant);
    }
    let Outcome::Unsupported(refusal) = embedded::validate(V03.as_bytes()) else {
        panic!("0.3.0 is outside the line ob reads");
    };
    assert_eq!(refusal.declared(), "0.3.0");
}

#[test]
fn standard_input_is_judged_as_the_same_bytes() {
    let bytes = b"{\"openbindings\":\"0.2.0\",\"operations\":{},\"x-n\":\"\xff\"}";
    let cli = Dir::new().ob_stdin(bytes, &["-F", "json"]);
    let outcome = embedded::validate(bytes);
    let entry = cli.entry();
    assert_eq!(entry["document"], "-");
    assert_eq!(cli.code, status(&outcome));
    assert_eq!(
        entry["conclusion"],
        conclusion(judged(&outcome).0.conclusion)
    );
}

// ---- Values beyond the rules (review F1)

/// A failing example value: the CLI counts it and warns of it, and the
/// embedding gives the same value as typed data, which is the value
/// `--examples` lists as failing. The same document with the value
/// satisfying its schema gives neither.
#[test]
fn a_failing_example_is_reported_alike_in_process_and_by_the_cli() {
    assert_eq!(FAILING_EXAMPLE.len(), PASSING_EXAMPLE.len());
    let (outcome, entry) = assert_equivalent("failing.obi.json", FAILING_EXAMPLE.as_bytes());
    assert_eq!(entry["failingExampleValues"], 1, "{entry}");
    assert_eq!(failing(&outcome), [example("a", "e", "input")]);
    let (outcome, entry) = assert_equivalent("passing.obi.json", PASSING_EXAMPLE.as_bytes());
    assert_eq!(entry["failingExampleValues"], 0, "{entry}");
    assert!(failing(&outcome).is_empty());
    assert_ne!(
        summary(&embedded::validate(FAILING_EXAMPLE.as_bytes())),
        summary(&outcome)
    );

    // Both sides, and two operations, in the SDK's order: by key, inputs
    // before outputs.
    let (outcome, _) = assert_equivalent("examples.obi.json", FAILING_EXAMPLES.as_bytes());
    let given = failing(&outcome);
    assert_eq!(
        given,
        [
            example("a", "e", "input"),
            example("b", "x", "input"),
            example("b", "x", "output")
        ]
    );
    let listed = Dir::new().ob(
        "examples.obi.json",
        FAILING_EXAMPLES.as_bytes(),
        &["--examples", "-F", "json"],
    );
    assert_eq!(listed.code, 1, "{}", listed.stderr);
    let entry = listed.entry();
    let mut fails: Vec<_> = (entry["examples"].as_array().unwrap().iter())
        .filter(|result| result["outcome"] == "fails")
        .map(|result| {
            let member = |name: &str| result[name].as_str().unwrap().to_owned();
            (member("operation"), member("example"), member("side"))
        })
        .collect();
    fails.sort();
    let mut in_process: Vec<_> = (given.iter())
        .map(|f| (f.operation.clone(), f.example.clone(), f.side.to_owned()))
        .collect();
    in_process.sort();
    assert_eq!(fails, in_process);
}

/// A built-in kind diagnostic, at the boundary of this increment: plain ob
/// validate counts the binding whose target the embedded OpenAPI document
/// lacks and warns of it, and the embedding does not take that count. Both
/// paths agree on everything else, for both documents, and in process the
/// two read alike. This passes while the kind data count stays the CLI's;
/// once the embedding takes it, the last assertion becomes a comparison of
/// the count.
#[test]
fn a_built_in_kind_diagnostic_is_the_clis_alone() {
    let (fails, satisfies) = (kind_data("/notez"), kind_data("/notes"));
    assert_eq!(fails.len(), satisfies.len());
    let dir = Dir::new();
    let cli = dir.ob("kind.obi.json", fails.as_bytes(), &["-F", "json"]);
    let entry = cli.entry();
    assert_eq!(
        (cli.code, &entry["conclusion"]),
        (0, &serde_json::json!("conformant"))
    );
    assert_eq!(entry["failingKindData"], 1, "{entry}");
    let warned: Vec<_> = (cli.stderr.lines())
        .filter(|line| line.contains("kind's check"))
        .collect();
    assert_eq!(warned.len(), 1, "{}", cli.stderr);
    assert!(
        warned[0].starts_with("warning: the data of 1 binding fails its kind's check; "),
        "{}",
        cli.stderr
    );
    let cli = dir.ob("kind.obi.json", satisfies.as_bytes(), &["-F", "json"]);
    assert_eq!(cli.entry()["failingKindData"], 0);
    assert!(!cli.stderr.contains("kind's check"), "{}", cli.stderr);

    let (of_failing, _) = assert_equivalent("kind.obi.json", fails.as_bytes());
    let (of_satisfying, _) = assert_equivalent("kind.obi.json", satisfies.as_bytes());
    assert_eq!(summary(&of_failing), summary(&of_satisfying));
}

// ---- Diagnostic fidelity

/// Non-conformance and an unknown conformance stay apart, and the SDK's
/// findings stay whole where the CLI words them anew and groups them.
#[test]
fn the_sdk_findings_are_kept_where_the_cli_words_and_groups_them() {
    // One required at the root misses two members: the CLI says so in one
    // finding; the embedding keeps both, each with its member.
    let dir = Dir::new();
    let entry = dir
        .ob("package.obi.json", PACKAGE.as_bytes(), &["-F", "json"])
        .entry();
    assert_eq!(
        entry["findings"][0]["message"],
        r#"the document needs the fields "openbindings" and "operations""#
    );
    let outcome = embedded::validate(PACKAGE.as_bytes());
    let (report, _) = judged(&outcome);
    let mut members: Vec<_> = (report.findings.iter())
        .filter(|f| f.rule == "OBI-02" && f.keyword == Some("required"))
        .map(|f| match &f.details {
            Some(ValueProblemDetails::Required { member }) => member.as_str(),
            other => panic!("required without its member: {other:?}"),
        })
        .collect();
    members.sort_unstable();
    assert_eq!(members, ["openbindings", "operations"]);
    assert_eq!(report.conclusion, Conformance::NonConformant);
    assert!(report.evidence.values().any(|e| *e == Evidence::Violated));
    // A document past the depth limit is undetermined, not non-conformant:
    // every rule inconclusive for one cause, one CLI finding, and the SDK's
    // finding under each rule.
    let deep = too_deep();
    let entry = dir
        .ob("deep.obi.json", deep.as_bytes(), &["-F", "json"])
        .entry();
    assert_eq!(entry["findings"].as_array().unwrap().len(), 1);
    let outcome = embedded::validate(deep.as_bytes());
    let (report, external) = judged(&outcome);
    assert_eq!(report.conclusion, Conformance::Undetermined);
    assert!(external.is_none());
    assert_eq!(report.evidence.len(), 16);
    assert!(
        report
            .evidence
            .values()
            .all(|e| *e == Evidence::Inconclusive)
    );
    assert_eq!(report.findings.len(), 16);
    assert!(report.findings.iter().all(|f| f.code == "depth-limit"));
}

/// ob's admission limits, to the byte: the embedding admits what ob admits
/// and judges one byte more as ob does.
#[test]
fn admission_limits_are_obs_to_the_byte() {
    let limits = document_limits::json();
    assert_eq!(
        (limits.max_bytes, document_limits::BYTES),
        (75_497_472, 75_497_472)
    );
    assert_eq!(limits.max_nodes, 3_000_000);
    assert_eq!(
        limits.max_depth,
        openbindings::JsonLimits::default().max_depth
    );
    let mut bytes = br#"{"openbindings":"0.2.0","operations":{}}"#.to_vec();
    bytes.resize(document_limits::BYTES, b' ');
    let (outcome, _) = assert_equivalent("at-limit.obi.json", &bytes);
    assert_eq!(judged(&outcome).0.conclusion, Conformance::Conformant);
    drop(outcome);
    bytes.push(b' ');
    let (outcome, entry) = assert_equivalent("past-limit.obi.json", &bytes);
    let (report, _) = judged(&outcome);
    assert_eq!(report.conclusion, Conformance::Undetermined);
    assert!(!report.findings.is_empty());
    assert!(report.findings.iter().all(|f| f.code == "byte-limit"));
    assert_eq!(
        entry["findings"][0]["message"],
        "the document exceeds the admission limit of 72 MiB (75,497,472 bytes)"
    );
}

/// A control character in an operation key is no fault of itself; beneath
/// it, a finding's pointer reaches the embedding as it is, and the terminal
/// only escaped.
#[test]
fn control_characters_reach_the_embedding_raw_and_the_terminal_escaped() {
    let concluded = |bytes: &str| judged(&embedded::validate(bytes.as_bytes())).0.conclusion;
    assert_eq!(concluded(CONTROL), Conformance::Conformant);
    let raw = "/operations/a\u{7}b/summary";
    let (outcome, entry) =
        assert_equivalent("control-invalid.obi.json", CONTROL_INVALID.as_bytes());
    let (report, _) = judged(&outcome);
    assert_eq!(report.conclusion, Conformance::NonConformant);
    assert!(
        (report.findings.iter()).any(|f| f.location.as_ref().and_then(pointer) == Some(raw)),
        "{:?}",
        summary(&outcome)
    );
    let pointers: Vec<_> = (entry["findings"].as_array().unwrap().iter())
        .filter_map(|f| f["location"]["pointer"].as_str())
        .collect();
    assert!(pointers.contains(&raw), "{pointers:?}");
    let text = Dir::new().ob("control-invalid.obi.json", CONTROL_INVALID.as_bytes(), &[]);
    let stdout = String::from_utf8(text.stdout).unwrap();
    assert!(!stdout.contains('\u{7}'), "{stdout}");
    assert!(
        stdout.contains(&format!("(at {})", visible(raw))),
        "{stdout}"
    );
}

/// The external schemas the embedding gets are the CLI's: by byte in
/// process, by character at the terminal, from one location.
#[test]
fn external_schemas_are_the_clis_by_byte_and_by_character() {
    let (outcome, _) = assert_equivalent("shared.obi.json", SHARED.as_bytes());
    let Some(Ok(Externals {
        schemas,
        incomplete: false,
    })) = judged(&outcome).1
    else {
        panic!("{:?}", summary(&outcome));
    };
    let resources: Vec<_> = schemas.iter().map(|s| s.resource.as_str()).collect();
    assert_eq!(
        resources,
        [
            "https://schemas.example.com/common.json",
            "https://schemas.example.com/problem.json",
            "https://schemas.example.com/nested/when.json"
        ]
    );
    assert_eq!(
        schemas[0].references[0].0,
        "https://schemas.example.com/common.json#/$defs/date"
    );
    let (outcome, entry) = assert_equivalent("wide-line.obi.json", WIDE_LINE.as_bytes());
    let Some(Ok(Externals { schemas, .. })) = judged(&outcome).1 else {
        panic!("{:?}", summary(&outcome));
    };
    let (_, at) = &schemas[0].references[0];
    let column = &entry["externalSchemas"][0]["references"][0]["column"];
    // Three characters of three bytes each come before it on its line.
    assert_eq!(column.as_u64().unwrap() + 6, at.byte_column as u64);
}

/// Where ob's reference limits stop the SDK's reference report, the
/// embedding is told the external schemas are unknown; the CLI lists none
/// and warns of nothing, as in 8fbbb86. The fixture assumes the SDK judges
/// a schema of 150,000 subschemas conformant while ob's reference limit
/// (140,000 schema nodes) stops the report. The assumption held when the
/// candidate was run (review F3); the first assertion says so if it ever
/// does not.
#[test]
fn unknown_external_schemas_are_not_reported_as_none() {
    let properties: Vec<_> = (0..150_000).map(|i| format!(r#""p{i}":{{}}"#)).collect();
    let wide = format!(
        r#"{{"openbindings":"0.2.0","operations":{{}},"schemas":{{"Wide":{{"properties":{{{}}}}}}}}}"#,
        properties.join(",")
    );
    let outcome = embedded::validate(wide.as_bytes());
    let (report, external) = judged(&outcome);
    assert_eq!(
        report.conclusion,
        Conformance::Conformant,
        "fixture assumption"
    );
    assert!(
        matches!(external, Some(Err(_))),
        "fixture assumption: {:?}",
        summary(&outcome)
    );
    assert_equivalent("wide-schema.obi.json", wide.as_bytes());
}

// ---- Guard for the answer's assembly (trial/REVIEW.md R1)
//
// Append to the linked overlay's tests/validate_embedding.rs: it uses that
// file's `Dir`, `TASKS`, `FAILING_EXAMPLE`, `embedded` and `Outcome`. Expected
// to pass; it is a tripwire, not a regression test.

/// The answer is assembled twice, by `check_loaded` and by
/// `ob_validate_host::validate`. Every member plain `ob validate -F json`
/// gives a conformant document is placed here: the CLI's naming, compared
/// with an `Outcome` member by `assert_equivalent`, or the CLI's alone. A
/// member the CLI gains fails this until the consumer takes it or the
/// boundary names it.
#[test]
fn plain_validate_gives_no_member_the_consumer_has_not_placed() {
    // The argument as given: the CLI's naming, not a decision about bytes.
    const NAMING: [&str; 1] = ["document"];
    // `validation`, `external` and `failing_examples`.
    const COMPARED: [&str; 7] = [
        "specification",
        "conclusion",
        "rules",
        "findings",
        "findingsTruncated",
        "externalSchemas",
        "failingExampleValues",
    ];
    // Not taken in process (BOUNDARY.md, option A).
    const CLIS_ALONE: [&str; 1] = ["failingKindData"];
    let mut placed: Vec<&str> = [&NAMING[..], &COMPARED, &CLIS_ALONE].concat();
    placed.sort_unstable();
    for (name, bytes) in [
        ("tasks.obi.json", TASKS.as_bytes()),
        ("failing.obi.json", FAILING_EXAMPLE.as_bytes()),
    ] {
        assert!(
            matches!(
                embedded::validate(bytes),
                Outcome::Judged {
                    external: Some(_),
                    failing_examples: Some(_),
                    ..
                }
            ),
            "{name}: a conformant document expected"
        );
        let entry = Dir::new().ob(name, bytes, &["-F", "json"]).entry();
        let mut members: Vec<&str> = (entry.as_object().unwrap().keys())
            .map(String::as_str)
            .collect();
        members.sort_unstable();
        assert_eq!(members, placed, "{name}: {entry}");
    }
}
