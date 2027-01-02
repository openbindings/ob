//! `ob validate`, run as a user runs it. Where the draft's worked sessions
//! (surface/sessions.md) show validate's output, the expected text here is
//! theirs, byte for byte.
#[path = "support/job_contract.rs"]
mod job_contract;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
};

#[path = "support/warnings.rs"]
mod warnings;

const TASKS: &str = include_str!("fixtures/validate/tasks.obi.json");
const ACME: &str = include_str!("fixtures/validate/acme-tasks.obi.json");
const DRAFT: &str = include_str!("fixtures/validate/draft.obi.json");
const PAGE: &str = include_str!("fixtures/validate-page.txt");

/// The sample, line for line, with its HTTP API under the built-in OpenAPI
/// 3.1 kind. Its source gives only the location of the description, which
/// the kind does not fetch, so the targets of its bindings go unchecked.
fn built_in_tasks() -> String {
    let sample: serde_json::Value = serde_json::from_str(TASKS).unwrap();
    let http_kind = sample["sources"]["httpApi"]["kind"].as_str().unwrap();
    [
        (r#""data": { "origin": "#, r#""data": { "location": "#),
        (
            r##"{ "target": "#/paths/~1tasks/post" }"##,
            r#"{ "path": "/tasks", "method": "post" }"#,
        ),
        (
            r##"{ "target": "#/paths/~1tasks/get" }"##,
            r#"{ "path": "/tasks", "method": "get" }"#,
        ),
        (
            r##"{ "target": "#/paths/~1tasks~1{id}~1complete/post" }"##,
            r#"{ "path": "/tasks/{id}/complete", "method": "post" }"#,
        ),
    ]
    .into_iter()
    .fold(
        TASKS.replace(http_kind, "local.openapi-3.1.r4"),
        |tasks, (sample, built_in)| {
            assert!(tasks.contains(sample), "{sample}");
            tasks.replace(sample, built_in)
        },
    )
}

/// A working directory holding the sessions' documents.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ob-validate-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let dir = Self(path);
        dir.write("tasks.obi.json", TASKS);
        dir.write("acme-tasks.obi.json", ACME);
        dir.write("draft.obi.json", DRAFT);
        dir
    }

    fn write(&self, name: &str, text: impl AsRef<[u8]>) {
        fs::write(self.0.join(name), text).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
        command
            .args(args)
            .current_dir(&self.0)
            .env("OB_CONFIG_DIR", self.0.join("config"))
            .env("NO_COLOR", "1");
        command
    }

    /// Standard output, standard error and the exit status, apart.
    fn run(&self, args: &[&str]) -> Run {
        self.run_with(args, b"")
    }

    fn run_with(&self, args: &[&str], stdin: &[u8]) -> Run {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(stdin).unwrap();
        let output = child.wait_with_output().unwrap();
        warnings::check(&output.stdout, &output.stderr);
        Run {
            code: output.status.code().unwrap(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }

    /// Standard output and standard error interleaved, as a terminal shows
    /// them (the sessions' console blocks), and the exit status.
    fn console(&self, args: &[&str]) -> (String, i32) {
        let (mut reader, writer) = std::io::pipe().unwrap();
        let mut command = self.command(args);
        command
            .stdin(Stdio::null())
            .stdout(writer.try_clone().unwrap())
            .stderr(writer);
        let mut child = command.spawn().unwrap();
        drop(command);
        let mut text = String::new();
        reader.read_to_string(&mut text).unwrap();
        (text, child.wait().unwrap().code().unwrap())
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug)]
struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.stdout).unwrap()
    }
}

// ---- The sessions, byte for byte

/// J5 at a terminal. Choice 77 adds the hint after a field an operation does
/// not have that no did-you-mean answers, which the session predates.
const DRAFT_TEXT: &str = r##"draft.obi.json:6:7: OBI-02: "summary" is not a field OpenBindings defines for an operation (at /operations/createTask/summary)
hint: ob help obi lists an operation's fields
draft.obi.json:12:27: OBI-12: "#/schemas/Tasks" identifies no schema (at /operations/createTask/output/$ref)
hint: did you mean #/schemas/Task?
draft.obi.json:23:16: OBI-02: a source must be an object (at /sources/httpApi)
draft.obi.json:27:20: OBI-06: "createTsk" is not a key in operations (at /bindings/createTask.http/operation)
hint: did you mean createTask?
draft.obi.json: non-conformant, 4 findings (OpenBindings 0.2.0, revision ca72aff)
"##;

/// J5's standard output: its findings and result, the hints apart.
fn draft_stdout() -> String {
    DRAFT_TEXT
        .lines()
        .filter(|line| !line.starts_with("hint: "))
        .map(|line| format!("{line}\n"))
        .collect()
}

/// J5's standard error: the hints.
const DRAFT_HINTS: &str = "hint: ob help obi lists an operation's fields\nhint: did you mean #/schemas/Task?\nhint: did you mean createTask?\n";

const DRAFT_JSON: &str = r##"{
  "formatVersion": 1,
  "documents": [
    {
      "document": "draft.obi.json",
      "specification": { "release": "0.2.0", "revision": "ca72aff" },
      "conclusion": "non-conformant",
      "rules": {
        "OBI-01": "met",
        "OBI-02": "violated",
        "OBI-03": "met",
        "OBI-04": "met",
        "OBI-05": "met",
        "OBI-06": "violated",
        "OBI-07": "met",
        "OBI-08": "met",
        "OBI-09": "met",
        "OBI-10": "met",
        "OBI-11": "met",
        "OBI-12": "violated",
        "OBI-13": "met",
        "OBI-14": "met",
        "OBI-15": "met",
        "OBI-16": "met"
      },
      "findings": [
        {
          "rule": "OBI-02",
          "status": "violated",
          "code": "schema-mismatch",
          "location": { "pointer": "/operations/createTask/summary", "line": 6, "column": 7, "offset": 99 },
          "message": "\"summary\" is not a field OpenBindings defines for an operation"
        },
        {
          "rule": "OBI-12",
          "status": "violated",
          "code": "reference-target",
          "location": { "pointer": "/operations/createTask/output/$ref", "line": 12, "column": 27, "offset": 297 },
          "message": "\"#/schemas/Tasks\" identifies no schema",
          "suggestion": "#/schemas/Task"
        },
        {
          "rule": "OBI-02",
          "status": "violated",
          "code": "schema-mismatch",
          "location": { "pointer": "/sources/httpApi", "line": 23, "column": 16, "offset": 539 },
          "message": "a source must be an object"
        },
        {
          "rule": "OBI-06",
          "status": "violated",
          "code": "unknown-operation",
          "location": { "pointer": "/bindings/createTask.http/operation", "line": 27, "column": 20, "offset": 624 },
          "message": "\"createTsk\" is not a key in operations",
          "suggestion": "createTask"
        }
      ],
      "findingsTruncated": false
    }
  ],
  "warnings": []
}
"##;

#[test]
fn session_j5_checks_documents_with_locations() {
    let dir = Dir::new();
    assert_eq!(
        dir.console(&["validate", "tasks.obi.json"]),
        (
            "tasks.obi.json: conformant (OpenBindings 0.2.0, revision ca72aff)\n".to_owned(),
            0
        )
    );
    assert_eq!(
        dir.console(&["validate", "draft.obi.json"]),
        (DRAFT_TEXT.to_owned(), 1)
    );
    assert_eq!(
        dir.console(&["validate", "draft.obi.json", "-q"]),
        (String::new(), 1)
    );
    assert_eq!(
        dir.console(&["validate", "draft.obi.json", "-F", "json"]),
        (format!("{DRAFT_HINTS}{DRAFT_JSON}"), 1)
    );
    // --examples adds to the document check (choice 67): a draft gets its
    // findings and result, which says what was not checked, and exits 1.
    assert_eq!(
        dir.console(&["validate", "draft.obi.json", "--examples"]),
        (
            DRAFT_TEXT.replace("4 findings (", "4 findings; examples not checked ("),
            1
        )
    );
    let several = ["acme-tasks.obi.json", "draft.obi.json", "tasks.obi.json"];
    let (text, code) = dir.console(&[&["validate"], &several[..]].concat());
    assert_eq!(
        text,
        format!(
            "acme-tasks.obi.json: conformant (OpenBindings 0.2.0, revision ca72aff)\n{DRAFT_TEXT}tasks.obi.json: conformant (OpenBindings 0.2.0, revision ca72aff)\n"
        )
    );
    assert_eq!(code, 1);
    let run = dir.run(&[&["validate", "-F", "json"], &several[..]].concat());
    assert_eq!(run.code, 1);
    let documents: Vec<_> = run.json()["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| format!("{}={}", d["document"], d["conclusion"]))
        .collect();
    assert_eq!(
        documents,
        [
            r#""acme-tasks.obi.json"="conformant""#,
            r#""draft.obi.json"="non-conformant""#,
            r#""tasks.obi.json"="conformant""#
        ]
    );
}

#[test]
fn session_j6_checks_values() {
    let dir = Dir::new();
    let create = ["validate", "tasks.obi.json", "--operation", "createTask"];
    assert_eq!(
        dir.console(&[&create[..], &["--input", r#"{"title":"Plan"}"#]].concat()),
        ("createTask\n  input 1    satisfies\n".to_owned(), 0)
    );
    assert_eq!(
        dir.console(&[&create[..], &["--input", r#"{"title":5}"#]].concat()),
        (
            "createTask\n  input 1    fails\n             at /title: type: 5 is not a string\nhint: correct the input value at the reported location to meet the schema of createTask\n"
                .to_owned(),
            1
        )
    );
    let (text, code) = dir.console(&[
        "validate",
        "tasks.obi.json",
        "--operation",
        "acme.tasks.createTask",
        "--input",
        r#"{"title":"Plan"}"#,
        "--output",
        r#"{"id":"t_7","title":"Plan","done":false}"#,
        "--output",
        r#"{"problem":"quota exceeded"}"#,
        "--output",
        r#"{"id":"t_8"}"#,
    ]);
    assert_eq!(
        text,
        "createTask (identified by its alias acme.tasks.createTask)
  input 1    satisfies
  output 1   satisfies
  output 2   satisfies
  output 3   fails
             at /: required: \"title\" is missing; in anyOf/0 at /, the closest of 2 failing alternatives
hint: correct the output value at the reported location to meet the schema of createTask
"
    );
    assert_eq!(code, 1);
}

#[test]
fn session_j7_checks_examples() {
    let dir = Dir::new();
    assert_eq!(
        dir.console(&["validate", "tasks.obi.json", "--examples"]),
        (
            "createTask
  example basic, input    satisfies
  example basic, output   satisfies
tasks.obi.json: conformant; 2 example values satisfy their schemas (OpenBindings 0.2.0, revision ca72aff)
"
            .to_owned(),
            0
        )
    );
}

/// Choice 67: the release gate of J14, the rules, the kind data and the
/// examples in one run, which was refused (exit 2). Each result is said on
/// the one result line, and the exit status is the most serious.
#[test]
fn kinds_and_examples_combine_in_one_run() {
    let dir = Dir::new();
    dir.write("tasks.obi.json", built_in_tasks());
    let (text, code) = dir.console(&["validate", "tasks.obi.json", "--kinds", "--examples"]);
    // The kind check's warning follows the result line (S2).
    assert!(
        text.contains(
            "createTask
  example basic, input    satisfies
  example basic, output   satisfies
tasks.obi.json: conformant; 2 kind checks without a verdict; 2 example values satisfy their schemas (OpenBindings 0.2.0, revision ca72aff)
warning: the target of each of 3 bindings in tasks.obi.json was not checked: "
        ),
        "{text}"
    );
    // example.mcp@1 is described by no provider here: no verdict.
    assert_eq!(code, 4);
    let run = dir.run(&[
        "validate",
        "tasks.obi.json",
        "--kinds",
        "--examples",
        "-F",
        "json",
    ]);
    let entry = &run.json()["documents"][0];
    let tasks: serde_json::Value = serde_json::from_str(TASKS).unwrap();
    let parts = ["sources", "bindings"].map(|map| tasks[map].as_object().unwrap().len());
    assert_eq!(
        entry["kinds"].as_array().unwrap().len(),
        parts[0] + parts[1]
    );
    assert_eq!(entry["examples"].as_array().unwrap().len(), 2);
    assert_eq!(
        dir.console(&["validate", "draft.obi.json", "--kinds", "--examples"]),
        (
            DRAFT_TEXT.replace(
                "4 findings (",
                "4 findings; kind data and examples not checked ("
            ),
            1
        )
    );
    // --examples --operation still limits the examples to one operation.
    let (text, _) = dir.console(&[
        "validate",
        "tasks.obi.json",
        "--kinds",
        "--examples",
        "--operation",
        "listTasks",
    ]);
    assert!(
        text.contains("listTasks\n  no examples\ntasks.obi.json: conformant; 2 kind checks without a verdict; no examples (OpenBindings 0.2.0, revision ca72aff)\nwarning: "),
        "{text}"
    );
}

#[test]
fn session_j12_checks_a_new_document() {
    let dir = Dir::new();
    dir.write(
        "billing.obi.json",
        "{\n  \"openbindings\": \"0.2.0\",\n  \"name\": \"Billing\",\n  \"version\": \"0.1.0\",\n  \"operations\": {}\n}\n",
    );
    assert_eq!(
        dir.console(&["validate", "billing.obi.json"]),
        (
            "billing.obi.json: conformant (OpenBindings 0.2.0, revision ca72aff)\n".to_owned(),
            0
        )
    );
}

/// tasks.obi.json as J14 edits it: a binding naming its operation by an
/// alias, and createTask's example output trimmed.
fn edited_in_j14(operation: &str) -> String {
    let edited = TASKS
        .replace(
            r#""output": { "id": "t_1", "title": "Plan the release", "done": false }"#,
            r#""output": { "id": "t_1" }"#,
        )
        .replace(
            "      \"idempotent\": true\n    }\n  },\n  \"dependencies\"",
            &format!(
                "      \"idempotent\": true\n    }},\n    \"listTasks.mcp\": {{\n      \"operation\": \"{operation}\",\n      \"source\": \"mcpServer\",\n      \"data\": {{ \"tools\": \"list_tasks\" }}\n    }}\n  }},\n  \"dependencies\""
            ),
        );
    assert_ne!(edited, TASKS);
    edited
}

#[test]
fn session_j14_hints_an_alias_and_warns_about_examples() {
    let dir = Dir::new();
    dir.write("tasks.obi.json", edited_in_j14("acme.tasks.listTasks"));
    assert_eq!(
        dir.console(&["validate", "tasks.obi.json"]),
        (
            r#"tasks.obi.json:98:20: OBI-06: "acme.tasks.listTasks" is not a key in operations (at /bindings/listTasks.mcp/operation)
hint: acme.tasks.listTasks is an alias of listTasks; bindings name operations by key
tasks.obi.json: non-conformant, 1 finding (OpenBindings 0.2.0, revision ca72aff)
"#
            .to_owned(),
            1
        )
    );
    dir.write("tasks.obi.json", edited_in_j14("listTasks"));
    assert_eq!(
        dir.console(&["validate", "tasks.obi.json"]),
        (
            "tasks.obi.json: conformant (OpenBindings 0.2.0, revision ca72aff)\nwarning: an example value fails its schema; ob validate tasks.obi.json --examples lists it\n".to_owned(),
            0
        )
    );
    assert_eq!(
        dir.console(&["validate", "tasks.obi.json", "--examples"]),
        (
            "createTask
  example basic, input    satisfies
  example basic, output   fails
                          tasks.obi.json:21:21: required: \"title\" is missing; in anyOf/0 at /, the closest of 2 failing alternatives (at /)
tasks.obi.json: conformant; 1 of 2 example values fails its schema (OpenBindings 0.2.0, revision ca72aff)
hint: correct the output value at the reported location to meet the schema of createTask
"
            .to_owned(),
            1
        )
    );
    // Under -q the warning is not printed, and it never changes the status.
    assert_eq!(
        dir.console(&["validate", "tasks.obi.json", "-q"]),
        (String::new(), 0)
    );
    // The pointer is within the example's value; line, column and offset
    // are the document's, where an editor or a CI annotation finds it.
    let text = edited_in_j14("listTasks");
    let at = text.find(r#""output": { "id": "t_1" }"#).unwrap() + r#""output": "#.len();
    let line = text[..at].lines().count();
    let column = text[..at].rsplit('\n').next().unwrap().chars().count() + 1;
    let run = dir.run(&["validate", "tasks.obi.json", "--examples", "-F", "json"]);
    let problem = &run.json()["documents"][0]["examples"][1]["problems"][0];
    assert_eq!(
        problem["location"],
        serde_json::json!({"pointer": "", "line": line, "column": column, "offset": at})
    );
}

/// tasks.obi.json as J18 edits it: Task's dueDate references a shared
/// schema, and, once bundled, carries it.
fn edited_in_j18(bundled: bool) -> String {
    let mut document: serde_json::Value = serde_json::from_str(TASKS).unwrap();
    let reference = "https://schemas.example.com/common/date.json";
    document["schemas"]["Task"]["properties"]["dueDate"] = serde_json::json!({ "$ref": reference });
    if bundled {
        document["schemas"]["date"] = serde_json::json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$id": reference,
            "type": "string",
            "format": "date"
        });
    }
    document.to_string()
}

#[test]
fn session_j18_names_an_external_schema_it_never_fetches() {
    let dir = Dir::new();
    let check = [
        "validate",
        "tasks.obi.json",
        "--operation",
        "listTasks",
        "--output",
        r#"[{"id":"t_1","title":"Plan","dueDate":"2026-11-02"}]"#,
    ];
    dir.write("tasks.obi.json", edited_in_j18(false));
    let warned = "tasks.obi.json: conformant (OpenBindings 0.2.0, revision ca72aff)
warning: tasks.obi.json references a schema it does not contain
  https://schemas.example.com/common/date.json (at /schemas/Task/properties/dueDate/$ref)
hint: ob bundle tasks.obi.json embeds it
";
    assert_eq!(
        dir.console(&["validate", "tasks.obi.json"]),
        (warned.to_owned(), 0)
    );
    assert_eq!(
        dir.console(&check),
        (
            "listTasks
  output 1   no-verdict (resource-unavailable): the evaluator could not reach https://schemas.example.com/common/date.json, which the document does not contain
hint: ob bundle tasks.obi.json embeds it
"
            .to_owned(),
            4
        )
    );
    dir.write("tasks.obi.json", edited_in_j18(true));
    assert_eq!(
        dir.console(&["validate", "tasks.obi.json"]),
        (
            "tasks.obi.json: conformant (OpenBindings 0.2.0, revision ca72aff)\n".to_owned(),
            0
        )
    );
    assert_eq!(
        dir.console(&check),
        ("listTasks\n  output 1   satisfies\n".to_owned(), 0)
    );
    // Someone tidying the schemas removes date by hand. Task still names it
    // by its $id, so the reference is an external one again (choice 66).
    let mut tidied: serde_json::Value = serde_json::from_str(&edited_in_j18(true)).unwrap();
    tidied["schemas"].as_object_mut().unwrap().remove("date");
    dir.write("tasks.obi.json", tidied.to_string());
    assert_eq!(
        dir.console(&["validate", "tasks.obi.json"]),
        (warned.to_owned(), 0)
    );
}

/// Choice 66: one warning for each external schema, naming it and each of
/// its references, resolved against any enclosing $id; one hint after them
/// all; nothing under -q; externalSchemas in a conformant document's JSON
/// entry, always present there, and absent from one that does not conform.
#[test]
fn each_external_schema_is_named_with_its_references() {
    let dir = Dir::new();
    dir.write(
        "shared.obi.json",
        r##"{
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
}"##,
    );
    let run = dir.run(&["validate", "shared.obi.json"]);
    assert_eq!(run.code, 0);
    assert_eq!(
        run.stdout,
        "shared.obi.json: conformant (OpenBindings 0.2.0, revision ca72aff)\n"
    );
    assert_eq!(
        run.stderr,
        "warning: shared.obi.json references a schema it does not contain
  https://schemas.example.com/common.json#/$defs/date (at /operations/a/input/$ref)
  https://schemas.example.com/common.json (at /operations/b/input/$ref)
warning: shared.obi.json references a schema it does not contain
  https://schemas.example.com/problem.json (at /operations/a/output/$ref)
warning: shared.obi.json references a schema it does not contain
  https://schemas.example.com/nested/when.json (at /schemas/Nested/properties/when/$ref)
hint: ob bundle shared.obi.json embeds them
"
    );
    assert_eq!(dir.run(&["validate", "shared.obi.json", "-q"]).stderr, "");
    let run = dir.run(&["validate", "shared.obi.json", "-F", "json"]);
    assert!(run.stderr.starts_with("warning: "), "{run:?}");
    let schemas = &run.json()["documents"][0]["externalSchemas"];
    assert_eq!(schemas.as_array().unwrap().len(), 3);
    assert_eq!(schemas[0]["uri"], "https://schemas.example.com/common.json");
    // The location of the reference's value, as a finding's is.
    let text = fs::read_to_string(dir.0.join("shared.obi.json")).unwrap();
    let offset = text
        .find(r#""https://schemas.example.com/common.json" }"#)
        .unwrap();
    assert_eq!(
        schemas[0]["references"][1],
        serde_json::json!({"pointer": "/operations/b/input/$ref", "line": 8, "column": 31, "offset": offset})
    );
    assert_eq!(
        schemas[2]["uri"],
        "https://schemas.example.com/nested/when.json"
    );
    // A document with none lists none; one that does not conform has no
    // external schemas to speak of, since its references mean nothing (§10).
    let json = dir
        .run(&[
            "validate",
            "acme-tasks.obi.json",
            "draft.obi.json",
            "-F",
            "json",
        ])
        .json();
    assert_eq!(
        json["documents"][0]["externalSchemas"],
        serde_json::json!([])
    );
    assert!(json["documents"][1].get("externalSchemas").is_none());
    // Standard input is named by its placeholder in the hint (STYLE S6).
    let shared = fs::read(dir.0.join("shared.obi.json")).unwrap();
    let run = dir.run_with(&["validate", "-"], &shared);
    assert!(
        run.stderr
            .starts_with("warning: <stdin> references a schema it does not contain\n"),
        "{run:?}"
    );
    assert!(
        run.stderr
            .ends_with("hint: ob bundle '<obi>' embeds them\n"),
        "{run:?}"
    );
}

// ---- Result words and exit statuses

const VALUES: &str = r#"{
  "openbindings": "0.2.0",
  "operations": {
    "named": { "input": { "type": "object", "required": ["n"] } },
    "pattern": { "input": { "type": "string", "pattern": "\\p{Foo}" } },
    "lookbehind": { "input": { "type": "string", "pattern": "(?<=a)b" } },
    "external": { "input": { "$ref": "https://example.com/thing.json" } },
    "open": {}
  }
}"#;

#[test]
fn every_result_word_for_values_with_its_exit_status() {
    let dir = Dir::new();
    dir.write("values.obi.json", VALUES);
    let value = |operation: &str, input: &str| {
        dir.run(&[
            "validate",
            "values.obi.json",
            "--operation",
            operation,
            "--input",
            input,
        ])
    };
    let cases = [
        ("named", r#"{"n":1}"#, 0, "  input 1    satisfies\n"),
        (
            "named",
            "{}",
            1,
            "  input 1    fails\n             at /: required: \"n\" is missing\n",
        ),
        (
            "pattern",
            r#""x""#,
            4,
            "  input 1    undefined (invalid-pattern): the regular expression is invalid: the Unicode property name or value is invalid (schema at /operations/pattern/input/pattern)\n",
        ),
        (
            "lookbehind",
            r#""b""#,
            1,
            "  input 1    fails\n             at /: pattern: the string does not match the pattern (?<=a)b\n",
        ),
        (
            "external",
            "{}",
            4,
            "  input 1    no-verdict (resource-unavailable): the evaluator could not reach https://example.com/thing.json, which the document does not contain\n",
        ),
        ("open", "{}", 4, "  input 1    no-schema\n"),
    ];
    for (operation, input, code, result) in cases {
        let run = value(operation, input);
        assert_eq!(run.code, code, "{operation}: {run:?}");
        assert_eq!(run.stdout, format!("{operation}\n{result}"), "{operation}");
    }
    assert_eq!(value("lookbehind", r#""ab""#).code, 0);
    // A definite failure outranks no verdict within one run.
    let run = dir.run(&[
        "validate",
        "values.obi.json",
        "--operation",
        "named",
        "--input",
        "1",
        "--output",
        "1",
    ]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.stdout.contains("  output 1   no-schema\n"), "{run:?}");
}

#[test]
fn examples_report_every_word_and_no_schema_leaves_the_status() {
    let dir = Dir::new();
    dir.write(
        "examples.obi.json",
        r#"{
  "openbindings": "0.2.0",
  "operations": {
    "b": {
      "input": { "type": "integer" },
      "examples": { "two": { "input": null }, "one": { "input": 1, "output": null } }
    },
    "a": { "examples": { "only": { "input": {} } } }
  }
}"#,
    );
    // Operations and their examples in document order, as ob show and ob
    // operation list give them, not sorted by key.
    let (text, code) = dir.console(&["validate", "examples.obi.json", "--examples"]);
    assert_eq!(
        text,
        "b
  example two, input     fails
                         examples.obi.json:6:39: type: null is not an integer (at /)
  example one, input     satisfies
  example one, output    no-schema
a
  example only, input    no-schema
examples.obi.json: conformant; 1 of 4 example values fails its schema (OpenBindings 0.2.0, revision ca72aff)
hint: add the output schema to operation b before checking output values
hint: correct the input value at the reported location to meet the schema of b
hint: add the input schema to operation a before checking input values
"
    );
    assert_eq!(code, 1);
    // One operation's examples; no-schema alone exits 0.
    assert_eq!(
        dir.console(&[
            "validate",
            "examples.obi.json",
            "--examples",
            "--operation",
            "a"
        ]),
        (
            "a\n  example only, input    no-schema\nexamples.obi.json: conformant; 1 example value has no schema (OpenBindings 0.2.0, revision ca72aff)\nhint: add the input schema to operation a before checking input values\n"
                .to_owned(),
            0
        )
    );
    assert_eq!(
        dir.console(&[
            "validate",
            "tasks.obi.json",
            "--examples",
            "--operation",
            "acme.tasks.listTasks"
        ]),
        (
            "listTasks\n  no examples\ntasks.obi.json: conformant; no examples (OpenBindings 0.2.0, revision ca72aff)\n"
                .to_owned(),
            0
        )
    );
    // Several documents: each operation is named with its document.
    let (text, code) = dir.console(&[
        "validate",
        "tasks.obi.json",
        "acme-tasks.obi.json",
        "--examples",
    ]);
    assert_eq!(
        text,
        "tasks.obi.json: createTask
  example basic, input    satisfies
  example basic, output   satisfies
tasks.obi.json: conformant; 2 example values satisfy their schemas (OpenBindings 0.2.0, revision ca72aff)
acme-tasks.obi.json: conformant; no examples (OpenBindings 0.2.0, revision ca72aff)
"
    );
    assert_eq!(code, 0);
    let run = dir.run(&["validate", "examples.obi.json", "--examples", "-F", "json"]);
    let results = &run.json()["documents"][0]["examples"];
    assert_eq!(results.as_array().unwrap().len(), 4);
    assert_eq!(
        results[3],
        serde_json::json!({"operation": "a", "example": "only", "side": "input", "outcome": "no-schema"})
    );
}

/// e2e3-newcomer C3: the document's name starts its operations' lines
/// exactly when several documents are checked. Each document's values,
/// listed before its result line, share one column (e2e3-dogfood C9).
/// e2e3-ci C8: a document whose examples were not checked is marked
/// not-checked in JSON, as in the document check.
#[test]
fn examples_label_and_align_one_way_across_documents() {
    let dir = Dir::new();
    dir.write(
        "long.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"a":{"examples":{"a-much-longer-key":{"input":1}}}}}"#,
    );
    dir.write(
        "none.obi.json",
        r#"{"openbindings":"0.2.0","operations":{}}"#,
    );
    assert_eq!(
        dir.console(&["validate", "none.obi.json", "--examples"]),
        (
            "none.obi.json: conformant; no examples (OpenBindings 0.2.0, revision ca72aff)\n"
                .to_owned(),
            0
        )
    );
    let (text, code) = dir.console(&[
        "validate",
        "tasks.obi.json",
        "long.obi.json",
        "none.obi.json",
        "--examples",
    ]);
    assert_eq!(
        text,
        "tasks.obi.json: createTask
  example basic, input    satisfies
  example basic, output   satisfies
tasks.obi.json: conformant; 2 example values satisfy their schemas (OpenBindings 0.2.0, revision ca72aff)
long.obi.json: a
  example a-much-longer-key, input    no-schema
long.obi.json: conformant; 1 example value has no schema (OpenBindings 0.2.0, revision ca72aff)
hint: add the input schema to operation a before checking input values
none.obi.json: conformant; no examples (OpenBindings 0.2.0, revision ca72aff)
"
    );
    assert_eq!(code, 0);
    for args in [
        &["validate", "missing.obi.json", "--examples", "-F", "json"][..],
        &[
            "validate",
            "missing.obi.json",
            "--operation",
            "a",
            "--input",
            "1",
            "-F",
            "json",
        ],
    ] {
        let run = dir.run(args);
        assert_eq!(run.code, 2);
        assert_eq!(
            run.json()["documents"][0],
            serde_json::json!({
                "document": "missing.obi.json",
                "conclusion": "not-checked",
                "error": {"code": "ERR_DOCUMENT_UNREADABLE", "message": "missing.obi.json does not exist", "details": [], "reason": "not-found"}
            })
        );
    }
}

/// A document nested past the SDK's default admission depth: undetermined.
fn too_deep() -> String {
    format!(
        r#"{{"openbindings":"0.2.0","operations":{{"a":{{"input":{}{}}}}}}}"#,
        "[".repeat(10_001),
        "]".repeat(10_001)
    )
}

#[test]
fn every_document_status_and_the_most_serious_wins() {
    let dir = Dir::new();
    dir.write(
        "v03.obi.json",
        r#"{"openbindings":"0.3.0","operations":{}}"#,
    );
    dir.write("deep.obi.json", too_deep());
    let documents = [
        ("tasks.obi.json", 0),
        ("draft.obi.json", 1),
        ("missing.obi.json", 2),
        ("v03.obi.json", 3),
        ("deep.obi.json", 4),
    ];
    let rank = |code: i32| [0, 2, 4, 3, 1][code as usize];
    for (document, code) in documents {
        assert_eq!(
            dir.run(&["validate", document, "-q"]).code,
            code,
            "{document}"
        );
    }
    for (first, a) in documents {
        for (second, b) in documents {
            let expected = if rank(a) >= rank(b) { a } else { b };
            let run = dir.run(&["validate", first, second, "-q"]);
            assert_eq!(run.code, expected, "{first} {second}");
            assert!(run.stdout.is_empty());
        }
    }
    let all: Vec<_> = documents.iter().map(|(d, _)| *d).collect();
    assert_eq!(dir.run(&[&["validate"], &all[..]].concat()).code, 2);
    // Each document's line or error says what happened to it.
    let run = dir.run(&[
        "validate",
        "missing.obi.json",
        "v03.obi.json",
        "deep.obi.json",
    ]);
    assert_eq!(
        run.stderr,
        "error: missing.obi.json does not exist (ERR_DOCUMENT_UNREADABLE)
hint: check the path, or run ob init missing.obi.json to start a new document
error: v03.obi.json declares OpenBindings 0.3.0, outside the 0.2 line this ob reads, so it is not checked (ERR_UNSUPPORTED_VERSION)
hint: ob help documents says which versions this ob reads
hint: reduce the nesting to stay within the admission limit of 10,000 levels. ob help documents gives the limits
"
    );
    assert!(run.stdout.ends_with(
        "deep.obi.json: conformance undetermined, 1 finding (OpenBindings 0.2.0, revision ca72aff)\n"
    ));
    assert!(run.stdout.starts_with(
        "deep.obi.json:1:10049: OBI-01 to OBI-16: the document nests deeper than the admission limit of 10,000 levels\n"
    ));
    // In JSON, a document not checked keeps its place with its error.
    let run = dir.run(&["validate", "missing.obi.json", "v03.obi.json", "-F", "json"]);
    let documents = &run.json()["documents"];
    assert_eq!(
        documents[0],
        serde_json::json!({
            "document": "missing.obi.json",
            "conclusion": "not-checked",
            "error": {"code": "ERR_DOCUMENT_UNREADABLE", "message": "missing.obi.json does not exist", "details": [], "reason": "not-found"}
        })
    );
    assert_eq!(documents[1]["error"]["code"], "ERR_UNSUPPORTED_VERSION");
    assert_eq!(run.code, 2);
}

/// A document past an admission limit is inconclusive under every rule for
/// one reason: one finding, on one line that names the rules, not fourteen
/// identical lines (e2e2-ci) or JSON findings (e2e3-ci F5); the rules member
/// still gives each rule's evidence. The limit reads as ob help documents
/// gives it (e2e3-ci C11), and every command that cannot read the document
/// says so in one sentence (e2e3-ci C7).
#[test]
fn one_cause_under_every_rule_is_one_line() {
    let dir = Dir::new();
    dir.write("deep.obi.json", too_deep());
    let wide = format!(
        r#"{{"openbindings":"0.2.0","operations":{{}},"x-wide":[{}0]}}"#,
        "0,".repeat(3_000_000)
    );
    dir.write("wide.obi.json", wide);
    let run = dir.run(&["validate", "deep.obi.json", "wide.obi.json"]);
    assert_eq!(
        run.stdout,
        "deep.obi.json:1:10049: OBI-01 to OBI-16: the document nests deeper than the admission limit of 10,000 levels
deep.obi.json: conformance undetermined, 1 finding (OpenBindings 0.2.0, revision ca72aff)
wide.obi.json:1:6000038: OBI-01 to OBI-16: the document exceeds the admission limit of 3,000,000 JSON values
wide.obi.json: conformance undetermined, 1 finding (OpenBindings 0.2.0, revision ca72aff)
"
    );
    assert_eq!(run.code, 4);
    let json = dir.run(&["validate", "wide.obi.json", "-F", "json"]).json();
    let entry = &json["documents"][0];
    let findings = entry["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(
        (&findings[0]["rule"], &findings[0]["code"]),
        (&"OBI-01".into(), &"node-limit".into())
    );
    let rules = entry["rules"].as_object().unwrap();
    assert_eq!(rules.len(), 16);
    assert!(rules.values().all(|status| status == "inconclusive"));
    // Findings that differ in more than their rule stay apart (J5).
    let run = dir.run(&["validate", "draft.obi.json"]);
    assert_eq!(run.stdout.lines().count(), 5, "{}", run.stdout);
}

/// e2e4-ci F10: one finding for each rule at each place. The derived
/// schema's required, which the SDK reports once for each member missing,
/// is one finding naming every member; two rules at one place stay two,
/// since section 10 (and section 8.1's table for a missing openbindings)
/// makes both.
#[test]
fn one_finding_for_each_rule_at_each_place() {
    let dir = Dir::new();
    dir.write("package.obi.json", "{\n  \"name\": \"not-an-obi\"\n}\n");
    dir.write(
        "parts.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"":{}},"bindings":{"b":{}}}"#,
    );
    let run = dir.run(&["validate", "package.obi.json", "parts.obi.json"]);
    assert_eq!(
        run.stdout,
        r#"package.obi.json:1:1: OBI-02: the document needs the fields "openbindings" and "operations" (at /)
package.obi.json:1:1: OBI-03: the document has no field "openbindings", which declares its version (at /)
package.obi.json: non-conformant, 2 findings (OpenBindings 0.2.0, revision ca72aff)
parts.obi.json:1:39: OBI-02: an operation does not satisfy the derived JSON Schema's minLength (at /operations/)
parts.obi.json:1:39: OBI-04: A name must be a nonempty string. (at /operations/)
parts.obi.json:1:62: OBI-02: a binding needs the fields "operation" and "source" (at /bindings/b)
parts.obi.json: non-conformant, 3 findings (OpenBindings 0.2.0, revision ca72aff)
"#
    );
    assert_eq!(run.code, 1);
    let json = dir
        .run(&["validate", "package.obi.json", "-F", "json"])
        .json();
    let findings: Vec<_> = json["documents"][0]["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| format!("{} {}", f["rule"], f["message"]))
        .collect();
    assert_eq!(
        findings,
        [
            r#""OBI-02" "the document needs the fields \"openbindings\" and \"operations\"""#,
            r#""OBI-03" "the document has no field \"openbindings\", which declares its version""#,
        ]
    );
}

/// e2e4-newcomer F4: a field the part's table does not list read "has no
/// field", as if it were missing; and an OpenAPI description given to
/// validate or show gave no direction, where fetch gives the route: ob
/// source add --from what was given.
#[test]
fn an_openapi_description_gets_fetchs_route_and_its_fields_read_as_undefined() {
    let dir = Dir::new();
    let mail = "{\n  \"openapi\": \"3.1.0\",\n  \"info\": {\"title\": \"Mail\", \"version\": \"1.0.0\"},\n  \"paths\": {}\n}\n";
    dir.write("mail-openapi.json", mail);
    let route = |file: &str| {
        format!(
            "hint: it is an OpenAPI description, which a source of an OBI can stand for:\n    ob source add '<obi>' '<key>' --from {file}\n"
        )
    };
    let run = dir.run(&["validate", "mail-openapi.json"]);
    assert_eq!(run.code, 1);
    assert_eq!(
        run.stdout,
        r#"mail-openapi.json:1:1: OBI-02: the document needs the fields "openbindings" and "operations" (at /)
mail-openapi.json:1:1: OBI-03: the document has no field "openbindings", which declares its version (at /)
mail-openapi.json:2:3: OBI-02: "openapi" is not a field OpenBindings defines for the document (at /openapi)
mail-openapi.json:3:3: OBI-02: "info" is not a field OpenBindings defines for the document (at /info)
mail-openapi.json:4:3: OBI-02: "paths" is not a field OpenBindings defines for the document (at /paths)
mail-openapi.json: non-conformant, 5 findings (OpenBindings 0.2.0, revision ca72aff)
"#
    );
    assert_eq!(run.stderr, route("mail-openapi.json"));
    assert_eq!(dir.run(&["validate", "-q", "mail-openapi.json"]).stderr, "");
    let run = dir.run(&["show", "mail-openapi.json"]);
    assert_eq!(run.code, 0);
    assert!(
        run.stderr.ends_with(&route("mail-openapi.json")),
        "{}",
        run.stderr
    );
    let run = dir.run_with(&["show", "-"], mail.as_bytes());
    assert!(run.stderr.ends_with(&route("-")), "{}", run.stderr);
    // A document that declares a version is an OBI, however it is wrong.
    dir.write(
        "hybrid.obi.json",
        r#"{"openbindings":"0.2.0","openapi":"3.1.0","operations":{}}"#,
    );
    assert_eq!(
        dir.run(&["validate", "hybrid.obi.json"]).stderr,
        "hint: correct the reported OBI-02 violation at /openapi and run ob validate again\n"
    );
}

#[test]
fn values_and_examples_need_a_conformant_document() {
    let dir = Dir::new();
    dir.write("deep.obi.json", too_deep());
    dir.write(
        "v03.obi.json",
        r#"{"openbindings":"0.3.0","operations":{}}"#,
    );
    let values =
        |document: &str| dir.run(&["validate", document, "--operation", "a", "--input", "{}"]);
    let run = values("draft.obi.json");
    assert_eq!(run.code, 3);
    assert_eq!(
        run.stderr,
        "error: draft.obi.json is non-conformant (OBI-02, OBI-06, OBI-12), so values cannot be checked against it (ERR_DOCUMENT_NON_CONFORMANT)\n  draft.obi.json:6:7: OBI-02: \"summary\" is not a field OpenBindings defines for an operation (at /operations/createTask/summary)\n  3 other findings\nhint: ob validate draft.obi.json lists the findings\n"
    );
    let run = values("deep.obi.json");
    assert_eq!(run.code, 4);
    assert!(
        run.stderr
            .starts_with("error: deep.obi.json is undetermined (OBI-01, OBI-02,"),
        "{run:?}"
    );
    assert!(
        run.stderr.contains("(ERR_DOCUMENT_UNDETERMINED)\n"),
        "{run:?}"
    );
    assert_eq!(values("v03.obi.json").code, 3);
    assert_eq!(values("missing.obi.json").code, 2);
    // Examples belong to the document check (choice 67): an undetermined
    // document gets its result, no verdict, and its examples go unchecked.
    let run = dir.run(&["validate", "deep.obi.json", "--examples", "-F", "json"]);
    assert_eq!(run.code, 4);
    let entry = &run.json()["documents"][0];
    assert_eq!(entry["conclusion"], "undetermined");
    assert!(entry.get("examples").is_none() && entry.get("error").is_none());
    let run = dir.run(&["validate", "deep.obi.json", "--examples"]);
    assert!(
        run.stdout.ends_with(
            "deep.obi.json: conformance undetermined, 1 finding; examples not checked (OpenBindings 0.2.0, revision ca72aff)\n"
        ),
        "{run:?}"
    );
}

#[test]
fn bad_values_and_names_are_bad_arguments() {
    let dir = Dir::new();
    let check = |args: &[&str]| {
        dir.run(
            &[
                &["validate", "tasks.obi.json", "--operation", "createTask"],
                args,
            ]
            .concat(),
        )
    };
    for (args, error) in [
        (
            &["--input", r#"{"title":"secret-value""#][..],
            "error: --input is not JSON: expected a comma or the end of the container at byte 23\nhint: correct the JSON at the reported byte\n",
        ),
        (
            &["--input", "{}", "--input", "nope"][..],
            "error: --input 2 is not JSON: expected true, false or null at byte 1\nhint: --input '\"<text>\"' gives a JSON string\n",
        ),
        (
            &["--output", "@absent.json"][..],
            "error: --output file absent.json does not exist\nhint: give the path of an existing file\n",
        ),
    ] {
        let run = check(args);
        assert_eq!((run.code, run.stderr.as_str()), (2, error), "{args:?}");
        assert!(run.stdout.is_empty());
        assert!(!run.stderr.contains("secret-value"));
        // A bad argument is not a document left unchecked: -F json prints
        // no report at all (STYLE S12), not an empty documents array.
        let run = check(&[args, &["-F", "json"]].concat());
        assert_eq!((run.code, run.stderr.as_str()), (2, error), "{args:?}");
        assert_eq!(run.stdout, "", "{args:?}");
    }
    let run = dir.run(&[
        "validate",
        "tasks.obi.json",
        "--operation",
        "acme.task.listTasks",
        "--output",
        "[]",
    ]);
    assert_eq!(run.code, 2);
    assert_eq!(
        run.stderr,
        "error: no operation named \"acme.task.listTasks\" in tasks.obi.json (ERR_OPERATION_NOT_FOUND)\nhint: did you mean acme.tasks.listTasks, an alias of listTasks?\n"
    );
    let run = dir.run(&[
        "validate",
        "tasks.obi.json",
        "--operation",
        "craeteTask",
        "--input",
        "{}",
    ]);
    assert_eq!(
        run.stderr.lines().nth(1),
        Some("hint: did you mean createTask?")
    );
    // The argument grammar refuses before anything is read.
    for args in [
        &["validate", "tasks.obi.json", "--input", "{}"][..],
        &["validate", "tasks.obi.json", "--operation", "createTask"],
        &[
            "validate",
            "tasks.obi.json",
            "draft.obi.json",
            "--operation",
            "createTask",
            "--examples",
        ],
        &["validate", "tasks.obi.json", "--examples", "--input", "{}"],
        &[
            "validate",
            "tasks.obi.json",
            "--kinds",
            "--operation",
            "createTask",
            "--input",
            "{}",
        ],
        &["validate", "-", "--operation", "createTask", "--input", "-"],
    ] {
        let run = dir.run(args);
        assert_eq!(run.code, 2, "{args:?}");
        assert!(run.stdout.is_empty());
    }
}

#[test]
fn an_unknown_operation_with_no_close_name_lists_the_operations() {
    // As every name that identifies nothing (ob help documents, Names), in
    // values mode and with --examples alike; the JSON message is the
    // error's sentence, and the keys are text detail lines.
    let dir = Dir::new();
    let listed = "error: no operation named \"zzzz\" in tasks.obi.json; it has 4 operations (ERR_OPERATION_NOT_FOUND)\n  createTask\n  listTasks\n  completeTask\n  notifications.send\nhint: choose a listed operation or give the document that declares the intended operation\n";
    for args in [
        &["--input", "{}"][..],
        &["--examples"],
        &["--examples", "-F", "json"],
    ] {
        let run = dir.run(&[&["validate", "tasks.obi.json", "--operation", "zzzz"], args].concat());
        assert_eq!((run.code, run.stderr.as_str()), (2, listed), "{args:?}");
    }
    let json = dir
        .run(&[
            "validate",
            "tasks.obi.json",
            "--operation",
            "zzzz",
            "--examples",
            "-F",
            "json",
        ])
        .json();
    // The Operation Invoker's code, as ob invoke gives it: validate
    // identifies an operation as that interface does (choice 74).
    // The names the text lists below it are its details (choice 79).
    let expected = serde_json::json!({
        "code": "ERR_OPERATION_NOT_FOUND",
        "message": "no operation named \"zzzz\" in tasks.obi.json; it has 4 operations",
        "details": ["createTask", "listTasks", "completeTask", "notifications.send"]
    });
    assert_eq!(json["documents"][0]["error"], expected);
    let values = dir
        .run(&[
            "validate",
            "tasks.obi.json",
            "--operation",
            "zzzz",
            "--input",
            "{}",
            "-F",
            "json",
        ])
        .json();
    assert_eq!(values["documents"][0]["error"], expected);
    // ob help interfaces names the code for this failure, and ob has no
    // code of its own for it.
    let topic = dir.run(&["help", "interfaces"]).stdout;
    assert!(
        topic.contains(
            "or ob validate --operation, is the Operation Invoker's\nERR_OPERATION_NOT_FOUND."
        ) && !topic.contains("ERR_UNKNOWN_OPERATION"),
        "{topic}"
    );
}

/// Where a command takes an operation's name, a part's or a reference's
/// shape of one is told the name, in the form the argument takes, never
/// taken for it; and a name a third of whose length is more than three
/// edits from another is no typo of it (R4, choice 79).
#[test]
fn an_operation_in_a_parts_shape_is_told_its_name() {
    let dir = Dir::new();
    for (typed, meant) in [
        ("operations/listTasks", "listTasks"),
        ("#/operations/createTask", "createTask"),
        ("/operations/createTask/input", "createTask"),
        (
            "operations/acme.tasks.listTasks",
            "acme.tasks.listTasks, an alias of listTasks",
        ),
    ] {
        let hint = format!("hint: did you mean {meant}?\n");
        for args in [
            &[
                "validate",
                "tasks.obi.json",
                "--operation",
                typed,
                "--input",
                "{}",
            ][..],
            &["invoke", "tasks.obi.json", typed, "--preflight"],
            &[
                "compat",
                "tasks.obi.json",
                "tasks.obi.json",
                "--operation",
                typed,
            ],
        ] {
            let run = dir.run(args);
            assert_eq!(run.code, 2, "{args:?}: {}", run.stderr);
            let pull = if args[0] == "invoke" {
                "hint: ob source pull tasks.obi.json --check lists anything the sources leave out\n"
            } else {
                ""
            };
            assert_eq!(
                run.stderr,
                format!(
                    "error: no operation named {} in tasks.obi.json (ERR_OPERATION_NOT_FOUND)\n{hint}{pull}",
                    serde_json::to_string(typed).unwrap()
                ),
                "{args:?}"
            );
        }
    }
    dir.write(
        "long.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"delete_file_api_files__file_id__delete":{}}}"#,
    );
    let run = dir.run(&[
        "validate",
        "long.obi.json",
        "--operation",
        "get_file_api_files__file_id__get",
        "--input",
        "{}",
    ]);
    assert_eq!(run.code, 2);
    assert!(!run.stderr.contains("did you mean"), "{}", run.stderr);
}

#[test]
fn kinds_checks_conformance_then_gives_each_unsupported_entry_no_verdict() {
    let dir = Dir::new();
    dir.write("empty", r#"{"openbindings":"0.2.0","operations":{}}"#);
    let empty = dir.run(&["validate", "empty", "--kinds", "-F", "json"]);
    assert_eq!(empty.code, 0);
    assert_eq!(empty.json()["documents"][0]["kinds"], serde_json::json!([]));

    dir.write("tasks.obi.json", built_in_tasks());
    let unchecked = dir.run(&["validate", "tasks.obi.json", "--kinds", "-F", "json"]);
    assert_eq!(unchecked.code, 4);
    let report = unchecked.json();
    let entry = &report["documents"][0];
    assert_eq!(entry["conclusion"], "conformant");
    let kinds = entry["kinds"].as_array().unwrap();
    assert_eq!(kinds.len(), 6);
    for part in ["source", "binding"] {
        assert!(kinds.iter().any(|row| row["part"] == part));
    }
    assert!(
        kinds
            .iter()
            .all(|row| if row["kind"] == "local.openapi-3.1.r4" {
                row["outcome"] == "satisfies" && row["provider"] == "built-in"
            } else {
                row["outcome"] == "no-verdict" && row["reason"] == "kind-unsupported"
            })
    );
    // Entries in document order, members in section 5's order.
    let order: Vec<_> = kinds
        .iter()
        .map(|row| row["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        order,
        [
            "httpApi",
            "mcpServer",
            "createTask.http",
            "createTask.mcp",
            "listTasks.http",
            "completeTask.http"
        ]
    );
    // The member names of the row for `key`, as written.
    let members = |key: &str| -> Vec<&str> {
        let text = &unchecked.stdout;
        let at = text.find(&format!("\"key\": \"{key}\"")).unwrap();
        let start = text[..at].rfind('{').unwrap();
        let end = at + text[at..].find("\n        }").unwrap();
        text[start..end]
            .lines()
            .filter_map(|line| line.trim().strip_prefix('"')?.split_once('"'))
            .map(|(name, _)| name)
            .collect()
    };
    // Choice 79: a no-verdict entry carries where it is, as its line does.
    assert_eq!(
        members("mcpServer"),
        [
            "part", "key", "kind", "outcome", "reason", "message", "location"
        ]
    );
    let mcp = kinds.iter().find(|row| row["key"] == "mcpServer").unwrap();
    assert_eq!(mcp["location"]["pointer"], "/sources/mcpServer");
    assert!(mcp["location"]["line"].as_u64().unwrap() > 1);
    assert_eq!(
        members("httpApi"),
        ["part", "key", "kind", "provider", "outcome"]
    );
    // A no-verdict entry is located like a finding (R7), in prose words.
    // The warning follows the result line (S2).
    let (text, code) = dir.console(&["validate", "tasks.obi.json", "--kinds"]);
    assert_eq!(code, 4);
    assert_eq!(
        text,
        "tasks.obi.json:66:18: example.mcp@1: source data: no verdict (kind-unsupported): no provider describes example.mcp@1 (at /sources/mcpServer)
tasks.obi.json:80:23: example.mcp@1: binding data: no verdict (kind-unsupported): no provider describes example.mcp@1 (at /bindings/createTask.mcp)
tasks.obi.json: conformant; 2 kind checks without a verdict (OpenBindings 0.2.0, revision ca72aff)
warning: the target of each of 3 bindings in tasks.obi.json was not checked: source httpApi holds a description this ob cannot read (openbindings.openapi.document-retrieval-unimplemented)
  binding createTask.http (at /bindings/createTask.http/data/path)
  binding listTasks.http (at /bindings/listTasks.http/data/path)
  binding completeTask.http (at /bindings/completeTask.http/data/path)
hint: --from embeds a copy. Check where calls will go after redirects. A preview with --dry-run makes no edit. Applying fetches the URL again:
    ob source add tasks.obi.json httpApi --from https://api.example.com/openapi.json --replace
hint: run ob kind to list available kinds or register a delegate for it with ob provider add
"
    );
}

/// Choice 76: the report carries each kind of warning the check prints, in
/// the order printed, its details apart: plain, with --kinds, and for a run
/// that also holds a document it could not check. The harness checks the
/// entries against the lines (tests/support/warnings.rs).
#[test]
fn the_report_carries_every_warning_the_check_printed() {
    let dir = Dir::new();
    let remote = |path: &str| {
        serde_json::json!({"operation": "read", "source": "remote",
            "data": {"path": format!("/{path}"), "method": "get"}})
    };
    let mut document = serde_json::json!({
        "openbindings": "0.2.0",
        "operations": {
            "remove": {"input": {"type": "string"}},
            "read": {
                "input": {"$ref": "https://schemas.example.com/note.json#/$defs/a"},
                "output": {"$ref": "https://schemas.example.com/note.json#/$defs/b"}
            },
            "count": {"output": {"type": "string"}, "examples": {"basic": {"output": 1}}}
        },
        "sources": {
            "embedded": {"kind": "local.openapi-3.1.r4", "data": {"document": {
                "openapi": "3.1.0", "info": {"title": "Tasks", "version": "1"},
                "paths": {"/tasks/{id}": {"delete": {
                    "parameters": [{"in": "path", "name": "id", "required": true,
                        "schema": {"type": "string"}}],
                    "responses": {"204": {"description": "Removed"}}
                }}}
            }}},
            "remote": {"kind": "local.openapi-3.1.r4",
                "data": {"location": "https://api.example.com/openapi.json"}},
            "other": {"kind": "example.mcp@1"}
        },
        "bindings": {
            "remove.embedded": {"operation": "remove", "source": "embedded",
                "data": {"path": "/tasks/{id}", "method": "delete"}},
            "read.remote": remote("notes"),
            "read.again": remote("again")
        }
    });
    let write = |name: &str, document: &serde_json::Value| dir.write(name, document.to_string());
    write("notes", &document);
    document["sources"]["embedded"]["data"] = serde_json::json!(5);
    write("plain", &document);
    let found = |args: &[&str], code: i32| {
        let run = dir.run(&[args, &["-F", "json"]].concat());
        assert_eq!(run.code, code, "{run:?}");
        satisfies_report_schema(&run);
        warnings::check(run.stdout.as_bytes(), run.stderr.as_bytes())
    };
    let example = |name: &str| {
        format!("an example value fails its schema; ob validate {name} --examples lists it")
    };
    let external = |name: &str| format!("{name} references a schema it does not contain");
    assert_eq!(
        found(&["validate", "plain"], 0),
        [
            "the data of 1 source fails its kind's check; ob validate plain --kinds lists it",
            &example("plain"),
            &external("plain"),
        ]
    );
    let entries = run_json(&dir, "plain");
    assert_eq!(
        entries["warnings"][2]["details"],
        serde_json::json!([
            "https://schemas.example.com/note.json#/$defs/a (at /operations/read/input/$ref)",
            "https://schemas.example.com/note.json#/$defs/b (at /operations/read/output/$ref)"
        ])
    );
    // With --kinds: the delegates ob could not ask, then what the kinds
    // left unchecked or no call can take.
    let delegates = dir.0.join("config").join("delegates");
    fs::create_dir_all(&delegates).unwrap();
    fs::write(delegates.join("stray.obi"), "{}").unwrap();
    fs::write(delegates.join("d_0001.obi"), "damaged").unwrap();
    let unbound = job_contract::invoke();
    fs::write(
        delegates.join("d_0002.obi"),
        format!("{{\"jobs\":[\"invoke\"],\"preferences\":{{}}}}\n{unbound}"),
    )
    .unwrap();
    // As ob writes its store: the user's alone.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &std::path::Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(&delegates, 0o700);
        mode(&delegates.join("d_0001.obi"), 0o600);
        mode(&delegates.join("d_0002.obi"), 0o600);
    }
    let kinds = [
        format!(
            "ignored {}: its name is not a registration ID, so ob did not write it",
            delegates.join("stray.obi").display()
        ),
        format!(
            "skipped registration d_0001: {} is not a valid registration record",
            delegates.join("d_0001.obi").display()
        ),
        "provider d_0002 could not be asked: no binding of its openbindings.kind-descriptor.listKinds uses a kind this ob invokes built in".to_owned(),
        "notes: binding remove.embedded's target takes an object as its input (the native HTTP request: path, query, header, cookie and body), but operation remove's input is a string, so no input satisfies both".to_owned(),
        "the target of each of 2 bindings in notes was not checked: source remote holds a description this ob cannot read (openbindings.openapi.document-retrieval-unimplemented)".to_owned(),
        example("notes"),
        external("notes"),
    ];
    assert_eq!(found(&["validate", "notes", "--kinds"], 4), kinds);
    // A run with a document not checked carries what it warned of the rest.
    assert_eq!(
        found(&["validate", "missing", "notes", "--kinds"], 2),
        kinds
    );
    // -q prints none of them, and no report (STYLE S11).
    let quiet = dir.run(&["validate", "notes", "--kinds", "-q", "-F", "json"]);
    assert_eq!(
        (quiet.code, quiet.stdout.as_str(), quiet.stderr.as_str()),
        (4, "", "")
    );
}

/// Every warning --kinds finds follows the result line, as the examples and
/// external-schema warnings do, and the hint comes last (STYLE S2): the
/// kind's warnings first, as their clause leads the summary.
#[test]
fn kinds_warnings_follow_the_result_line() {
    let dir = Dir::new();
    let artifact = serde_json::json!({
        "openapi": "3.1.0",
        "info": {"title": "Tasks", "version": "1"},
        "paths": {"/tasks/{id}": {"delete": {
            "parameters": [{"in": "path", "name": "id", "required": true,
                "schema": {"type": "string"}}],
            "responses": {"204": {"description": "Removed"}}
        }}}
    });
    let document = serde_json::json!({
        "openbindings": "0.2.0",
        "operations": {
            "remove": {"input": {"type": "string"}},
            "read": {
                "output": {"$ref": "https://schemas.example.com/note.json"},
                "examples": {"basic": {"output": 1}}
            },
            "count": {
                "output": {"type": "string"},
                "examples": {"basic": {"output": 1}}
            }
        },
        "sources": {
            "embedded": {"kind": "local.openapi-3.1.r4", "data": {"document": artifact}},
            "remote": {"kind": "local.openapi-3.1.r4",
                "data": {"location": "https://api.example.com/openapi.json"}}
        },
        "bindings": {
            "remove.embedded": {"operation": "remove", "source": "embedded",
                "data": {"path": "/tasks/{id}", "method": "delete"}},
            "read.remote": {"operation": "read", "source": "remote",
                "data": {"path": "/notes", "method": "get"}}
        }
    });
    dir.write(
        "notes.obi.json",
        serde_json::to_string_pretty(&document).unwrap(),
    );
    let (text, code) = dir.console(&["validate", "notes.obi.json", "--kinds"]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(
        text,
        "notes.obi.json: conformant; 2 sources and 2 bindings satisfy their kinds' schemas (OpenBindings 0.2.0, revision ca72aff)
warning: notes.obi.json: binding remove.embedded's target takes an object as its input (the native HTTP request: path, query, header, cookie and body), but operation remove's input is a string, so no input satisfies both
hint: correct the binding input mapping or the operation input schema. ob kind local.openapi-3.1.r4 shows the input mapping
warning: binding read.remote's target in notes.obi.json was not checked: source remote holds a description this ob cannot read (openbindings.openapi.document-retrieval-unimplemented)
hint: --from embeds a copy. Check where calls will go after redirects. A preview with --dry-run makes no edit. Applying fetches the URL again:
    ob source add notes.obi.json remote --from https://api.example.com/openapi.json --replace
warning: an example value fails its schema; ob validate notes.obi.json --examples lists it
warning: notes.obi.json references a schema it does not contain
  https://schemas.example.com/note.json (at /operations/read/output/$ref)
hint: ob bundle notes.obi.json embeds it
"
    );
}

/// Kind data is checked once a document conforms (choice 60). One that does
/// not keeps its findings and status, and says its kind data was not
/// checked, so adding --kinds to a CI check never hides a finding.
#[test]
fn kinds_on_a_draft_keeps_its_findings_and_skips_the_kind_data() {
    let dir = Dir::new();
    let run = dir.run(&["validate", "draft.obi.json", "--kinds"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(
        run.stdout,
        draft_stdout().replace(
            "4 findings (OpenBindings",
            "4 findings; kind data not checked (OpenBindings"
        )
    );
    assert_eq!(run.stderr, DRAFT_HINTS);
    let run = dir.run(&["validate", "draft.obi.json", "--kinds", "-F", "json"]);
    assert_eq!(run.code, 1);
    let plain = dir.run(&["validate", "draft.obi.json", "-F", "json"]);
    assert_eq!(run.stdout, plain.stdout);
    assert!(run.json()["documents"][0].get("kinds").is_none());
    dir.write("too-deep", too_deep());
    let undetermined = dir.run(&["validate", "too-deep", "--kinds"]);
    assert_eq!(undetermined.code, 4);
    assert!(
        undetermined.stdout.contains("conformance undetermined, ")
            && undetermined.stdout.contains("; kind data not checked ("),
        "{undetermined:?}"
    );
}

#[test]
fn built_in_kind_checks_report_absolute_locations_on_the_original_document() {
    let dir = Dir::new();
    let mut contract: serde_json::Value = serde_json::from_str(&built_in_tasks()).unwrap();
    contract["bindings"]
        .as_object_mut()
        .unwrap()
        .retain(|_, b| b["source"] == "httpApi");
    contract["sources"]
        .as_object_mut()
        .unwrap()
        .remove("mcpServer");
    dir.write("builtin", serde_json::to_string_pretty(&contract).unwrap());
    assert_eq!(dir.run(&["validate", "builtin", "--kinds"]).code, 0);
    contract["bindings"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .next()
        .unwrap()["data"] = serde_json::json!({});
    dir.write("builtin", serde_json::to_string_pretty(&contract).unwrap());
    let result = dir.run(&["validate", "builtin", "--kinds", "-F", "json"]);
    assert_eq!(result.code, 1, "{}", result.stderr);
    let report = result.json();
    let failures = report["documents"][0]["kinds"].as_array().unwrap();
    let bad = failures.iter().find(|v| v["outcome"] == "fails").unwrap();
    let loc = &bad["problems"][0]["location"];
    assert_eq!(
        loc["pointer"],
        format!("/bindings/{}/data", bad["key"].as_str().unwrap())
    );
    assert!(loc["line"].as_u64().unwrap() > 1);
    // The result counts the failures of the sources and bindings checked,
    // never "1 of 1 source" (STYLE S7).
    // An entry fails its kind's check, its schema or a rule beyond it, such
    // as a target the embedded document must hold (choice 74).
    let run = dir.run(&["validate", "builtin", "--kinds"]);
    let result = run.stdout.lines().last().unwrap();
    assert_eq!(
        result,
        "builtin: conformant; of 1 source and 3 bindings, 1 fails its kind's check (OpenBindings 0.2.0, revision ca72aff)"
    );
    for binding in contract["bindings"].as_object_mut().unwrap().values_mut() {
        binding["data"] = serde_json::json!({});
    }
    dir.write("builtin", serde_json::to_string_pretty(&contract).unwrap());
    let run = dir.run(&["validate", "builtin", "--kinds"]);
    assert_eq!(
        run.stdout.lines().last().unwrap(),
        "builtin: conformant; of 1 source and 3 bindings, 3 fail their kinds' checks (OpenBindings 0.2.0, revision ca72aff)"
    );
}

/// A document whose source of the built-in kind embeds its OpenAPI document,
/// with one binding for the GET of each path given: one the document lacks
/// satisfies the kind's schema and fails its check.
fn embedded(paths: &[&str]) -> serde_json::Value {
    let artifact = serde_json::json!({
        "openapi": "3.1.0",
        "info": {"title": "Notes", "version": "1"},
        "paths": {"/notes": {"get": {"responses": {"200": {"description": "The notes"}}}}}
    });
    let bindings: serde_json::Map<_, _> = paths
        .iter()
        .enumerate()
        .map(|(i, path)| {
            (
                format!("list.{i}"),
                serde_json::json!({"operation": "list", "source": "api",
                    "data": {"path": path, "method": "get"}}),
            )
        })
        .collect();
    serde_json::json!({
        "openbindings": "0.2.0",
        "operations": {"list": {}},
        "sources": {"api": {"kind": "local.openapi-3.1.r4", "data": {"document": artifact}}},
        "bindings": bindings
    })
}

#[test]
fn a_target_the_embedded_document_lacks_fails_the_kinds_check() {
    let dir = Dir::new();
    let document = embedded(&["/notes", "/nowhere"]);
    dir.write("target", serde_json::to_string_pretty(&document).unwrap());
    let run = dir.run(&["validate", "target", "--kinds"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(
        run.stdout.lines().collect::<Vec<_>>(),
        [
            "target:14:17: local.openapi-3.1.r4: binding data: the embedded OpenAPI document has no path /nowhere (at /bindings/list.1/data/path)",
            "target: conformant; of 1 source and 2 bindings, 1 fails its kind's check (OpenBindings 0.2.0, revision ca72aff)",
        ]
    );
}

// ---- Did-you-mean inside findings (choice 74)

/// One finding of each rule a did-you-mean follows, each name one edit from
/// a name that would meet the rule.
const TYPOS: &str = r##"{
  "openbindings": "0.2.0",
  "operations": {
    "getTask": {
      "aliases": ["acme.getTask"],
      "output": {"$ref": "#/schemas/Tsak"},
      "exmaples": {}
    },
    "listTasks": {"output": {"$ref": "#/schemas/Tsak/properties/id"}}
  },
  "sources": {"httpApi": {"kind": "example.echo@1"}},
  "bindings": {
    "getTask.http": {"operation": "getTsak", "source": "httpAPI"},
    "listTasks.http": {"operation": "acme.getTask", "source": "httpApi"}
  },
  "dependencies": {"reader": {"operation": "listTask"}},
  "schemas": {"Task": {"type": "object", "properties": {"id": {"type": "string"}}}}
}
"##;

/// Round nine (D3): one edit turns any name of one character into any other,
/// so Z, the schema that holds the reference, says nothing of Q.
#[test]
fn a_name_with_nothing_in_common_is_not_suggested() {
    let dir = Dir::new();
    dir.write(
        "dym.obi.json",
        r##"{"openbindings":"0.2.0","operations":{"a":{"input":{"$ref":"#/schemas/Z"}}},"schemas":{"Z":{"$ref":"#/schemas/Q"}}}"##,
    );
    assert_eq!(
        dir.console(&["validate", "dym.obi.json"]),
        (
            "dym.obi.json:1:100: OBI-12: \"#/schemas/Q\" identifies no schema (at /schemas/Z/$ref)\ndym.obi.json: non-conformant, 1 finding (OpenBindings 0.2.0, revision ca72aff)\nhint: correct the reported OBI-12 violation at /schemas/Z/$ref and run ob validate again\n".to_owned(),
            1
        )
    );
}

/// Two close names are no answer, the nearer one included: PaymentId was
/// PaymentIdent, three edits away, not Payment, two (e2e10-steward 14). For a
/// name typed, the nearest is named.
#[test]
fn a_finding_whose_name_is_close_to_two_asks_nothing() {
    let dir = Dir::new();
    dir.write(
        "two.obi.json",
        r##"{"openbindings":"0.2.0","operations":{"a":{"input":{"$ref":"#/schemas/PaymentId"}},"getA1":{},"getA2":{}},"sources":{"s":{"kind":"k"}},"bindings":{"b":{"operation":"getA3","source":"s"}},"schemas":{"Payment":{},"PaymentIdent":{}}}"##,
    );
    let (text, code) = dir.console(&["validate", "two.obi.json"]);
    assert_eq!(code, 1);
    assert!(!text.contains("did you mean"), "{text}");
    let run = dir.run(&["validate", "two.obi.json", "-F", "json"]);
    satisfies_report_schema(&run);
    assert!(!run.stdout.contains("suggestion"), "{}", run.stdout);
    let run = dir.run(&["show", "two.obi.json", "getA3"]);
    assert!(
        run.stderr.ends_with("\nhint: did you mean getA1?\n"),
        "{}",
        run.stderr
    );
}

#[test]
fn a_finding_whose_name_is_close_asks_did_you_mean() {
    let dir = Dir::new();
    dir.write("typos.obi.json", TYPOS);
    let (text, code) = dir.console(&["validate", "typos.obi.json"]);
    assert_eq!(code, 1);
    assert_eq!(
        text,
        r##"typos.obi.json:6:26: OBI-12: "#/schemas/Tsak" identifies no schema (at /operations/getTask/output/$ref)
hint: did you mean #/schemas/Task?
typos.obi.json:7:7: OBI-02: "exmaples" is not a field OpenBindings defines for an operation (at /operations/getTask/exmaples)
hint: did you mean examples?
typos.obi.json:9:38: OBI-12: "#/schemas/Tsak/properties/id" identifies no schema (at /operations/listTasks/output/$ref)
hint: did you mean #/schemas/Task/properties/id?
typos.obi.json:13:35: OBI-06: "getTsak" is not a key in operations (at /bindings/getTask.http/operation)
hint: did you mean getTask?
typos.obi.json:13:56: OBI-07: "httpAPI" is not a key in sources (at /bindings/getTask.http/source)
hint: did you mean httpApi?
typos.obi.json:14:37: OBI-06: "acme.getTask" is not a key in operations (at /bindings/listTasks.http/operation)
hint: acme.getTask is an alias of getTask; bindings name operations by key
typos.obi.json:16:44: OBI-08: "listTask" is not a key in operations (at /dependencies/reader/operation)
hint: did you mean listTasks?
typos.obi.json: non-conformant, 7 findings (OpenBindings 0.2.0, revision ca72aff)
"##
    );
    let json = dir
        .run(&["validate", "typos.obi.json", "-F", "json"])
        .json();
    let hinted: Vec<_> = json["documents"][0]["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let member = |name: &str| {
                f.get(name)
                    .and_then(|v| v.as_str())
                    .map(|v| format!("{name} {v}"))
            };
            format!(
                "{} {}",
                f["rule"].as_str().unwrap(),
                member("suggestion")
                    .or_else(|| member("operation"))
                    .unwrap_or_default()
            )
        })
        .collect();
    // The alias hint's operation and a did-you-mean's suggestion never meet
    // on one finding.
    assert_eq!(
        hinted,
        [
            "OBI-12 suggestion #/schemas/Task",
            "OBI-02 suggestion examples",
            "OBI-12 suggestion #/schemas/Task/properties/id",
            "OBI-06 suggestion getTask",
            "OBI-07 suggestion httpApi",
            "OBI-06 operation getTask",
            "OBI-08 suggestion listTasks",
        ]
    );
}

/// STYLE S6 (choice 75): an operation's unknown field idempotent is told
/// where the specification defines it. Only that field, on an operation: the
/// hint is no suggestion, so the JSON finding carries nothing more.
#[test]
fn an_idempotent_claim_on_an_operation_is_told_it_is_a_bindings() {
    let dir = Dir::new();
    dir.write(
        "claims.obi.json",
        r##"{
  "openbindings": "0.2.0",
  "operations": {
    "a": {"idempotent": true, "examples": {"e": {"idempotent": true}}},
    "b": {"idempotnt": true, "preference": 1},
    "c": {"x": {}, "idempotent": null, "input": {"idempotent": true}}
  },
  "sources": {"s": {"kind": "example.echo@1", "idempotent": true}},
  "bindings": {"a.s": {"operation": "a", "source": "s", "idempotent": true}},
  "dependencies": {"d": {"operation": "a", "idempotent": true}},
  "idempotent": true
}
"##,
    );
    let (text, code) = dir.console(&["validate", "claims.obi.json"]);
    assert_eq!(code, 1);
    assert_eq!(
        text,
        r##"claims.obi.json:4:11: OBI-02: "idempotent" is not a field OpenBindings defines for an operation (at /operations/a/idempotent)
hint: idempotent is a field of a binding
claims.obi.json:4:50: OBI-02: "idempotent" is not a field OpenBindings defines for an example (at /operations/a/examples/e/idempotent)
hint: ob help obi lists an operation's fields and an example's
claims.obi.json:5:11: OBI-02: "idempotnt" is not a field OpenBindings defines for an operation (at /operations/b/idempotnt)
claims.obi.json:5:30: OBI-02: "preference" is not a field OpenBindings defines for an operation (at /operations/b/preference)
claims.obi.json:6:11: OBI-02: "x" is not a field OpenBindings defines for an operation (at /operations/c/x)
claims.obi.json:6:20: OBI-02: "idempotent" is not a field OpenBindings defines for an operation (at /operations/c/idempotent)
hint: idempotent is a field of a binding
claims.obi.json:8:47: OBI-02: "idempotent" is not a field OpenBindings defines for a source (at /sources/s/idempotent)
claims.obi.json:10:44: OBI-02: "idempotent" is not a field OpenBindings defines for a dependency (at /dependencies/d/idempotent)
claims.obi.json:11:3: OBI-02: "idempotent" is not a field OpenBindings defines for the document (at /idempotent)
claims.obi.json: non-conformant, 9 findings (OpenBindings 0.2.0, revision ca72aff)
"##
    );
    let run = dir.run(&["validate", "claims.obi.json", "-F", "json"]);
    let hint = "hint: idempotent is a field of a binding\n";
    // The topic that lists the fields is hinted once, whatever asks for it
    // (STYLE S6).
    let hints =
        format!("{hint}hint: ob help obi lists an operation's fields and an example's\n{hint}");
    assert_eq!((run.code, run.stderr.as_str()), (1, hints.as_str()));
    for finding in run.json()["documents"][0]["findings"].as_array().unwrap() {
        let members: Vec<_> = finding.as_object().unwrap().keys().collect();
        assert_eq!(
            members,
            ["code", "location", "message", "rule", "status"],
            "{finding}"
        );
    }
    let quiet = dir.run(&["validate", "claims.obi.json", "-q"]);
    assert_eq!((quiet.code, quiet.stderr.as_str()), (1, ""));
}

/// A field an example does not have, with no did-you-mean, points to the
/// topic that lists an example's fields, as an operation's does, once
/// (choice 79); the topic lists them.
#[test]
fn an_unknown_example_field_points_to_the_topic_that_lists_them() {
    let dir = Dir::new();
    dir.write(
        "ex.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"a":{"examples":{"e":{"request":1,"inptu":2},"f":{"response":3}}}}}"#,
    );
    let (text, code) = dir.console(&["validate", "ex.obi.json"]);
    assert_eq!(code, 1);
    assert_eq!(
        text,
        r#"ex.obi.json:1:61: OBI-02: "request" is not a field OpenBindings defines for an example (at /operations/a/examples/e/request)
hint: ob help obi lists an example's fields
ex.obi.json:1:73: OBI-02: "inptu" is not a field OpenBindings defines for an example (at /operations/a/examples/e/inptu)
hint: did you mean input?
ex.obi.json:1:89: OBI-02: "response" is not a field OpenBindings defines for an example (at /operations/a/examples/f/response)
ex.obi.json: non-conformant, 3 findings (OpenBindings 0.2.0, revision ca72aff)
"#
    );
    let topic = dir.run(&["help", "obi"]).stdout;
    assert!(
        topic.contains(
            "its fields, all optional, are description, input and\n                 output"
        ),
        "{topic}"
    );
}

/// A keyword the SDK gives no fact for is worded from its value in the
/// schema, in text and in JSON alike, its code kept; a string checked is
/// never repeated (choice 77).
#[test]
fn value_problems_name_the_schemas_operand() {
    let dir = Dir::new();
    dir.write(
        "words.obi.json",
        r##"{"openbindings":"0.2.0","operations":{"a":{"input":{"properties":{
        "c":{"const":"required"},"m":{"multipleOf":3.0},"n":{"const":2},
        "p":{"$ref":"#/schemas/P"},"q":{"$ref":"https://example.com/q.json"},
        "u":{"uniqueItems":true}}}}},
        "schemas":{"P":{"pattern":"^x\\d\u0007$"},
        "Q":{"$id":"https://example.com/q.json","pattern":"^q$"}}}"##,
    );
    let input = r#"{"c":"s3cret","m":4,"n":3,"p":"s3cret","q":"s3cret","u":["s3cret","s3cret"]}"#;
    let args = [
        "validate",
        "words.obi.json",
        "--operation",
        "a",
        "--input",
        input,
    ];
    let run = dir.run(&args);
    assert_eq!(run.code, 1);
    assert_eq!(
        run.stdout,
        r"a
  input 1    fails
             at /c: const: the string is not the value the schema requires
             at /m: multipleOf: 4 is not a multiple of 3.0
             at /n: const: 3 is not the value the schema requires
             at /p: pattern: the string does not match the pattern ^x\d\u0007$
             at /q: pattern: the string does not match the pattern ^q$
             at /u: uniqueItems: the array has repeated items
"
    );
    assert!(!run.stdout.contains("s3cret"));
    let json = dir.run(&[&args[..], &["-F", "json"]].concat()).json();
    let problems = json["documents"][0]["results"][0]["problems"]
        .as_array()
        .unwrap();
    assert_eq!(problems[1]["code"], "multipleOf");
    assert_eq!(problems[1]["message"], "4 is not a multiple of 3.0");
    assert_eq!(problems[5]["message"], "the array has repeated items");
}

/// A reference to a schema of the document in another shape, as OpenAPI
/// writes one or a bare name, is told the reference that identifies it, never
/// taken for it, and only where that reference does, in the scope of an $id
/// around it (choice 77); so is a pointer's shape that lost its #, though not
/// a relative path, which may name a file (choice 79).
#[test]
fn a_reference_of_another_shape_is_told_the_one_that_identifies_its_schema() {
    let dir = Dir::new();
    dir.write(
        "shapes.obi.json",
        r##"{
  "openbindings": "0.2.0",
  "operations": {
    "a": {"input": {"$ref": "NewLoan"}},
    "b": {"input": {"$ref": "#/schema/NewLoan"}},
    "c": {"input": {"$ref": "#schemas/NewLoan"}},
    "d": {"input": {"$ref": "#/components/schemas/NewLoan"}},
    "e": {"input": {"$ref": "/schemas/NewLoan"}},
    "f": {"input": {"$ref": "/components/schemas/NewLoan"}},
    "none1": {"input": {"$ref": "newloan"}},
    "none2": {"input": {"$ref": "schemas/NewLoan"}},
    "none3": {"input": {"$ref": "#/components/schemas/Other"}},
    "none4": {"input": {"$ref": "#/components/schemas/NewLoan/properties"}},
    "none5": {"input": {"$id": "https://example.com/e.json", "$ref": "#/schema/NewLoan"}}
  },
  "schemas": {"NewLoan": {"type": "object", "properties": {}}}
}
"##,
    );
    let hint = "hint: did you mean #/schemas/NewLoan?\n";
    let run = dir.run(&["validate", "shapes.obi.json"]);
    assert_eq!((run.code, run.stderr.as_str()), (1, &*hint.repeat(6)));
    let run = dir.run(&["validate", "shapes.obi.json", "-F", "json"]);
    satisfies_report_schema(&run);
    let json = run.json();
    let findings = json["documents"][0]["findings"].as_array().unwrap();
    let found: Vec<_> = findings
        .iter()
        .map(|f| {
            let at = f["location"]["pointer"].as_str().unwrap();
            (at.split('/').nth(2).unwrap(), f["suggestion"].as_str())
        })
        .collect();
    let named = Some("#/schemas/NewLoan");
    assert_eq!(
        found,
        [
            ("a", named),
            ("b", named),
            ("c", named),
            ("d", named),
            ("e", named),
            ("f", named),
            ("none1", None),
            ("none2", None),
            ("none3", None),
            ("none4", None),
            ("none5", None),
        ]
    );
    assert_eq!(findings[0]["rule"], "OBI-11");
}

/// A suggestion is only ever a name that would meet the rule: never a field
/// the object already has, and never a reference the specification would
/// still find identifies no schema the document contains, as the SDK judges
/// it with the suggestion in place.
#[test]
fn a_did_you_mean_never_names_what_would_still_break_the_rule() {
    let dir = Dir::new();
    dir.write(
        "near.obi.json",
        r##"{
  "openbindings": "0.2.0",
  "operations": {
    "a": {"input": {"$ref": "#/schemas/Tsak/properties"}, "examples": {}, "exmaples": {}},
    "b": {"input": {"$id": "https://example.com/b.json", "properties": {"x": {"$ref": "#/schemas/Tsak"}}}},
    "c": {"input": {"$ref": "#/schemas/Tsak/required"}}
  },
  "schemas": {"Task": {"type": "object", "properties": {}, "required": []}}
}
"##,
    );
    let run = dir.run(&["validate", "near.obi.json"]);
    assert_eq!(run.code, 1);
    // exmaples is no suggestion's, so only the topic that lists the fields.
    assert_eq!(
        run.stderr, "hint: ob help obi lists an operation's fields\n",
        "{}",
        run.stdout
    );
    let json = dir.run(&["validate", "near.obi.json", "-F", "json"]).json();
    let findings = json["documents"][0]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 4, "{findings:?}");
    assert!(
        findings.iter().all(|f| f.get("suggestion").is_none()),
        "{findings:?}"
    );
}

/// Spaces are legal in keys. Encode the space in a URI fragment only.
/// Task and Tsa k are equally close to Tsak, so neither is suggested.
#[test]
fn suggestions_preserve_spaces_and_decline_ties() {
    let dir = Dir::new();
    dir.write(
        "near.obi.json",
        r##"{
  "openbindings": "0.2.0",
  "operations": {
    "renew loan": {},
    "list": {"output": {"$ref": "#/schemas/NewLoan"}},
    "get": {"output": {"$ref": "#/schemas/Tsak"}}
  },
  "sources": {"http api": {"kind": "k"}, "mcpServer": {"kind": "k"}},
  "bindings": {
    "a": {"operation": "renewLoan", "source": "httpApi"},
    "b": {"operation": "renewLoan", "source": "mcpSever"}
  },
  "dependencies": {"d": {"operation": "renewLoan"}},
  "schemas": {"New Loan": {}, "Task": {}, "Tsa k": {}}
}
"##,
    );
    let run = dir.run(&["validate", "near.obi.json", "-F", "json"]);
    let suggested: Vec<_> = run.json()["documents"][0]["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| Some((f["rule"].clone(), f.get("suggestion")?.clone())))
        .collect();
    assert_eq!(
        suggested,
        [
            (
                serde_json::json!("OBI-12"),
                serde_json::json!("#/schemas/New%20Loan")
            ),
            (serde_json::json!("OBI-06"), serde_json::json!("renew loan")),
            (serde_json::json!("OBI-07"), serde_json::json!("http api")),
            (serde_json::json!("OBI-06"), serde_json::json!("renew loan")),
            (serde_json::json!("OBI-07"), serde_json::json!("mcpServer")),
            (serde_json::json!("OBI-08"), serde_json::json!("renew loan"))
        ]
    );
}

/// Nor, for a binding, an operation that another binding through the same
/// source realizes (choice 78): get_items was renamed searchItems, and the
/// document that followed "did you mean get_item?" conformed, with two
/// bindings of get_item and none of searchItems (e2e10-writer 1, whose
/// get_items_v1 is four edits from get_item, past R4's three since choice 79).
#[test]
fn a_did_you_mean_never_names_an_operation_bound_through_the_same_source() {
    let dir = Dir::new();
    dir.write(
        "half.obi.json",
        r##"{
  "openbindings": "0.2.0",
  "operations": {"get_item": {}, "searchItems": {}, "list_orders": {}},
  "sources": {"s": {"kind": "k"}, "t": {"kind": "k"}},
  "bindings": {
    "get_item.s": {"operation": "get_item", "source": "s"},
    "get_items.s": {"operation": "get_items", "source": "s"},
    "get_items.t": {"operation": "get_items", "source": "t"},
    "list_orders.s": {"operation": "list_order", "source": "s"},
    "no-source": {"operation": "get_itm"}
  },
  "dependencies": {"d": {"operation": "get_items"}}
}
"##,
    );
    let run = dir.run(&["validate", "half.obi.json", "-F", "json"]);
    satisfies_report_schema(&run);
    let json = run.json();
    let suggested: Vec<_> = json["documents"][0]["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["code"] == "unknown-operation")
        .map(|f| {
            (
                f["location"]["pointer"].as_str().unwrap(),
                f["suggestion"].as_str(),
            )
        })
        .collect();
    assert_eq!(
        suggested,
        [
            ("/bindings/get_items.s/operation", None),
            ("/bindings/get_items.t/operation", Some("get_item")),
            ("/bindings/list_orders.s/operation", Some("list_orders")),
            ("/bindings/no-source/operation", Some("get_item")),
            ("/dependencies/d/operation", Some("get_item")),
        ]
    );
    // The one close name that remains is the suggestion.
    dir.write(
        "left.obi.json",
        r##"{"openbindings":"0.2.0","operations":{"getTask1":{},"getTask2":{}},"sources":{"s":{"kind":"k"}},"bindings":{"a":{"operation":"getTask1","source":"s"},"b":{"operation":"getTask","source":"s"}}}"##,
    );
    let (text, code) = dir.console(&["validate", "left.obi.json"]);
    assert_eq!(code, 1);
    assert!(text.contains("\nhint: did you mean getTask2?\n"), "{text}");
}

// ---- Plain validate's kind data warning (choice 74)

#[test]
fn plain_validate_warns_of_kind_data_that_fails_a_built_in_check() {
    let dir = Dir::new();
    let mut document = embedded(&["/notes", "/nowhere"]);
    dir.write("one", serde_json::to_string_pretty(&document).unwrap());
    // The result, the exit status and the findings are unchanged; the
    // warning follows the result line, as the examples warning does.
    assert_eq!(
        dir.console(&["validate", "one"]),
        (
            "one: conformant (OpenBindings 0.2.0, revision ca72aff)\nwarning: the data of 1 binding fails its kind's check; ob validate one --kinds lists it\n".to_owned(),
            0
        )
    );
    let entry = dir.run(&["validate", "one", "-F", "json"]).json()["documents"][0].clone();
    assert_eq!(entry["failingKindData"], 1, "{entry}");
    assert!(entry.get("kinds").is_none(), "{entry}");
    let quiet = dir.run(&["validate", "one", "-q"]);
    assert_eq!(
        (quiet.code, quiet.stdout.as_str(), quiet.stderr.as_str()),
        (0, "", "")
    );
    // Sources and bindings are counted apart, then together.
    document["sources"]["api"]["data"]["extra"] = serde_json::json!(1);
    document["bindings"]["list.0"]["data"] = serde_json::json!({});
    dir.write("many", serde_json::to_string_pretty(&document).unwrap());
    let run = dir.run(&["validate", "many"]);
    assert_eq!(
        (run.code, run.stderr.as_str()),
        (
            0,
            "warning: the data of 1 source and 1 binding fails their kinds' checks; ob validate many --kinds lists them\n"
        )
    );
    let entry = dir.run(&["validate", "many", "-F", "json"]).json()["documents"][0].clone();
    assert_eq!(entry["failingKindData"], 2, "{entry}");
    document["sources"]["api"]["data"]
        .as_object_mut()
        .unwrap()
        .remove("extra");
    document["bindings"]["list.1"]["data"] = serde_json::json!({});
    dir.write("bindings", serde_json::to_string_pretty(&document).unwrap());
    let run = dir.run(&["validate", "bindings"]);
    assert_eq!(
        run.stderr,
        "warning: the data of 2 bindings fails their kinds' checks; ob validate bindings --kinds lists them\n"
    );
    // With --kinds the entries are listed instead, and the count is not
    // taken; with --examples it still is.
    let listed = dir.run(&["validate", "bindings", "--kinds", "-F", "json"]);
    assert!(
        listed.json()["documents"][0]
            .get("failingKindData")
            .is_none()
    );
    assert!(!listed.stderr.contains("the data of"), "{}", listed.stderr);
    let examples = dir.run(&["validate", "bindings", "--examples", "-F", "json"]);
    assert_eq!(examples.json()["documents"][0]["failingKindData"], 2);
    // A document read from standard input is named by its placeholder.
    let stdin = dir.run_with(&["validate", "-"], document.to_string().as_bytes());
    assert_eq!(
        stdin.stderr,
        "warning: the data of 2 bindings fails their kinds' checks; ob validate '<obi>' --kinds lists them\n"
    );
    // A document that does not conform has no count.
    let draft = dir.run(&["validate", "draft.obi.json", "-F", "json"]);
    assert!(
        draft.json()["documents"][0]
            .get("failingKindData")
            .is_none()
    );
}

#[test]
fn plain_validate_repeats_none_of_the_kinds_warnings() {
    let dir = Dir::new();
    dir.write("tasks.obi.json", built_in_tasks());
    // tasks.obi.json's MCP source has a kind this ob does not support built
    // in, and its HTTP bindings' targets cannot be checked: --kinds says
    // both, plain validate neither, and counts no failure.
    let kinds = dir.run(&["validate", "tasks.obi.json", "--kinds"]);
    assert!(
        kinds.stdout.contains("no verdict (kind-unsupported)"),
        "{}",
        kinds.stdout
    );
    assert!(kinds.stderr.contains("was not checked"), "{}", kinds.stderr);
    let plain = dir.run(&["validate", "tasks.obi.json", "-F", "json"]);
    assert_eq!((plain.code, plain.stderr.as_str()), (0, ""));
    assert_eq!(plain.json()["documents"][0]["failingKindData"], 0);
}

// ---- Reading documents and values

#[test]
fn standard_input_is_named_stdin() {
    let dir = Dir::new();
    let run = dir.run_with(&["validate", "-"], DRAFT.as_bytes());
    assert_eq!(run.code, 1);
    assert_eq!(
        run.stdout,
        draft_stdout().replace("draft.obi.json", "<stdin>")
    );
    let run = dir.run_with(
        &["validate", "tasks.obi.json", "-", "-F", "json"],
        ACME.as_bytes(),
    );
    assert_eq!(run.json()["documents"][1]["document"], "-");
    assert_eq!(run.code, 0);
    // Standard input cannot be read twice: a copyable command names the
    // argument's placeholder (STYLE S6).
    let run = dir.run_with(
        &[
            "validate",
            "-",
            "--operation",
            "createTask",
            "--input",
            "{}",
        ],
        DRAFT.as_bytes(),
    );
    assert_eq!(run.code, 3);
    assert!(
        run.stderr
            .ends_with("hint: ob validate '<obi>' lists the findings\n"),
        "{run:?}"
    );
}

#[test]
fn values_come_from_text_files_and_standard_input() {
    let dir = Dir::new();
    // Several values in one file, separated by any JSON whitespace; a final
    // number needs no newline after it.
    dir.write("inputs.json", "{\"title\":\"a\"}\n\n{\"title\":2}\t{}\r\n7");
    let (text, code) = dir.console(&[
        "validate",
        "tasks.obi.json",
        "--operation",
        "createTask",
        "--input",
        "@inputs.json",
        "--input",
        r#"{"title":"b"}"#,
    ]);
    assert_eq!(
        text,
        r#"createTask
  input 1    satisfies
  input 2    fails
             at /title: type: 2 is not a string
  input 3    fails
             at /: required: "title" is missing
  input 4    fails
             at /: type: 7 is not an object
  input 5    satisfies
hint: correct the input value at the reported location to meet the schema of createTask
"#
    );
    assert_eq!(code, 1);
    let run = dir.run_with(
        &[
            "validate",
            "tasks.obi.json",
            "--operation",
            "listTasks",
            "--output",
            "-",
        ],
        br#"[] [{"id":"t_1","title":"Plan"}] {"problem":"down"}"#,
    );
    assert_eq!(
        run.stdout,
        "listTasks\n  output 1   satisfies\n  output 2   satisfies\n  output 3   satisfies\n"
    );
    assert_eq!(run.code, 0);
    // A file's value locations count within each value.
    let run = dir.run(&[
        "validate",
        "tasks.obi.json",
        "--operation",
        "createTask",
        "--input",
        "@inputs.json",
        "-F",
        "json",
    ]);
    assert_eq!(
        run.json()["documents"][0]["results"][1]["problems"][0]["location"],
        serde_json::json!({"pointer": "/title", "line": 1, "column": 10, "offset": 9})
    );
    for (text, error) in [
        (
            "",
            "error: --input file empty.json holds no JSON value\nhint: supply a JSON value\n",
        ),
        (
            "{}{}",
            "error: --input file empty.json needs whitespace between its values, at byte 2\nhint: separate the JSON values with whitespace\n",
        ),
        (
            "{} {",
            "error: --input file empty.json is not JSON: expected a quoted object member name at byte 4\nhint: correct the JSON at the reported byte\n",
        ),
    ] {
        dir.write("empty.json", text);
        let run = dir.run(&[
            "validate",
            "tasks.obi.json",
            "--operation",
            "createTask",
            "--input",
            "@empty.json",
        ]);
        assert_eq!((run.code, run.stderr.as_str()), (2, error), "{text:?}");
    }
}

#[test]
fn columns_count_characters_and_text_from_the_document_stays_on_one_line() {
    let dir = Dir::new();
    dir.write(
        "unicode.obi.json",
        r##"{"openbindings":"0.2.0","name":"é—x","operations":{"a":{"input":{"$ref":"#/schemas/Nope"}}},"bindings":{"b\nc":{"operation":"z","source":"s"}},"sources":{"s":{"kind":"k@1"}}}"##,
    );
    let run = dir.run(&["validate", "unicode.obi.json"]);
    assert_eq!(
        run.stdout,
        r##"unicode.obi.json:1:73: OBI-12: "#/schemas/Nope" identifies no schema (at /operations/a/input/$ref)
unicode.obi.json:1:125: OBI-06: "z" is not a key in operations (at /bindings/b\u000ac/operation)
unicode.obi.json: non-conformant, 2 findings (OpenBindings 0.2.0, revision ca72aff)
"##
    );
    // JSON keeps byte offsets and exact pointers.
    let run = dir.run(&["validate", "unicode.obi.json", "-F", "json"]);
    assert_eq!(
        run.json()["documents"][0]["findings"][0]["location"],
        serde_json::json!({"pointer": "/operations/a/input/$ref", "line": 1, "column": 73, "offset": 75})
    );
    assert_eq!(
        run.json()["documents"][0]["findings"][1]["location"]["pointer"],
        "/bindings/b\nc/operation"
    );
}

/// e2e3-ci F9, e2e3-newcomer F12, e2e3-dogfood F6 and C4: findings say what
/// failed in the document's words and the specification's terms. OBI-02
/// names the derived JSON Schema (§10) and, where ob has no words for its
/// keyword, the keyword; OBI-05 names the operation the alias repeats; the
/// absent openbindings field reads alike under OBI-02 and OBI-03.
#[test]
fn findings_name_what_failed_in_the_specifications_words() {
    let dir = Dir::new();
    dir.write(
        "names.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"list":{"aliases":["fetchAll"]},"fetchAll":{},"u":{"aliases":["v","v"]},"w":{"aliases":["v"]},"bad key":{},"three":{"input":{"$schema":"http://json-schema.org/draft-07/schema#"}}}}"#,
    );
    let run = dir.run(&["validate", "names.obi.json"]);
    assert_eq!(
        run.stdout,
        r#"names.obi.json:1:58: OBI-05: "fetchAll" is also the key of operation fetchAll (at /operations/list/aliases/0)
names.obi.json:1:127: OBI-05: "v" is also an alias of operation u (at /operations/w/aliases/0)
names.obi.json:1:163: OBI-02: an operation's field "input" does not satisfy the derived JSON Schema's anyOf (at /operations/three/input)
names.obi.json:1:174: OBI-09: contained schemas must name the 2020-12 dialect (at /operations/three/input/$schema)
names.obi.json: non-conformant, 4 findings (OpenBindings 0.2.0, revision ca72aff)
"#
    );
    assert!(!run.stdout.contains("fixed normative"));
}

/// e2e3-newcomer #35 and F13: a file holding words, not JSON, says so in
/// plain words before the parser's, at the position where it stopped.
#[test]
fn a_text_that_is_not_json_says_so_first() {
    let dir = Dir::new();
    dir.write("nj.obi.json", "not json\n");
    let run = dir.run(&["validate", "nj.obi.json"]);
    assert_eq!(
        run.stdout,
        "nj.obi.json:1:2: OBI-01: the text is not JSON: expected true, false or null\nnj.obi.json: non-conformant, 1 finding (OpenBindings 0.2.0, revision ca72aff)\n"
    );
    let finding = &run_json(&dir, "nj.obi.json")["documents"][0]["findings"][0];
    assert_eq!(finding["code"], "literal");
    assert_eq!(finding["location"]["offset"], 1);
}

fn run_json(dir: &Dir, document: &str) -> serde_json::Value {
    dir.run(&["validate", document, "-F", "json"]).json()
}

#[test]
fn text_that_is_not_json_is_non_conformant_and_the_root_shows_as_slash() {
    let dir = Dir::new();
    dir.write(
        "syntax.json",
        "{\"openbindings\":\"0.2.0\",\n  \"operations\": {,}\n}",
    );
    dir.write("bare.json", r#"{"operations":{}}"#);
    let run = dir.run(&["validate", "syntax.json", "bare.json"]);
    assert_eq!(
        run.stdout,
        "syntax.json:2:18: OBI-01: the text is not JSON: expected a quoted object member name
syntax.json: non-conformant, 1 finding (OpenBindings 0.2.0, revision ca72aff)
bare.json:1:1: OBI-02: the document needs the field \"openbindings\" (at /)
bare.json:1:1: OBI-03: the document has no field \"openbindings\", which declares its version (at /)
bare.json: non-conformant, 2 findings (OpenBindings 0.2.0, revision ca72aff)
"
    );
    assert_eq!(run.code, 1);
    // A finding with no pointer has no pointer member; the root's is "".
    let run = dir.run(&["validate", "syntax.json", "bare.json", "-F", "json"]);
    let json = run.json();
    assert_eq!(
        json["documents"][0]["findings"][0]["location"],
        serde_json::json!({"line": 2, "column": 18, "offset": 42})
    );
    assert_eq!(
        json["documents"][1]["findings"][0]["location"]["pointer"],
        ""
    );
}

#[test]
fn json_has_one_shape_and_quiet_prints_nothing() {
    let dir = Dir::new();
    let run = dir.run(&["validate", "tasks.obi.json", "-F", "json"]);
    let json = run.json();
    assert_eq!(json["formatVersion"], 1);
    let entry = &json["documents"][0];
    let members: Vec<_> = entry.as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        members,
        [
            "conclusion",
            "document",
            "externalSchemas",
            "failingExampleValues",
            "failingKindData",
            "findings",
            "findingsTruncated",
            "rules",
            "specification"
        ]
    );
    assert_eq!(entry["findings"], serde_json::json!([]));
    assert_eq!(entry["rules"].as_object().unwrap().len(), 16);
    let run = dir.run(&[
        "validate",
        "tasks.obi.json",
        "--operation",
        "createTask",
        "--input",
        "{}",
        "-F",
        "json",
    ]);
    assert_eq!(
        run.json(),
        serde_json::json!({
            "formatVersion": 1,
            "documents": [{
                "document": "tasks.obi.json",
                "conclusion": "conformant",
                "operation": "createTask",
                "identifiedBy": "key",
                "results": [{
                    "side": "input",
                    "index": 0,
                    "outcome": "fails",
                    "problems": [{
                        "location": {"pointer": "", "line": 1, "column": 1, "offset": 0},
                        "code": "required",
                        "message": "\"title\" is missing"
                    }]
                }]
            }],
            "warnings": []
        })
    );
    // e2e4-ci C2: every entry carries a conclusion, as a document that was
    // not checked carries not-checked, so a script reads one member in
    // every mode.
    let run = dir.run(&[
        "validate",
        "tasks.obi.json",
        "missing.obi.json",
        "--examples",
        "-F",
        "json",
    ]);
    let conclusions: Vec<_> = run.json()["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["conclusion"].clone())
        .collect();
    assert_eq!(conclusions, ["conformant", "not-checked"]);
    for (args, code) in [
        (&["validate", "draft.obi.json", "-q", "-F", "json"][..], 1),
        (&["validate", "tasks.obi.json", "--examples", "-q"], 0),
        (
            &[
                "validate",
                "tasks.obi.json",
                "--operation",
                "createTask",
                "--input",
                "{}",
                "-q",
            ],
            1,
        ),
    ] {
        let run = dir.run(args);
        assert!(
            run.stdout.is_empty() && run.stderr.is_empty(),
            "{args:?}: {run:?}"
        );
        assert_eq!(run.code, code, "{args:?}");
    }
    // Errors still reach standard error under -q.
    let run = dir.run(&["validate", "missing.obi.json", "-q"]);
    assert_eq!(
        run.stderr,
        "error: missing.obi.json does not exist (ERR_DOCUMENT_UNREADABLE)\n"
    );
}

/// A reader that went away ends the output quietly and leaves the verdict:
/// a draft that does not conform exits 1, piped to grep -q or not.
#[test]
fn a_closed_output_pipe_ends_quietly_and_keeps_the_verdict() {
    let dir = Dir::new();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = dir
        .command(&["validate", "draft.obi.json", "draft.obi.json"])
        .stdout(writer)
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(output.status.code(), Some(1));
}

// ---- Help

#[test]
fn help_prints_the_validate_page() {
    let dir = Dir::new();
    // validate reads any URL as R1 says, so its page carries no notice.
    let help = dir.run(&["validate", "--help"]).stdout;
    assert_eq!(help, PAGE);
    assert_eq!(dir.run(&["help", "validate"]).stdout, help);
    // -h prints the page's summary cut: usage, first paragraph, arguments,
    // options, examples and the pointer that ends the exit table (choice 76).
    let lines: Vec<_> = PAGE.lines().collect();
    let first = 4 + lines[4..].iter().position(|l| l.is_empty()).unwrap();
    let mut cut = lines[..first].join("\n");
    for heading in ["Arguments:", "Options:", "Examples:"] {
        let start = lines.iter().position(|l| *l == heading).unwrap();
        let end = lines[start + 1..]
            .iter()
            .position(|l| l.ends_with(':') && !l.starts_with(' '))
            .map_or(lines.len(), |n| start + 1 + n);
        cut.push_str("\n\n");
        cut.push_str(lines[start..end].join("\n").trim_end());
    }
    cut.push_str("\n\n  See 'ob help exit-codes'.");
    // The summary's help row points to the full page (choice 42).
    let cut = cut.replace(
        "Print help (see a summary with '-h')",
        "Print help (see more with '--help')",
    );
    assert_eq!(dir.run(&["validate", "-h"]).stdout, format!("{cut}\n"));
    // The frozen surface records the same page.
    let surface: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/surface.json")).unwrap();
    let node = surface["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["path"] == "ob validate")
        .unwrap();
    for member in ["description", "examples", "exitStatus"] {
        assert!(PAGE.contains(node[member].as_str().unwrap()), "{member}");
    }
}

// ---- URLs, from a loopback server

/// A server on a loopback port that answers every request with one status
/// and body; nothing leaves the machine.
fn serve(status: u16, body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 0) && line != "\r\n" {
                line.clear();
            }
            let _ = write!(
                stream,
                "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    origin
}

#[test]
#[ignore = "requires a loopback listener"]
fn an_origin_is_read_through_http_discovery() {
    let dir = Dir::new();
    let found = serve(200, TASKS);
    let run = dir.run(&["validate", &found]);
    assert_eq!(
        (run.code, run.stdout.as_str()),
        (
            0,
            format!("{found}: conformant (OpenBindings 0.2.0, revision ca72aff)\n").as_str()
        )
    );
    let draft = serve(200, DRAFT);
    let run = dir.run(&["validate", &format!("{draft}/")]);
    assert_eq!(run.code, 1);
    assert_eq!(
        run.stdout,
        draft_stdout().replace("draft.obi.json", &format!("{draft}/"))
    );
    let absent = serve(404, "");
    let run = dir.run(&["validate", &absent]);
    assert_eq!(
        (run.code, run.stderr),
        (
            1,
            format!(
                "error: no OBI is published at {absent}: its well-known path {absent}/.well-known/openbindings answered 404 Not Found (ERR_NO_OBI_PUBLISHED)\nhint: give the document's final URL or a local document file\n"
            )
        )
    );
    let gated = serve(401, "");
    let run = dir.run(&["validate", &gated]);
    assert_eq!(run.code, 2);
    assert_eq!(
        run.stderr,
        format!(
            "error: {gated}/.well-known/openbindings asks for sign-in (401), which ob does not supply (ERR_DOCUMENT_UNREADABLE)\nhint: fetch it with a tool that holds the credential, then give ob the file or the document on standard input\n"
        )
    );
    let failing = serve(500, "");
    let run = dir.run(&["validate", &failing, &found]);
    assert_eq!(run.code, 2);
    assert_eq!(
        run.stderr,
        format!(
            "error: {failing}/.well-known/openbindings answered HTTP 500 (ERR_DOCUMENT_UNREADABLE)\nhint: check the service and retry the read, or give ob a readable local document\n"
        )
    );
    // The most serious status wins across URLs and files too.
    assert_eq!(
        dir.run(&["validate", &absent, "tasks.obi.json", "-q"]).code,
        1
    );
    // R1: any other URL is fetched as given, by validate as by every command.
    let run = dir.run(&["validate", &format!("{found}/tasks.obi.json")]);
    assert_eq!(
        (run.code, run.stdout.as_str()),
        (
            0,
            format!("{found}/tasks.obi.json: conformant (OpenBindings 0.2.0, revision ca72aff)\n")
                .as_str()
        )
    );
    let run = dir.run(&["validate", &format!("{absent}/tasks.obi.json")]);
    assert_eq!(
        (run.code, run.stderr),
        (
            2,
            format!(
                "error: {absent}/tasks.obi.json does not exist (ERR_DOCUMENT_UNREADABLE)\nhint: give the document's final URL or a local document file\n"
            )
        )
    );
}

/// A JSON error says why ob could not read a document, and the status a
/// server answered, by what failed; its code and its sentence stay, and a
/// failure of another class has neither (section 5, choice 77).
#[test]
#[ignore = "requires a loopback listener"]
fn an_unreadable_document_says_why_in_json() {
    let dir = Dir::new();
    dir.write(
        "future.obi.json",
        r#"{"openbindings":"9.0.0","operations":{}}"#,
    );
    let (absent, gated, failing) = (serve(404, ""), serve(403, ""), serve(503, ""));
    let refused = "http://127.0.0.1:9/x.json";
    let file = |origin: &str| format!("{origin}/x.json");
    let (absent_file, gated_file) = (file(&absent), file(&gated));
    let (failing_file, moved) = (file(&failing), file(&serve(302, "")));
    let cases: [(&str, Option<&str>, Option<u16>); 12] = [
        ("missing.obi.json", Some("not-found"), None),
        (".", Some("not-readable"), None),
        (&absent_file, Some("not-found"), Some(404)),
        (&gated_file, Some("http-status"), Some(403)),
        (&gated, Some("http-status"), Some(403)),
        (&failing_file, Some("http-status"), Some(503)),
        (&failing, Some("http-status"), Some(503)),
        (&moved, Some("redirect"), Some(302)),
        (refused, Some("unreachable"), None),
        ("https://u:p@example.com/x", Some("not-a-url"), None),
        (&absent, None, None),
        ("future.obi.json", None, None),
    ];
    let documents: Vec<&str> = cases.iter().map(|(document, ..)| *document).collect();
    let run = dir.run(&[&["validate"], &documents[..], &["-F", "json"]].concat());
    satisfies_report_schema(&run);
    let report = run.json();
    for (entry, (document, reason, status)) in
        report["documents"].as_array().unwrap().iter().zip(&cases)
    {
        let error = &entry["error"];
        assert_eq!(
            (error["reason"].as_str(), error["status"].as_u64()),
            (*reason, status.map(u64::from)),
            "{document}: {error}"
        );
        assert_eq!(
            error["code"] == "ERR_DOCUMENT_UNREADABLE",
            reason.is_some(),
            "{document}: {error}"
        );
    }
    // A file that names nothing at the pointer, and one that is not JSON.
    dir.write("broken.json", "{");
    for (file, reason) in [
        ("tasks.obi.json", "not-found"),
        ("broken.json", "not-readable"),
    ] {
        let run = dir.run(&["validate", file, "--at", "/none", "-F", "json"]);
        satisfies_report_schema(&run);
        assert_eq!(run.json()["documents"][0]["error"]["reason"], reason);
    }
}

/// ob writes no document read from a URL (R1), so a binding's target left
/// unchecked there gets no ob source add --from that embeds the
/// description, which a file gets.
#[test]
#[ignore = "requires a loopback listener"]
fn a_target_unchecked_in_a_url_gets_no_command_that_writes_it() {
    const REMOTE: &str = r##"{
  "openbindings": "0.2.0",
  "operations": {"read": {}},
  "sources": {"remote": {"kind": "local.openapi-3.1.r4",
    "data": {"location": "https://api.example.com/openapi.json"}}},
  "bindings": {"read.remote": {"operation": "read", "source": "remote",
    "data": {"path": "/notes", "method": "get"}}}
}"##;
    let dir = Dir::new();
    let url = format!("{}/notes.obi.json", serve(200, REMOTE));
    let run = dir.run(&["validate", &url, "--kinds"]);
    assert_eq!(
        (run.code, run.stderr),
        (
            0,
            format!(
                "warning: binding read.remote's target in {url} was not checked: source remote holds a description this ob cannot read (openbindings.openapi.document-retrieval-unimplemented)\n"
            )
        )
    );
}

#[test]
fn json_identifies_stdin_by_the_argument() {
    let dir = Dir::new();
    // No Windows file name holds `<` or `>`, so a file there is never
    // named as standard input is shown.
    #[cfg(not(windows))]
    {
        dir.write("<stdin>", TASKS);
        let run = dir.run_with(
            &["validate", "-", "<stdin>", "-F", "json"],
            TASKS.as_bytes(),
        );
        assert_eq!(run.code, 0);
        let report = run.json();
        assert_eq!(report["documents"][0]["document"], "-");
        assert_eq!(report["documents"][1]["document"], "<stdin>");
    }

    for (args, content, status) in [
        (vec!["validate", "-", "--examples", "-F", "json"], TASKS, 0),
        (
            vec!["validate", "-", "-F", "json"],
            r#"{"openbindings":"0.3.0"}"#,
            3,
        ),
    ] {
        let run = dir.run_with(&args, content.as_bytes());
        assert_eq!(run.code, status);
        assert_eq!(run.json()["documents"][0]["document"], "-");
    }
}

#[cfg(unix)]
#[test]
fn a_non_unicode_os_argument_is_a_usage_error() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let d = Dir::new();
    let p = d
        .command(&["validate"])
        .arg(OsString::from_vec(vec![b'f', 0xff]))
        .output()
        .unwrap();
    assert_eq!(p.status.code(), Some(2));
    assert!(p.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&p.stderr).contains("panicked"));
}

#[test]
fn validate_short_help_respects_argument_roles() {
    let dir = Dir::new();
    dir.write("-h", "invalid");
    let literal = dir.run(&["validate", "tasks.obi.json", "--", "-h"]);
    assert_eq!(literal.code, 1);
    assert!(literal.stdout.contains("-h:1:1: OBI-01:"));
    for option in ["--input", "--output", "--operation", "-F"] {
        let missing = dir.run(&["validate", "tasks.obi.json", option, "-h"]);
        assert_eq!(missing.code, 2, "{option}: {missing:?}");
        assert!(missing.stdout.is_empty());
        assert!(missing.stderr.contains("needs a value"));
    }
    assert_eq!(dir.run(&["validate", "tasks.obi.json", "-h"]).code, 0);
}

#[test]
fn separate_negative_numbers_are_json_operands() {
    let dir = Dir::new();
    dir.write("numbers", r#"{"openbindings":"0.2.0","operations":{"op":{"input":{"type":"number"},"output":{"type":"number"}}}}"#);
    let run = dir.run(&[
        "validate",
        "numbers",
        "--operation",
        "op",
        "--input",
        "-0",
        "--output",
        "-1e-2",
        "--input",
        "-1E+100",
        "-F",
        "json",
    ]);
    assert_eq!(run.code, 0, "{run:?}");
    let report = run.json();
    let rows = report["documents"][0]["results"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row["outcome"] == "satisfies"));
    for flag in ["--help", "--examples"] {
        let missing = dir.run(&["validate", "numbers", "--input", flag]);
        assert_eq!(missing.code, 2, "{missing:?}");
        assert!(missing.stderr.contains("needs a value"));
    }
}

#[test]
fn validate_preflight_formats_its_own_error_and_hint() {
    let run = Dir::new().run(&["validate", "tasks.obi.json", "--input", "null"]);
    assert_eq!(run.code, 2);
    assert!(run.stdout.is_empty());
    assert!(run.stderr.starts_with("error: "));
    assert!(run.stderr.contains("\nhint: ob validate --help "));
}

#[test]
fn a_malformed_member_pointer_preserves_its_exact_target() {
    let dir = Dir::new();
    let doc = r#"{"openbindings":"0.2.0","operations":{},"\ud800":1,"\ufffd":2}"#;
    dir.write("names", doc);
    let run = dir.run(&["validate", "names", "-F", "json"]);
    assert_eq!(run.code, 1);
    let report = openbindings::JsonValue::parse(&run.stdout).unwrap();
    let location = report.at("/documents/0/findings/0/location").unwrap();
    let units = location.get("pointer").unwrap().utf16_units().unwrap();
    assert_eq!(units, [u16::from(b'/'), 0xd800]);
    assert_eq!(
        location.get("offset").unwrap().text(),
        doc.find(r#""\ud800""#).unwrap().to_string()
    );
}

#[test]
fn character_column_cursor_counts_unicode_between_findings() {
    let dir = Dir::new();
    let doc = r#"{"openbindings":"0.2.0","operations":{},"é":0, "🍎":1, "窓":2}"#;
    dir.write("unicode", doc);
    let run = dir.run(&["validate", "unicode", "-F", "json"]);
    assert_eq!(run.code, 1, "{run:?}");
    let report = run.json();
    let findings = report["documents"][0]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 3);
    for (finding, name) in findings.iter().zip(["é", "🍎", "窓"]) {
        let offset = doc.find(&format!("\"{name}\"")).unwrap();
        assert_eq!(
            finding["location"]["column"],
            1 + doc[..offset].chars().count()
        );
        assert_eq!(finding["location"]["offset"], offset);
    }
}

#[test]
fn unavailable_dynamic_reference_names_its_resource() {
    let dir = Dir::new();
    dir.write("dynamic", r#"{"openbindings":"0.2.0","operations":{"op":{"input":{"$dynamicRef":"https://schemas.example.invalid/types#value"}}}}"#);
    let run = dir.run(&[
        "validate",
        "dynamic",
        "--operation",
        "op",
        "--input",
        "null",
    ]);
    assert_eq!(run.code, 4, "{run:?}");
    assert!(
        run.stdout
            .contains("the evaluator could not reach https://schemas.example.invalid/types#value")
    );
    assert_eq!(run.stderr, "hint: ob bundle dynamic embeds it\n");
}

/// The address in a reference can hold a password, which no message shows.
/// A report's `uri` is what the document says, for programs that compare it.
#[test]
fn a_reference_is_told_without_its_password_and_reported_exactly() {
    const AT: &str = "https://me:pass-1@schemas.example.invalid/t.json#/x";
    let dir = Dir::new();
    dir.write(
        "doc",
        format!(
            r#"{{"openbindings":"0.2.0","operations":{{"op":{{"input":{{"$ref":"{AT}"}},"examples":{{"e":{{"input":1}}}}}}}}}}"#
        ),
    );
    let shown = "https://schemas.example.invalid [userinfo removed]";
    let warning = format!("\n  {shown} (at /operations/op/input/$ref)\n");
    let no_verdict = format!("the evaluator could not reach {shown}, which");
    let told = |run: &Run| {
        assert!(!run.stderr.contains("pass-1"), "{}", run.stderr);
    };
    let run = dir.run(&["validate", "doc"]);
    assert!(run.stderr.contains(&warning), "{}", run.stderr);
    assert!(!run.stdout.contains("pass-1"), "{}", run.stdout);
    told(&run);
    let run = dir.run(&["validate", "doc", "--examples"]);
    assert!(run.stdout.contains(&no_verdict), "{}", run.stdout);
    assert!(!run.stdout.contains("pass-1"), "{}", run.stdout);
    told(&run);

    let run = dir.run(&["validate", "doc", "--examples", "-F", "json"]);
    told(&run);
    let document = run.json()["documents"][0].clone();
    let exact = AT.split('#').next().unwrap();
    assert_eq!(document["externalSchemas"][0]["uri"], exact, "{document}");
    let value = &document["examples"][0];
    let message = value["message"].as_str().unwrap();
    assert!(message.starts_with(&no_verdict), "{message}");

    // OBI-12, for a schema that the document has and that lacks the anchor.
    const ANCHOR: &str = "https://me:pass-1@schemas.example.invalid/t.json#none";
    dir.write(
        "anchor",
        format!(
            r#"{{"openbindings":"0.2.0","operations":{{"op":{{"input":{{"$ref":"{ANCHOR}"}}}}}},"schemas":{{"T":{{"$id":"{exact}"}}}}}}"#
        ),
    );
    let run = dir.run(&["validate", "anchor"]);
    let finding = format!("OBI-12: \"{shown}\" identifies no schema");
    assert!(run.stdout.contains(&finding), "{}", run.stdout);
    assert!(!run.stdout.contains("pass-1"), "{}", run.stdout);
    told(&run);
}

#[test]
fn example_hint_quotes_an_option_like_document_as_a_path() {
    let dir = Dir::new();
    dir.write("-record", r#"{"openbindings":"0.2.0","operations":{"op":{"input":false,"examples":{"e":{"input":null}}}}}"#);
    let run = dir.run(&["validate", "--", "-record"]);
    assert_eq!(run.code, 0);
    assert_eq!(
        run.stderr,
        "warning: an example value fails its schema; ob validate ./-record --examples lists it\n"
    );
    assert_eq!(dir.run(&["validate", "./-record", "--examples"]).code, 1);
}

/// e2e4-ci F16: a newline in a name printed as \u000a while a backslash
/// printed raw, so a file named with the six characters \u000a read like
/// one holding a newline. A name escapes its backslash too, in every line
/// that names a document: findings, results, fmt's list and summaries, and
/// read failures.
#[cfg(unix)]
#[test]
fn a_name_holding_a_backslash_reads_apart_from_an_escaped_control() {
    let dir = Dir::new();
    let (newline, literal) = ("a\nb.obi.json", r"a\u000ab.obi.json");
    for name in [newline, literal] {
        dir.write(name, r#"{"openbindings":"0.2.0","operations":{"":{}}}"#);
    }
    let run = dir.run(&["validate", newline, literal, r"missing\x.json"]);
    let names: Vec<_> = run
        .stdout
        .lines()
        .filter(|line| line.contains(": non-conformant"))
        .collect();
    assert_eq!(
        names,
        [
            r"a\u000ab.obi.json: non-conformant, 2 findings (OpenBindings 0.2.0, revision ca72aff)",
            r"a\\u000ab.obi.json: non-conformant, 2 findings (OpenBindings 0.2.0, revision ca72aff)",
        ]
    );
    assert!(
        run.stdout.starts_with(r"a\u000ab.obi.json:1:39: OBI-02:"),
        "{}",
        run.stdout
    );
    assert_eq!(
        run.stderr,
        "hint: correct the reported OBI-02 violation at /operations/ and run ob validate again\nhint: correct the reported OBI-02 violation at /operations/ and run ob validate again\nerror: missing\\\\x.json does not exist (ERR_DOCUMENT_UNREADABLE)\nhint: check the path, or run ob init 'missing\\x.json' to start a new document\n"
    );
    let run = dir.run(&["fmt", "--check", newline, literal]);
    assert_eq!(run.stdout, "a\\u000ab.obi.json\na\\\\u000ab.obi.json\n");
    let run = dir.run(&["fmt", literal]);
    assert_eq!(run.stderr, "formatted a\\\\u000ab.obi.json (whitespace)\n");
    // JSON gives each name exactly.
    let run = dir.run(&["validate", literal, "-F", "json"]);
    assert_eq!(run.json()["documents"][0]["document"], literal);
}

#[test]
fn validate_diagnostics_escape_terminal_controls_and_keep_json_identity() {
    let dir = Dir::new();
    // No Windows file name holds a control character such as a tab; one may
    // hold the bidirectional ones.
    let name = if cfg!(windows) {
        "record\u{2066}x\u{2069}"
    } else {
        "record\t\u{2066}x\u{2069}"
    };
    let key = "/\u{0085}~";
    dir.write(
        name,
        serde_json::json!({"openbindings":"0.2.0","operations":{}, (key):0}).to_string(),
    );
    for args in [
        vec!["validate", name],
        vec!["validate", name, "--examples"],
        vec!["validate", name, "-F", "json"],
        vec!["validate", name, "-F", "bad\t\u{2066}"],
        vec!["validate", "--bad\t\u{2069}"],
    ] {
        let out = dir.run(&args);
        assert!(
            !out.stdout
                .contains(['\t', '\u{0085}', '\u{2066}', '\u{2069}'])
        );
        assert!(
            !out.stderr
                .contains(['\t', '\u{0085}', '\u{2066}', '\u{2069}'])
        );
    }
    let out = dir.run(&["validate", name, "-F", "json"]);
    let report = out.json();
    let entry = &report["documents"][0];
    assert_eq!(entry["document"], name);
    assert_eq!(entry["findings"][0]["location"]["pointer"], "/~1\u{0085}~0");
}

#[test]
fn description_only_examples_are_present_without_values() {
    let dir = Dir::new();
    dir.write("described", r#"{"openbindings":"0.2.0","operations":{"op":{"examples":{"one":{"description":"An example"}}}}}"#);
    for extra in [&[][..], &["--operation", "op"][..]] {
        let args = ["validate", "described", "--examples"]
            .into_iter()
            .chain(extra.iter().copied())
            .collect::<Vec<_>>();
        let run = dir.run(&args);
        assert_eq!(run.code, 0);
        assert!(
            run.stdout.ends_with(
                "described: conformant; no example values (OpenBindings 0.2.0, revision ca72aff)\n"
            ),
            "{run:?}"
        );
        let args = args.into_iter().chain(["-F", "json"]).collect::<Vec<_>>();
        assert_eq!(
            dir.run(&args).json()["documents"][0]["examples"],
            serde_json::json!([])
        );
    }
}

#[test]
fn ambiguous_operation_refusal_names_the_matching_keys() {
    let dir = Dir::new();
    dir.write("ambiguous", r#"{"openbindings":"0.2.0","operations":{"beta":{},"alpha":{"aliases":["beta"]},"gamma":{}}}"#);
    let run = dir.run(&[
        "validate",
        "ambiguous",
        "--operation",
        "beta",
        "--input",
        "null",
    ]);
    assert_eq!(run.code, 3, "{run:?}");
    assert_eq!(
        run.stderr.lines().next().unwrap(),
        "error: ambiguous is non-conformant (OBI-05), so values cannot be checked against it; \"beta\" identifies two operations (OBI-05): beta, alpha (ERR_DOCUMENT_NON_CONFORMANT)"
    );
    // --examples adds to the document check, so the name goes unresolved:
    // the document gets its OBI-05 finding, and examples are not checked.
    let run = dir.run(&["validate", "ambiguous", "--examples", "--operation", "beta"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert!(run.stdout.contains(": OBI-05: "), "{run:?}");
    assert!(run.stdout.contains("; examples not checked ("), "{run:?}");
}

/// An example's problem is located where an editor or a CI annotation finds
/// it: line, column and offset in the document, which holds the value, with
/// the pointer within the value (the e2e CI test could annotate only the
/// file).
#[test]
fn example_problem_positions_are_the_documents_with_a_pointer_into_the_value() {
    let dir = Dir::new();
    let doc = r#"{
        "openbindings":"0.2.0",
        "operations":{"op":{"input":{"properties":{"é":{"type":"string"}}},
        "examples":{"one":{"input":{"é":5}},"two":{"input":{
          "é":6}}}}}
    }"#;
    dir.write("samples", doc);
    let run = dir.run(&["validate", "samples", "--examples", "-F", "json"]);
    assert_eq!(run.code, 1, "{run:?}");
    let report = run.json();
    let results = report["documents"][0]["examples"].as_array().unwrap();
    for (result, digit) in results.iter().zip(['5', '6']) {
        let location = &result["problems"][0]["location"];
        let offset = doc.find(digit).unwrap();
        let line = doc[..offset].rsplit('\n').next().unwrap();
        assert_eq!(location["pointer"], "/é");
        assert_eq!(location["offset"], offset);
        assert_eq!(location["line"], doc[..offset].lines().count());
        assert_eq!(location["column"], line.chars().count() + 1);
    }
}

#[test]
fn undefined_values_show_the_known_schema_position() {
    let dir = Dir::new();
    dir.write(
        "undefined",
        r##"{"openbindings":"0.2.0","operations":{"op":{"input":{"pattern":"["}}}}"##,
    );
    let run = dir.run(&[
        "validate",
        "undefined",
        "--operation",
        "op",
        "--input",
        "\"x\"",
    ]);
    assert_eq!(run.code, 4, "{run:?}");
    assert!(
        run.stdout
            .contains("schema at /operations/op/input/pattern")
    );
    let run = dir.run(&[
        "validate",
        "undefined",
        "--operation",
        "op",
        "--input",
        "\"x\"",
        "-F",
        "json",
    ]);
    assert_eq!(run.code, 4);
    let report = run.json();
    let row = &report["documents"][0]["results"][0];
    assert_eq!(row["outcome"], "undefined");
    assert!(
        row["message"]
            .as_str()
            .unwrap()
            .contains("/operations/op/input/pattern")
    );
}

#[test]
fn json_alias_findings_include_the_canonical_operation_key() {
    let dir = Dir::new();
    dir.write("aliases", edited_in_j14("acme.tasks.listTasks"));
    let run = dir.run(&["validate", "aliases", "draft.obi.json", "-F", "json"]);
    assert_eq!(run.code, 1);
    let report = run.json();
    let findings = |index: usize| report["documents"][index]["findings"].as_array().unwrap();
    let alias = findings(0)
        .iter()
        .find(|row| row["rule"] == "OBI-06")
        .unwrap();
    let typo = findings(1)
        .iter()
        .find(|row| row["rule"] == "OBI-06")
        .unwrap();
    assert_eq!(alias["operation"], "listTasks");
    assert!(typo.get("operation").is_none());
}

/// Choice 72: failingExampleValues carries the warning's count on every
/// conformant document checked without --examples, 0 when no value fails,
/// and counts only values that fail (an undefined result is not one). It is
/// absent where the examples were not checked, and with --examples, whose
/// examples list each value.
#[test]
fn json_keeps_the_number_of_failing_example_values_from_the_warning() {
    let dir = Dir::new();
    dir.write("claims", r#"{"openbindings":"0.2.0","operations":{"op":{"input":false,"examples":{"one":{"input":null},"two":{"input":10}}}}}"#);
    dir.write(
        "undecided",
        r##"{"openbindings":"0.2.0","operations":{"op":{"input":{"pattern":"["},"examples":{"one":{"input":"x"}}}}}"##,
    );
    let run = dir.run(&[
        "validate",
        "claims",
        "tasks.obi.json",
        "undecided",
        "-F",
        "json",
    ]);
    assert_eq!(run.code, 0);
    assert!(run.stderr.contains("2 example values fail"));
    let report = run.json();
    let counts: Vec<_> = report["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry.get("failingExampleValues").cloned())
        .collect();
    assert_eq!(counts, [Some(2.into()), Some(0.into()), Some(0.into())]);
    // Not checked: a document that does not conform, or that was not read.
    let report = dir
        .run(&[
            "validate",
            "draft.obi.json",
            "missing.obi.json",
            "-F",
            "json",
        ])
        .json();
    let entries = report["documents"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    for entry in entries {
        assert!(entry.get("failingExampleValues").is_none(), "{entry}");
    }
    // --examples lists each value in its place.
    let run = dir.run(&["validate", "claims", "--examples", "-F", "json"]);
    assert_eq!(run.code, 1);
    let entry = &run.json()["documents"][0];
    assert!(entry.get("failingExampleValues").is_none(), "{entry}");
    assert_eq!(entry["examples"].as_array().unwrap().len(), 2);
}

/// One limit covers the work of all the values a check judges. A list of 10,000
/// items is judged alone. Beside 50,000 values of the other side its part of
/// the work is too small, and it gets no verdict, never that it satisfies.
#[test]
fn the_values_of_a_document_share_one_limit_on_the_work() {
    const MANY: usize = 50_000;
    let dir = Dir::new();
    let items: Vec<_> = (0..10_000)
        .map(|id| serde_json::json!({"id": id}))
        .collect();
    let mut examples: serde_json::Map<_, _> = (0..MANY)
        .map(|i| (format!("e{i}"), serde_json::json!({"output": []})))
        .collect();
    examples.insert("heavy".into(), serde_json::json!({"input": items}));
    let item = serde_json::json!({
        "type": "object", "required": ["id"], "properties": {"id": {"type": "integer"}},
    });
    let list = serde_json::json!({"type": "array", "items": item});
    let document = serde_json::json!({"openbindings": "0.2.0", "operations":
        {"op": {"input": list, "output": list, "examples": examples}}});
    dir.write("heavy", document.to_string());

    let run = dir.run(&["validate", "heavy", "-F", "json"]);
    assert_eq!(run.code, 0);
    assert!(
        run.stderr.contains(
            "an example value has no verdict: checking the values against their schemas takes \
             more work than ob's fixed limit allows; ob validate heavy --examples lists it"
        ),
        "{}",
        run.stderr
    );
    let entry = &run.json()["documents"][0];
    assert_eq!(entry["conclusion"], "conformant");
    assert!(entry.get("failingExampleValues").is_none());
    // Conformance does not rest on examples, so -q, which checks none, ends
    // with the same status.
    assert_eq!(dir.run(&["validate", "heavy", "-q"]).code, run.code);

    let only_the_heavy_one = |run: &Run, member: &str| {
        assert_eq!(run.code, 4, "{}", run.stderr);
        let results = run.json()["documents"][0][member].clone();
        let results = results.as_array().unwrap();
        assert_eq!(results.len(), MANY + 1);
        let unsettled: Vec<_> = (results.iter())
            .filter(|result| result["outcome"] != "satisfies")
            .collect();
        assert_eq!(unsettled.len(), 1);
        assert_eq!(unsettled[0]["outcome"], "no-verdict");
        assert_eq!(unsettled[0]["code"], "evaluation-work-limit");
        unsettled[0].clone()
    };
    let run = dir.run(&["validate", "heavy", "--examples", "-F", "json"]);
    let heavy = only_the_heavy_one(&run, "examples");
    assert_eq!(heavy["example"], "heavy");

    // Values that are given share the limit too.
    dir.write("list.json", serde_json::json!(items).to_string());
    dir.write("small.json", "[]\n".repeat(MANY));
    let given = |more: &[&str]| {
        let named = ["validate", "heavy", "--operation", "op", "-F", "json"];
        dir.run(&[&named[..], &["--input", "@list.json"], more].concat())
    };
    only_the_heavy_one(&given(&["--output", "@small.json"]), "results");
    let run = given(&[]);
    assert_eq!(run.code, 0, "{}", run.stdout);
}

#[test]
fn writes_each_json_document_before_reading_the_next() {
    let d = Dir::new();
    use std::{sync::mpsc, time::Duration};
    let mut child = d
        .command(&["validate", "tasks.obi.json", "-", "-F", "json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let pipe = child.stdout.take().unwrap();
    let (sent, found) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut output = String::new();
        for line in BufReader::new(pipe).lines() {
            let line = line.unwrap();
            if line.contains("\"findingsTruncated\"") {
                let _ = sent.send(());
            }
            output.push_str(&line);
            output.push('\n');
        }
        output
    });
    let first = found.recv_timeout(Duration::from_secs(3)).is_ok();
    input.write_all(TASKS.as_bytes()).unwrap();
    drop(input);
    assert_eq!(child.wait().unwrap().code(), Some(0));
    let j: serde_json::Value = serde_json::from_str(&reader.join().unwrap()).unwrap();
    assert_eq!(j["documents"].as_array().unwrap().len(), 2);
    assert!(
        first,
        "the first report was retained while the next document waited for EOF"
    );
}

#[test]
fn a_value_admission_limit_is_distinct_from_invalid_json() {
    let dir = Dir::new();
    let limit = openbindings::JsonLimits::default().max_bytes;
    dir.write("oversize", format!("\"{}\"", "x".repeat(limit)));
    let run = dir.run(&[
        "validate",
        "tasks.obi.json",
        "--operation",
        "createTask",
        "--input",
        "@oversize",
    ]);
    assert_eq!(run.code, 2);
    assert!(
        run.stderr
            .contains("exceeds the admission limit of 32 MiB (33,554,432 bytes)")
    );
    assert!(!run.stderr.contains("is not JSON"));
}

#[test]
fn validate_short_help_is_also_available_through_ob_help() {
    let dir = Dir::new();
    let direct = dir.run(&["validate", "-h"]);
    let via_help = dir.run(&["help", "validate", "-h"]);
    assert_eq!(via_help.code, 0);
    assert_eq!(via_help.stdout, direct.stdout);
    assert!(via_help.stderr.is_empty());
}

// e2e3 consumer F6 and C3, newcomer F10: a bare word or a bare path given as
// a value gets a hint, and a value that is not JSON is named by its argument,
// its byte counted from the start of the text, on standard input as in a file.
#[test]
fn a_value_that_is_not_json_is_named_by_its_argument_with_a_hint() {
    let dir = Dir::new();
    dir.write("value.json", r#"{"title":"Plan"}"#);
    dir.write("values.json", "{\"title\":\"Plan\"}\n{\"title\":}");
    let validate = |argument: &str, stdin: &[u8]| {
        let run = dir.run_with(
            &[
                "validate",
                "tasks.obi.json",
                "--operation",
                "createTask",
                "--output",
                "{}",
                "--input",
                argument,
            ],
            stdin,
        );
        assert_eq!((run.code, run.stdout.as_str()), (2, ""), "{argument}");
        run.stderr
    };
    assert_eq!(
        validate("Plan", b""),
        "error: --input is not JSON: expected a JSON value at byte 0\nhint: --input '\"<text>\"' gives a JSON string\n"
    );
    // PowerShell, which a hint is quoted for on Windows, splats a bare `@`.
    let file = if cfg!(windows) {
        "'@value.json'"
    } else {
        "@value.json"
    };
    assert_eq!(
        validate("value.json", b""),
        format!(
            "error: --input is not JSON: expected a JSON value at byte 0\nhint: --input {file} reads the file\n"
        )
    );
    let second = "is not JSON: expected a JSON value at byte 26\nhint: correct the JSON at the reported byte\n";
    assert_eq!(
        validate("@values.json", b""),
        format!("error: --input file values.json {second}")
    );
    assert_eq!(
        validate("-", b"{\"title\":\"Plan\"}\n{\"title\":}"),
        format!("error: --input {second}")
    );
    // newcomer F11, consumer C4: given once, the option alone, since
    // "--input 1" reads as the value 1; repeated, its place.
    let run = dir.run(&[
        "validate",
        "tasks.obi.json",
        "--operation",
        "createTask",
        "--input",
        "{}",
        "--input",
        "n1",
        "--output",
        "n1",
    ]);
    assert_eq!(
        run.stderr,
        "error: --input 2 is not JSON: expected true, false or null at byte 1\nhint: --input '\"<text>\"' gives a JSON string\n"
    );
}

/// provider F8, ci F18: a value given as an object where the operation's
/// whole input or output is one scalar gets a hint after the results, with a
/// placeholder for the value itself; the value typed is never repeated.
#[test]
fn an_object_in_place_of_a_whole_scalar_hints_the_value_itself() {
    let dir = Dir::new();
    dir.write(
        "get.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"getTask":{"input":{"type":"string"},"output":{"type":"boolean"}}}}"#,
    );
    let run = dir.run(&[
        "validate",
        "get.obi.json",
        "--operation",
        "getTask",
        "--input",
        r#"{"taskId":"private-t1"}"#,
        "--input",
        "{}",
        "--output",
        r#"{"done":true}"#,
    ]);
    assert_eq!(run.code, 1);
    assert_eq!(
        run.stderr,
        "hint: correct the input value at the reported location to meet the schema of getTask\nhint: the input of getTask is the string itself, not an object holding it: --input '\"<text>\"'\nhint: correct the output value at the reported location to meet the schema of getTask\nhint: the output of getTask is the boolean itself, not an object holding it: --output '<boolean>'\n"
    );
    assert!(!run.stderr.contains("private-t1"));
    // -q prints no hints (STYLE S11).
    let run = dir.run(&[
        "validate",
        "get.obi.json",
        "--operation",
        "getTask",
        "--input",
        "{}",
        "-q",
    ]);
    assert_eq!((run.code, run.stderr.as_str()), (1, ""));
}

/// provider F9, contracts F10, dogfood C2: a member a closed schema rules
/// out by additionalProperties uses that keyword in text and JSON.
#[test]
fn a_false_schema_problem_is_labelled_by_its_keyword() {
    let dir = Dir::new();
    dir.write(
        "closed.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"add":{"input":{"type":"object","properties":{"title":{}},"additionalProperties":false}}}}"#,
    );
    let args = [
        "validate",
        "closed.obi.json",
        "--operation",
        "add",
        "--input",
        r#"{"title":"a","q":1}"#,
    ];
    let text = dir.run(&args);
    assert_eq!(
        (text.code, text.stdout.as_str()),
        (
            1,
            "add\n  input 1    fails\n             at /q: additionalProperties: member \"q\" is not allowed\n"
        )
    );
    let json = dir.run(&[&args[..], &["-F", "json"]].concat()).json();
    assert_eq!(
        json["documents"][0]["results"][0]["problems"][0]["code"],
        "additionalProperties"
    );
}

// ---- An OBI inside another file (ob validate --at, choice 74)

/// A test fixture that holds two OBIs, as the interfaces repository's
/// comparison fixtures do: /left repeats a required name (OBI-10).
const FIXTURE: &str = r#"{
  "description": "Required names inside not.",
  "left": {
    "openbindings": "0.2.0",
    "operations": {
      "test": { "input": { "not": { "required": ["b", "a", "a"] } } }
    }
  },
  "right": { "openbindings": "0.2.0", "operations": { "test": {} } }
}
"#;

/// The sample document inside a case, four columns in and two lines down,
/// with an example input that fails its schema.
fn carrier() -> String {
    let tasks = built_in_tasks().replacen(
        r#""input": { "title": "Plan the release" }"#,
        r#""input": { "title": 42 }"#,
        1,
    );
    let indented: Vec<String> = tasks
        .trim_end()
        .lines()
        .enumerate()
        .map(|(i, line)| {
            if i == 0 {
                line.to_owned()
            } else {
                format!("    {line}")
            }
        })
        .collect();
    format!(
        "{{\n  \"cases\": [\n    {{\"name\": \"tasks\", \"interface\": {}}}\n  ]\n}}\n",
        indented.join("\n")
    )
}

/// The report schema, to check every --at report against.
fn validate_report_schema()
-> openbindings::PreparedSchema<openbindings_json_schema_evaluator::DefaultValidator> {
    let uri = "https://reports.test/1/validate.json";
    let common = "https://reports.test/1/common.json";
    openbindings::ExternalSchemas::new(
        [
            (uri, include_str!("../schemas/reports/1/validate.json")),
            (common, include_str!("../schemas/reports/1/common.json")),
        ]
        .map(|(uri, schema)| openbindings::ExternalSchema {
            uri: uri.to_owned(),
            document: openbindings::JsonValue::parse(schema).unwrap(),
        }),
    )
    .unwrap()
    .prepare(
        uri,
        &openbindings_json_schema_evaluator::DefaultEvaluator::new(),
    )
    .unwrap()
}

fn satisfies_report_schema(run: &Run) {
    let report = openbindings::JsonValue::parse(&run.stdout).unwrap();
    assert!(
        matches!(
            validate_report_schema().evaluate(&report),
            openbindings::ValueOutcome::Satisfies
        ),
        "{}",
        run.stdout
    );
}

#[test]
fn at_checks_each_obi_where_the_file_holds_it() {
    let dir = Dir::new();
    dir.write("fixture.json", FIXTURE);
    let run = dir.run(&[
        "validate",
        "fixture.json",
        "--at",
        "/left",
        "--at",
        "/right",
    ]);
    // The finding is at the file's line and character column, and its
    // pointer counts from the file's root, so an editor and jq reach it.
    assert_eq!(
        (run.code, run.stdout.as_str(), run.stderr.as_str()),
        (
            1,
            "fixture.json:6:49: OBI-10: the value of the required keyword does not satisfy the JSON Schema 2020-12 meta-schema (at /left/operations/test/input/not/required)
fixture.json at /left: non-conformant, 1 finding (OpenBindings 0.2.0, revision ca72aff)
fixture.json at /right: conformant (OpenBindings 0.2.0, revision ca72aff)
",
            "hint: correct the reported OBI-10 violation at /left/operations/test/input/not/required and run ob validate again\n"
        )
    );
    let file: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
    assert_eq!(
        file.pointer("/left/operations/test/input/not/required"),
        Some(&serde_json::json!(["b", "a", "a"]))
    );
    assert_eq!(&FIXTURE[158..159], "[");
    // JSON: one entry per document and pointer, each with at as given.
    let json = dir.run(&[
        "validate",
        "fixture.json",
        "--at",
        "/left",
        "--at",
        "/right",
        "-F",
        "json",
    ]);
    satisfies_report_schema(&json);
    let entries = &json.json()["documents"];
    assert_eq!(entries[0]["document"], "fixture.json");
    assert_eq!(entries[0]["at"], "/left");
    assert_eq!(entries[0]["conclusion"], "non-conformant");
    assert_eq!(
        entries[0]["findings"][0]["location"],
        serde_json::json!({"pointer": "/left/operations/test/input/not/required", "line": 6, "column": 49, "offset": 158})
    );
    assert_eq!(entries[1]["at"], "/right");
    assert_eq!(entries[1]["conclusion"], "conformant");
    // at follows document, as section 5 orders the members.
    assert!(json.stdout.contains(
        "\"document\": \"fixture.json\",\n      \"at\": \"/left\",\n      \"specification\""
    ));
    // Each pointer in each file, in order; -q answers through the status.
    dir.write("other.json", FIXTURE.replace("\"a\", \"a\"", "\"a\""));
    let run = dir.run(&[
        "validate",
        "fixture.json",
        "other.json",
        "--at",
        "/right",
        "--at",
        "/left",
    ]);
    let results: Vec<_> = run.stdout.lines().filter(|l| l.contains(" at /")).collect();
    assert_eq!(
        results,
        [
            "fixture.json at /right: conformant (OpenBindings 0.2.0, revision ca72aff)",
            "fixture.json at /left: non-conformant, 1 finding (OpenBindings 0.2.0, revision ca72aff)",
            "other.json at /right: conformant (OpenBindings 0.2.0, revision ca72aff)",
            "other.json at /left: conformant (OpenBindings 0.2.0, revision ca72aff)",
        ]
    );
    let quiet = dir.run(&["validate", "other.json", "--at", "/left", "-q"]);
    assert_eq!(
        (quiet.code, quiet.stdout.as_str(), quiet.stderr.as_str()),
        (0, "", "")
    );
}

/// A repeated member inside the OBI is its own OBI-01 finding; one on the
/// way to it leaves the pointer no one value to identify, which JSON's own
/// parsers would each choose silently; one elsewhere in the file is not the
/// OBI's.
#[test]
fn at_finds_repeated_members_where_they_matter() {
    let dir = Dir::new();
    dir.write(
        "inner.json",
        "{\n  \"left\": {\n    \"openbindings\": \"0.2.0\",\n    \"operations\": { \"a\": {}, \"a\": {} }\n  },\n  \"note\": 1,\n  \"note\": 2\n}\n",
    );
    let run = dir.run(&["validate", "inner.json", "--at", "/left"]);
    assert_eq!(
        (run.code, run.stdout.as_str()),
        (
            1,
            "inner.json:4:30: OBI-01: object repeats a decoded member name (at /left/operations/a)
inner.json at /left: non-conformant, 1 finding (OpenBindings 0.2.0, revision ca72aff)
"
        )
    );
    dir.write(
        "outer.json",
        r#"{"cases": [{"left": {"openbindings": "0.2.0", "operations": {}}, "left": {}}], "right": {"openbindings": "0.2.0", "operations": {}}}"#,
    );
    let run = dir.run(&[
        "validate",
        "outer.json",
        "--at",
        "/cases/0/left",
        "--at",
        "/right",
    ]);
    assert_eq!(
        (run.code, run.stdout.as_str(), run.stderr.as_str()),
        (
            2,
            "outer.json at /right: conformant (OpenBindings 0.2.0, revision ca72aff)\n",
            "error: outer.json repeats the member \"left\" in the object at /cases/0, so /cases/0/left identifies no one value (ERR_DOCUMENT_UNREADABLE)\nhint: keep one member with that name or choose a different --at pointer\n"
        )
    );
    let json = dir.run(&[
        "validate",
        "outer.json",
        "--at",
        "/cases/0/left",
        "-F",
        "json",
    ]);
    satisfies_report_schema(&json);
    assert_eq!(
        json.json()["documents"][0],
        serde_json::json!({
            "document": "outer.json",
            "at": "/cases/0/left",
            "conclusion": "not-checked",
            "error": {
                "code": "ERR_DOCUMENT_UNREADABLE",
                "message": "outer.json repeats the member \"left\" in the object at /cases/0, so /cases/0/left identifies no one value",
                "details": [],
                "reason": "not-readable"
            }
        })
    );
}

#[test]
fn a_pointer_that_reaches_no_value_is_its_entrys_error() {
    let dir = Dir::new();
    dir.write("fixture.json", FIXTURE);
    for (pointer, shown) in [
        ("/middle", "/middle"),
        (
            "/left/operations/test/input/not/required/3",
            "/left/operations/test/input/not/required/3",
        ),
        (
            "/left/operations/test/input/not/required/01",
            "/left/operations/test/input/not/required/01",
        ),
        ("/description/0", "/description/0"),
        ("/", "/"),
    ] {
        let run = dir.run(&[
            "validate",
            "fixture.json",
            "--at",
            pointer,
            "--at",
            "/right",
        ]);
        assert_eq!(
            (run.code, run.stdout.as_str(), run.stderr),
            (
                2,
                "fixture.json at /right: conformant (OpenBindings 0.2.0, revision ca72aff)\n",
                format!(
                    "error: fixture.json has no value at {shown} (ERR_DOCUMENT_UNREADABLE)\nhint: give --at a pointer to an existing value or omit it to check the whole document\n"
                )
            ),
            "{pointer}"
        );
    }
}

/// A file ob cannot read is one error, and an entry not checked for each
/// of its pointers.
#[test]
fn a_file_ob_cannot_read_leaves_each_of_its_entries_unchecked() {
    let dir = Dir::new();
    dir.write(
        "broken.json",
        "{\"left\": {\"openbindings\": \"0.2.0\", \"operations\": {}},\n \"right\": [1, 2,]}\n",
    );
    let args = [
        "validate",
        "broken.json",
        "nope.json",
        "--at",
        "/left",
        "--at",
        "/right",
    ];
    let run = dir.run(&args);
    assert_eq!(
        (run.code, run.stdout.as_str(), run.stderr.as_str()),
        (
            2,
            "",
            "error: broken.json is not JSON: expected a JSON value at byte 70 (ERR_DOCUMENT_UNREADABLE)\nhint: correct the JSON at the reported byte\nerror: nope.json does not exist (ERR_DOCUMENT_UNREADABLE)\nhint: check the path, or run ob init nope.json to start a new document\n"
        )
    );
    let json = dir.run(&[&args[..], &["-F", "json"]].concat());
    satisfies_report_schema(&json);
    let entries: Vec<_> = json.json()["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["document"].as_str().unwrap().to_owned(),
                e["at"].as_str().unwrap().to_owned(),
                e["conclusion"].as_str().unwrap().to_owned(),
                e["error"]["code"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let entry = |d: &str, at: &str| {
        (
            d.to_owned(),
            at.to_owned(),
            "not-checked".to_owned(),
            "ERR_DOCUMENT_UNREADABLE".to_owned(),
        )
    };
    assert_eq!(
        entries,
        [
            entry("broken.json", "/left"),
            entry("broken.json", "/right"),
            entry("nope.json", "/left"),
            entry("nope.json", "/right"),
        ]
    );
}

#[test]
fn at_takes_a_json_pointer_and_checks_documents_only() {
    let dir = Dir::new();
    dir.write("fixture.json", FIXTURE);
    for (args, message) in [
        (
            &["validate", "fixture.json", "--at", "left"][..],
            "error: --at takes a JSON Pointer, such as /left, not \"left\"",
        ),
        (
            &["validate", "fixture.json", "--at", "/left", "--at", "/a~2"][..],
            "error: --at takes a JSON Pointer, such as /left, not \"/a~2\"",
        ),
        (
            &[
                "validate",
                "fixture.json",
                "--at",
                "/left",
                "--operation",
                "test",
                "--input",
                "1",
            ][..],
            "error: --at does not combine with --input or --output",
        ),
        (
            &[
                "validate",
                "fixture.json",
                "--at",
                "/left",
                "--operation",
                "test",
                "--output",
                "1",
                "-F",
                "json",
            ][..],
            "error: --at does not combine with --input or --output",
        ),
    ] {
        let run = dir.run(args);
        assert_eq!(
            (run.code, run.stdout.as_str(), run.stderr),
            (
                2,
                "",
                format!("{message}\nhint: ob validate --help shows the syntax\n")
            ),
            "{args:?}"
        );
    }
}

/// --kinds and --examples check the OBI as they check a document: every
/// finding at the file's place, an example value's problem at its pointer
/// within the value; the commands hints give carry --at, and none reads
/// or changes the whole file as a document.
#[test]
fn at_combines_with_kinds_and_examples() {
    let dir = Dir::new();
    dir.write("carrier.json", carrier());
    let at = ["validate", "carrier.json", "--at", "/cases/0/interface"];
    let run = dir.run(&[&at[..], &["--kinds", "--examples"]].concat());
    assert_eq!(
        (run.code, run.stdout.as_str(), run.stderr.as_str()),
        (
            1,
            "carrier.json:68:22: example.mcp@1: source data: no verdict (kind-unsupported): no provider describes example.mcp@1 (at /cases/0/interface/sources/mcpServer)
carrier.json:82:27: example.mcp@1: binding data: no verdict (kind-unsupported): no provider describes example.mcp@1 (at /cases/0/interface/bindings/createTask.mcp)
createTask
  example basic, input    fails
                          carrier.json:22:35: type: 42 is not a string (at /title)
  example basic, output   satisfies
carrier.json at /cases/0/interface: conformant; 2 kind checks without a verdict; 1 of 2 example values fails its schema (OpenBindings 0.2.0, revision ca72aff)
",
            "warning: the target of each of 3 bindings in carrier.json at /cases/0/interface was not checked: source httpApi holds a description this ob cannot read (openbindings.openapi.document-retrieval-unimplemented)
  binding createTask.http (at /cases/0/interface/bindings/createTask.http/data/path)
  binding listTasks.http (at /cases/0/interface/bindings/listTasks.http/data/path)
  binding completeTask.http (at /cases/0/interface/bindings/completeTask.http/data/path)
hint: run ob kind to list available kinds or register a delegate for it with ob provider add
hint: correct the input value at the reported location to meet the schema of createTask
"
        )
    );
    let text = carrier();
    let line = |n: usize| text.lines().nth(n - 1).unwrap().to_owned();
    assert!(line(22)[34..].starts_with("42 }"));
    assert_eq!(&line(68)[..22], "        \"mcpServer\": {");
    let json = dir.run(&[&at[..], &["--kinds", "--examples", "-F", "json"]].concat());
    satisfies_report_schema(&json);
    let entry = &json.json()["documents"][0];
    assert_eq!(entry["at"], "/cases/0/interface");
    assert_eq!(
        entry["examples"][0]["problems"][0]["location"],
        serde_json::json!({"pointer": "/title", "line": 22, "column": 35, "offset": 697})
    );
    assert_eq!(&text[697..699], "42");
    assert_eq!(
        entry["kinds"][2]["warnings"][0]["location"]["pointer"],
        "/cases/0/interface/bindings/createTask.http/data/path"
    );
    // The plain check warns of the failing example with the command that
    // lists it, which names the pointer, quoted for the shell where it
    // needs it, and a document on standard input by its placeholder.
    let run = dir.run(&at);
    assert_eq!(
        (run.code, run.stderr.as_str()),
        (
            0,
            "warning: an example value fails its schema; ob validate carrier.json --at /cases/0/interface --examples lists it\n"
        )
    );
    let spaced = text.replacen("\"cases\"", "\"my cases\"", 1);
    dir.write("spaced.json", &spaced);
    let run = dir.run(&["validate", "spaced.json", "--at", "/my cases/0/interface"]);
    assert_eq!(
        run.stderr,
        "warning: an example value fails its schema; ob validate spaced.json --at '/my cases/0/interface' --examples lists it\n"
    );
    let run = dir.run_with(
        &[
            "validate",
            "-",
            "--at",
            "/my cases/0/interface",
            "--at",
            "/my cases/1",
        ],
        spaced.as_bytes(),
    );
    assert_eq!(
        (run.code, run.stdout.as_str(), run.stderr.as_str()),
        (
            2,
            "<stdin> at /my cases/0/interface: conformant (OpenBindings 0.2.0, revision ca72aff)\n",
            "warning: an example value fails its schema; ob validate '<obi>' --at '/my cases/0/interface' --examples lists it
error: <stdin> has no value at /my cases/1 (ERR_DOCUMENT_UNREADABLE)\nhint: give --at a pointer to an existing value or omit it to check the whole document
"
        )
    );
    // Several entries: each example group names its entry.
    let run = dir.run(
        &[
            &at[..],
            &[
                "--at",
                "/cases/0/interface",
                "--examples",
                "--operation",
                "createTask",
            ],
        ]
        .concat(),
    );
    let groups: Vec<_> = run
        .stdout
        .lines()
        .filter(|l| l.ends_with(": createTask"))
        .collect();
    assert_eq!(
        groups,
        ["carrier.json at /cases/0/interface: createTask"; 2]
    );
}

/// A document from 0.1, the released line before this one, is refused as it
/// is, with the commands that make a new one; they are run here as given.
#[test]
fn a_refused_0_1_document_names_the_steps_to_a_new_one() {
    let dir = Dir::new();
    let old = r##"{"openbindings": "0.1.0", "operations": {"listTasks": {}},
"sources": {"api": {"format": "openapi@3.1", "location": "openapi.json"}},
"bindings": {"listTasks.api": {"operation": "listTasks", "source": "api", "ref": "#/paths/~1tasks/get"}}}"##;
    dir.write("old.json", old);
    dir.write(
        "openapi.json",
        r#"{"openapi": "3.1.0", "info": {"title": "Tasks", "version": "1"},
"servers": [{"url": "https://api.example.com"}],
"paths": {"/tasks": {"get": {"operationId": "listTasks", "responses": {"200": {"description": "Tasks"}}}}}}"#,
    );
    let hints = [
        "ob does not convert 0.1 documents; make a new one from an OpenAPI description with ob init <new-obi>, then ob source add <new-obi> <key> --from <description> --pull",
        "ob kind lists the source kinds this ob supports; a 0.1 source that fits none of them has no built-in replacement",
    ];
    let error = "old.json declares OpenBindings 0.1.0, outside the 0.2 line this ob reads, so it is not checked";
    let text = format!(
        "error: {error} (ERR_UNSUPPORTED_VERSION)\nhint: {}\nhint: {}\n",
        hints[0], hints[1]
    );
    for args in [
        &["validate", "old.json"][..],
        &["show", "old.json"],
        &["source", "pull", "old.json"],
        &["invoke", "old.json", "listTasks"],
    ] {
        let run = dir.run(args);
        assert_eq!(
            (run.code, run.stderr.as_str()),
            (3, text.as_str()),
            "{args:?}"
        );
    }
    let run = dir.run(&["init", "new.json"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let run = dir.run(&[
        "source",
        "add",
        "new.json",
        "api",
        "--from",
        "openapi.json",
        "--pull",
    ]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(dir.run(&["show", "new.json", "listTasks"]).code, 0);
    assert_eq!(dir.run(&["validate", "new.json", "--kinds"]).code, 0);
    assert_eq!(fs::read_to_string(dir.0.join("old.json")).unwrap(), old);
}

/// An external schema keeps its warning, located in the file, but no
/// ob bundle command, which changes whole documents; the empty pointer
/// selects the whole file, its columns counted in characters.
#[test]
fn at_names_its_pointer_in_every_line_about_the_obi() {
    let dir = Dir::new();
    dir.write(
        "ext.json",
        r#"{"clé": {"openbindings": "0.2.0", "operations": {"x": {"input": {"$ref": "https://schemas.example.com/x.json"}}}}}"#,
    );
    let run = dir.run(&["validate", "ext.json", "--at", "/clé"]);
    assert_eq!(
        (run.code, run.stdout.as_str(), run.stderr.as_str()),
        (
            0,
            "ext.json at /clé: conformant (OpenBindings 0.2.0, revision ca72aff)\n",
            "warning: ext.json at /clé references a schema it does not contain\n  https://schemas.example.com/x.json (at /clé/operations/x/input/$ref)\n"
        )
    );
    let json = dir.run(&["validate", "ext.json", "--at", "/clé", "-F", "json"]);
    satisfies_report_schema(&json);
    // é is one character, two bytes.
    assert_eq!(
        json.json()["documents"][0]["externalSchemas"][0]["references"][0],
        serde_json::json!({"pointer": "/clé/operations/x/input/$ref", "line": 1, "column": 74, "offset": 74})
    );
    let run = dir.run(&["validate", "ext.json", "--at", ""]);
    assert_eq!(run.code, 1);
    assert!(
        run.stdout.ends_with(
            "ext.json at /: non-conformant, 3 findings (OpenBindings 0.2.0, revision ca72aff)\n"
        ),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("ext.json:1:2: OBI-02: \"clé\" is not a field OpenBindings defines for the document (at /clé)\n"));
    assert_eq!(
        dir.run(&["validate", "ext.json", "--at", "", "-F", "json"])
            .json()["documents"][0]["at"],
        ""
    );
    // Its own openbindings member declares its version (R2).
    dir.write(
        "future.json",
        r#"{"left": {"openbindings": "0.3.0", "operations": {}}}"#,
    );
    let run = dir.run(&["validate", "future.json", "--at", "/left"]);
    assert_eq!(
        (run.code, run.stderr.as_str()),
        (
            3,
            "error: future.json at /left declares OpenBindings 0.3.0, outside the 0.2 line this ob reads, so it is not checked (ERR_UNSUPPORTED_VERSION)\nhint: ob help documents says which versions this ob reads\n"
        )
    );
    // Its references resolve within it, never within the file (section 7).
    dir.write(
        "refs.json",
        r##"{"schemas": {"T": {}}, "left": {"openbindings": "0.2.0", "operations": {"x": {"input": {"$ref": "#/schemas/T"}}}, "schemas": {"T": {"type": "string"}}}, "right": {"openbindings": "0.2.0", "operations": {"x": {"input": {"$ref": "#/schemas/T"}}}}}"##,
    );
    let run = dir.run(&["validate", "refs.json", "--at", "/left", "--at", "/right"]);
    assert_eq!(run.code, 1);
    assert!(
        run.stdout.contains("refs.json at /left: conformant"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains(
            "OBI-12: \"#/schemas/T\" identifies no schema (at /right/operations/x/input/$ref)"
        ),
        "{}",
        run.stdout
    );
}

/// With --operation and --examples, an operation the OBI lacks is refused
/// with its operations, and no ob show command, which reads a whole file.
#[test]
fn at_lists_an_obis_operations_without_ob_show() {
    let dir = Dir::new();
    let operations: Vec<String> = (0..21).map(|n| format!("\"op{n:02}\": {{}}")).collect();
    dir.write(
        "many.json",
        format!(
            "{{\"left\": {{\"openbindings\": \"0.2.0\", \"operations\": {{{}}}}}}}",
            operations.join(", ")
        ),
    );
    let run = dir.run(&[
        "validate",
        "many.json",
        "--at",
        "/left",
        "--examples",
        "--operation",
        "zzz",
    ]);
    assert_eq!(run.code, 2, "{run:?}");
    assert!(!run.stderr.contains("ob show"), "{}", run.stderr);
    assert!(run.stderr.contains("\n  op20\n"), "{}", run.stderr);
    let json = dir.run(&[
        "validate",
        "many.json",
        "--at",
        "/left",
        "--examples",
        "--operation",
        "zzz",
        "-F",
        "json",
    ]);
    satisfies_report_schema(&json);
    assert_eq!(json.json()["documents"][0]["at"], "/left");
}

#[test]
#[ignore = "requires a loopback listener"]
fn at_reads_a_url_as_served() {
    let dir = Dir::new();
    let served = serve(200, FIXTURE);
    let url = format!("{served}/fixture.json");
    let run = dir.run(&["validate", &url, "--at", "/right", "--at", "/left"]);
    assert_eq!(
        (run.code, run.stdout),
        (
            1,
            format!(
                "{url} at /right: conformant (OpenBindings 0.2.0, revision ca72aff)
{url}:6:49: OBI-10: the value of the required keyword does not satisfy the JSON Schema 2020-12 meta-schema (at /left/operations/test/input/not/required)
{url} at /left: non-conformant, 1 finding (OpenBindings 0.2.0, revision ca72aff)
"
            )
        )
    );
    let absent = serve(404, "");
    let run = dir.run(&[
        "validate",
        &format!("{absent}/fixture.json"),
        "--at",
        "/left",
    ]);
    assert_eq!(
        (run.code, run.stderr),
        (
            2,
            format!(
                "error: {absent}/fixture.json does not exist (ERR_DOCUMENT_UNREADABLE)\nhint: give the document's final URL or a local document file\n"
            )
        )
    );
}

/// R4, R7 and STYLE S4 (choice 75): a name that identifies no operation is
/// the Operation Invoker's ERR_OPERATION_NOT_FOUND in every command that
/// takes one, with a close name or a list of what there is alike, and in a
/// document that does not conform too. No other part has a code, and no
/// other usage error has one either.
#[test]
fn a_name_that_identifies_no_operation_has_one_code_in_every_command() {
    let dir = Dir::new();
    dir.write(
        "draft",
        r#"{"openbindings":"0.2.0","operations":{"createTask":{}},"unknown":1}"#,
    );
    let error = |args: &[&str]| {
        let run = dir.run(args);
        assert_eq!((run.code, run.stdout.as_str()), (2, ""), "{args:?}");
        let error = run.stderr.find("error: ").expect("an error line");
        run.stderr[error..].to_owned()
    };
    let close = |doc: &str, hint: &str| {
        format!(
            "error: no operation named \"craeteTask\" in {doc} (ERR_OPERATION_NOT_FOUND)\n\
             hint: did you mean {hint}?\n"
        )
    };
    let validate = ["validate", "tasks.obi.json", "--operation", "craeteTask"];
    for (args, expected) in [
        (
            &[&validate[..], &["--input", "{}"]].concat()[..],
            close("tasks.obi.json", "createTask"),
        ),
        (
            &[&validate[..], &["--examples"]].concat(),
            close("tasks.obi.json", "createTask"),
        ),
        (
            &["invoke", "tasks.obi.json", "craeteTask"],
            close("tasks.obi.json", "createTask") + "hint: ob source pull tasks.obi.json --check lists anything the sources leave out\n",
        ),
        (
            &["show", "tasks.obi.json", "craeteTask"],
            close("tasks.obi.json", "createTask"),
        ),
        (
            &["show", "tasks.obi.json", "operations/craeteTask"],
            close("tasks.obi.json", "operations/createTask"),
        ),
        (
            &["show", "draft", "craeteTask"],
            close("draft", "createTask"),
        ),
        (
            &["show", "draft", "operations/craeteTask"],
            close("draft", "operations/createTask"),
        ),
        (
            &["show", "draft", "zzzz"],
            "error: no operation named \"zzzz\" in draft; it has 1 operation (ERR_OPERATION_NOT_FOUND)\n  createTask\nhint: choose a listed operation or give the document that declares the intended operation\n"
                .to_owned(),
        ),
        (
            &["show", "tasks.obi.json", "Task"],
            "error: no operation named \"Task\" in tasks.obi.json (ERR_OPERATION_NOT_FOUND)\nhint: did you mean schemas/Task?\n"
                .to_owned(),
        ),
    ] {
        assert_eq!(error(args), expected, "{args:?}");
    }
    for command in ["compat", "merge"] {
        let named = |name| {
            [
                command,
                "tasks.obi.json",
                "acme-tasks.obi.json",
                "--operation",
                name,
            ]
        };
        assert_eq!(
            error(&named("acme.tasks.listTask")),
            "error: no operation named \"acme.tasks.listTask\" in acme-tasks.obi.json (ERR_OPERATION_NOT_FOUND)\n\
             hint: did you mean acme.tasks.listTasks?\n"
        );
        assert_eq!(
            error(&named("nosuch")),
            "error: no operation named \"nosuch\" in acme-tasks.obi.json; it has 3 operations (ERR_OPERATION_NOT_FOUND)\n\
             \x20 acme.tasks.createTask\n  acme.tasks.listTasks\n  acme.tasks.deleteTask\nhint: choose a listed operation or give the document that declares the intended operation\n"
        );
    }
    for args in [
        &["show", "tasks.obi.json", "schemas/Tsak"][..],
        &["show", "tasks.obi.json", "sources/nope"],
        &["show", "tasks.obi.json", "bindings/nope"],
        &["show", "tasks.obi.json", "dependencies/nope"],
        &["show", "tasks.obi.json", "operation/createTask"],
        &[
            "compat",
            "acme-tasks.obi.json",
            "tasks.obi.json",
            "--dependency",
            "nope",
        ],
        &["validate", "-F", "yaml", "tasks.obi.json"],
    ] {
        assert!(!error(args).contains("(ERR_"), "{args:?}");
    }
}

#[test]
fn unexposed_output_headers_warn_at_each_map_entry_beside_the_verdict() {
    let dir = Dir::new();
    let mut doc = serde_json::json!({
        "openbindings":"0.2.0","operations":{"signIn":{}},
        "sources":{"s":{"kind":"local.openapi-3.1.r4","data":{"document":{
            "openapi":"3.1.0","info":{"title":"Test","version":"1"},
            "paths":{"/login":{"post":{"responses":{"204":{"description":"done"}}}}}
        }}}},
        "bindings":{"b":{"operation":"signIn","source":"s","data":{"method":"post","path":"/login",
            "output":{"header":{"Set-Cookie":"cookie","content-length":"size","x-trace":"trace"}}}}}
    });
    for (path, method, verdict) in [
        ("/login", "post", "satisfies"),
        ("/missing", "post", "fails"),
        ("/login", "invalid", "fails"),
    ] {
        doc["bindings"]["b"]["data"]["method"] = method.into();
        doc["bindings"]["b"]["data"]["path"] = path.into();
        dir.write("login", doc.to_string());
        let run = dir.run(&["validate", "login", "--kinds", "-Fjson"]);
        assert_eq!(run.code, i32::from(verdict == "fails"), "{}", run.stderr);
        satisfies_report_schema(&run);
        let report = run.json();
        let binding = &report["documents"][0]["kinds"][1];
        assert_eq!(binding["outcome"], verdict);
        let warnings = binding["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 2);
        for name in ["Set-Cookie", "content-length"] {
            let pointer = format!("/bindings/b/data/output/header/{name}");
            assert!(warnings.iter().any(|w| w["location"]["pointer"] == pointer
                && w["message"].as_str().unwrap().contains("OA31-123")));
            assert!(run.stderr.contains(&pointer));
        }
    }
    let plain = dir.run(&["validate", "login"]);
    assert!(!plain.stderr.contains("OA31-123"));
}
