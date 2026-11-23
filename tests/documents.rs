//! The document commands at the CLI boundary. Golden text is from the draft's
//! sessions. The two stale constants in the transcript are documented in REPORT.md.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

const TASKS: &str = include_str!("fixtures/validate/tasks.obi.json");
const ACME: &str = include_str!("fixtures/validate/acme-tasks.obi.json");
const DRAFT: &str = include_str!("fixtures/validate/draft.obi.json");
const PACKED: &str = include_str!("fixtures/documents/j19-packed.json");
const MIN: &str = "{\"openbindings\":\"0.2.0\",\"operations\":{}}";
const BUMP: &str = r#"[{"op":"test","path":"/version","value":"1.4.0"},{"op":"replace","path":"/version","value":"1.5.0"}]"#;
struct Dir(TempDir);
impl Dir {
    fn new() -> Self {
        let dir = Self(tempfile::tempdir().unwrap());
        dir.put("tasks.obi.json", TASKS);
        dir
    }
    fn put(&self, name: &str, data: impl AsRef<[u8]>) {
        fs::write(self.0.path().join(name), data).unwrap();
    }
    fn get(&self, name: &str) -> String {
        fs::read_to_string(self.0.path().join(name)).unwrap()
    }
    fn run(&self, args: &[&str], stdin: impl AsRef<[u8]>) -> Output {
        // Stored context stays in the test's own plain-file store.
        let mut child = Command::new(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .current_dir(self.0.path())
            .env("OB_CONFIG_DIR", self.0.path().join("config"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_ref())
            .unwrap();
        child.wait_with_output().unwrap()
    }
}
trait Check {
    fn expect(self, code: i32, stdout: &str, stderr: &str);
    fn code(&self, code: i32);
    fn out(&self) -> &str;
    fn err(&self) -> &str;
}
impl Check for Output {
    fn expect(self, code: i32, stdout: &str, stderr: &str) {
        self.code(code);
        assert_eq!(self.out(), stdout);
        assert_eq!(self.err(), stderr);
    }
    fn code(&self, code: i32) {
        assert_eq!(self.status.code(), Some(code), "{self:?}");
    }
    fn out(&self) -> &str {
        std::str::from_utf8(&self.stdout).unwrap()
    }
    fn err(&self) -> &str {
        std::str::from_utf8(&self.stderr).unwrap()
    }
}

#[test]
fn j1_j2_show_the_published_copy_and_both_sample_overviews() {
    let d = Dir::new();
    d.put(
        "partners.obi.json",
        r#"{"openbindings":"0.2.0","name":"Partner Orders","version":"3.1.0","operations":{}}"#,
    );
    let r = d.run(&["show", "partners.obi.json"], "");
    r.code(0);
    assert_eq!(
        r.out().lines().next(),
        Some("Partner Orders, version 3.1.0, declares OpenBindings 0.2.0")
    );
    d.run(&["show", "tasks.obi.json"], "").expect(
        0,
        include_str!("fixtures/documents/j2-tasks.txt"),
        "",
    );
    d.put("acme-tasks.obi.json", ACME);
    d.run(&["show", "acme-tasks.obi.json"], "").expect(
        0,
        include_str!("fixtures/documents/j2-acme.txt"),
        "",
    );
    d.run(&["show", "-", "-F", "json"], TASKS)
        .expect(0, TASKS, "");
}

#[test]
fn j5_show_reads_drafts_marks_bad_shapes_and_keeps_raw_bytes() {
    let d = Dir::new();
    d.put("draft.obi.json", DRAFT);
    let (warning, out) = include_str!("fixtures/documents/j5-draft.txt")
        .split_once('\n')
        .unwrap();
    d.run(&["show", "draft.obi.json"], "")
        .expect(0, out, &format!("{warning}\n"));
    d.run(&["show", "draft.obi.json", "-F", "json"], "")
        .expect(0, DRAFT, &format!("{warning}\n"));
    let other = r#"{"openbindings":"0.2.0","operations":{"one":{"aliases":[17]}},"sources":[]}"#;
    let r = d.run(&["show", "-"], other);
    r.code(0);
    assert!(
        r.out().contains("unreadable: <stdin>:1:")
            && r.out().contains("(at /operations/one/aliases/0)")
            && r.out().contains("(at /sources)")
    );
    assert_eq!(r.err().lines().count(), 1);
}

#[test]
fn show_uses_sdk_reference_targets_and_both_operation_roles() {
    let d = Dir::new();
    let data = r##"{"openbindings":"0.2.0","operations":{"a":{"input":{"$ref":"https://e.test/T"},"output":{"$ref":"#/schemas/T/$defs/s"}}},"sources":{"s":{"kind":"k","data":{"$ref":"#/schemas/T"}}},"bindings":{"b":{"operation":"a","source":"s"}},"dependencies":{"d":{"operation":"a"}},"schemas":{"T":{"$id":"https://e.test/T","$defs":{"s":true}}}}"##;
    let result = d.run(&["show", "-"], data);
    result.code(0);
    assert!(result.out().contains("realized through b; consumed by d"));
    assert!(result.out().contains("T   2 references"), "{result:?}");
    assert!(result.stderr.is_empty());
}

#[test]
fn show_keeps_a_descriptions_paragraphs_and_escapes_other_controls() {
    let d = Dir::new();
    let data = r#"{"openbindings":"0.2.0","name":"N\u001b[31m","description":"One.\r\n\nTwo\u0007.","operations":{}}"#;
    d.run(&["show", "-"], data).expect(
        0,
        "N\\u001b[31m, declares OpenBindings 0.2.0\nOne.\n\nTwo\\u0007.\n\nOperations\n  none\n",
        "",
    );
    let data = r#"{"openbindings":"0.2.0","description":7,"operations":{}}"#;
    let result = d.run(&["show", "-"], data);
    result.code(0);
    assert!(
        result.out().contains("\nunreadable: <stdin>:1:"),
        "{result:?}"
    );
}

#[test]
fn show_requires_a_readable_object_but_preserves_foreign_versions_even_with_duplicates() {
    let d = Dir::new();
    for input in [
        b"[".as_slice(),
        b"null",
        b"[]",
        b"\xff",
        b"\xef\xbb\xbf{}",
        br#"{"oops":"\ud800"}"#,
        br#"{"f":5,"f":6}"#,
    ] {
        for format in ["text", "json"] {
            let r = d.run(&["show", "-", "-F", format], input);
            r.code(2);
            assert!(r.stdout.is_empty());
            assert!(
                r.err()
                    .contains("hint: ob validate <obi> lists the findings")
            );
            assert!(r.err().contains("OBI-"));
        }
    }
    for version in ["0.3.0", "0.2.0-rc.1"] {
        let input = format!(" \n{{\"openbindings\":\"{version}\",\"a\":1,\"a\":2}} ");
        d.run(&["show", "-", "-F", "json"], &input)
            .expect(0, &input, "");
        let r = d.run(&["show", "-"], &input);
        r.code(3);
        assert!(r.err().contains("ERR_UNSUPPORTED_VERSION"));
        assert!(!r.err().contains("OBI-01"));
        d.run(&["fmt", "-"], &input).code(3);
    }
}

#[test]
fn j12_j13_init_formats_the_new_document_and_requires_force_to_replace() {
    let d = Dir::new();
    let billing = "{\n  \"openbindings\": \"0.2.0\",\n  \"name\": \"Billing\",\n  \"version\": \"0.1.0\",\n  \"operations\": {}\n}\n";
    d.run(
        &[
            "init",
            "billing.obi.json",
            "--name",
            "Billing",
            "--interface-version",
            "0.1.0",
        ],
        "",
    )
    .expect(0, "", "wrote billing.obi.json\n");
    assert_eq!(d.get("billing.obi.json"), billing);
    d.run(&["validate", "billing.obi.json"], "").expect(
        0,
        "billing.obi.json: conformant (OpenBindings 0.2.0, revision c1419c9)\n",
        "",
    );
    d.run(&["init", "billing.obi.json", "--name", "Billing"], "")
        .expect(
            3,
            "",
            "error: billing.obi.json already exists; give --force to replace it\n",
        );
    assert_eq!(d.get("billing.obi.json"), billing);
    d.run(&["init", "billing.obi.json", "--force"], "")
        .expect(0, "", "wrote billing.obi.json\n");
    assert!(!d.get("billing.obi.json").contains("Billing"));
    d.run(
        &[
            "init",
            "tasks-new.obi.json",
            "--name",
            "Task Manager",
            "--interface-version",
            "1.4.0",
        ],
        "",
    )
    .expect(0, "", "wrote tasks-new.obi.json\n");
    d.run(&["fmt", "--check", "tasks-new.obi.json"], "")
        .expect(0, "", "");
    let r = d.run(
        &[
            "init",
            "-",
            "--description",
            "-",
            "--interface-version",
            "release candidate 1",
        ],
        "",
    );
    r.code(0);
    assert_eq!(
        serde_json::from_slice::<Value>(&r.stdout).unwrap(),
        json!({"openbindings":"0.2.0","description":"-","version":"release candidate 1","operations":{}})
    );
    d.run(&["init", "empty", "--interface-version", ""], "")
        .code(2);
    assert!(!d.0.path().join("empty").exists());
    d.run(&["init", "absent/a"], "").code(2);
}

/// init takes -F json as every edit does (ut-docs friction 4): the report
/// holds the patch that wrote the document. With -, the document is the output.
#[test]
fn init_reports_the_patch_that_wrote_the_document() {
    let d = Dir::new();
    let r = d.run(&["init", "new.obi.json", "--name", "N", "-F", "json"], "");
    r.code(0);
    assert_eq!(r.err(), "wrote new.obi.json\n");
    let report: Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!(
        report,
        json!({"formatVersion": 1, "document": "new.obi.json", "change": "changed", "applied": true,
            "patch": [{"op": "add", "path": "", "value": {"openbindings": "0.2.0", "name": "N", "operations": {}}}]})
    );
    // The patch is laid out as every edit report lays out its patch (S12-2).
    assert!(r.out().contains(
        "  \"patch\": [\n    {\n      \"op\": \"add\",\n      \"path\": \"\",\n      \"value\": {\n        \"openbindings\": \"0.2.0\",\n        \"name\": \"N\",\n        \"operations\": {}\n      }\n    }\n  ]\n"
    ));
    let mut schema: Value =
        serde_json::from_str(include_str!("../docs/reports/v1/init.schema.json")).unwrap();
    schema["$id"] = json!("https://test.example/init-report");
    d.put(
        "contract",
        json!({"openbindings":"0.2.0","operations":{"report":{"input":schema}}}).to_string(),
    );
    d.put("report", &r.stdout);
    d.run(
        &[
            "validate",
            "contract",
            "--operation",
            "report",
            "--input",
            "@report",
            "-q",
        ],
        "",
    )
    .code(0);
    d.run(&["init", "-", "-F", "json"], "").expect(
        2,
        "",
        "error: -F json needs a file as <obi>: with -, standard output carries the new document\nhint: ob init --help shows the syntax\n",
    );
}

#[test]
fn j10_patch_applies_the_five_diff_operations() {
    let d = Dir::new();
    fs::create_dir(d.0.path().join("eu")).unwrap();
    d.put("eu/tasks.obi.json", TASKS);
    let patch = r#"[{"op":"replace","path":"/version","value":"1.5.0"},{"op":"add","path":"/operations/completeTask/input/properties/doneBy","value":{"type":"string"}},{"op":"replace","path":"/operations/completeTask/input/required","value":["id","doneBy"]},{"op":"add","path":"/operations/archiveTask","value":{}},{"op":"add","path":"/bindings/archiveTask.http","value":{"operation":"archiveTask","source":"httpApi"}}]"#;
    d.put("changes.json", patch);
    d.run(&["patch", "eu/tasks.obi.json", "changes.json"], "")
        .expect(0, "", "applied 5 changes: 3 add, 2 replace\n");
    d.run(&["validate", "eu/tasks.obi.json", "-q"], "")
        .expect(0, "", "");
    let result: Value = serde_json::from_str(&d.get("eu/tasks.obi.json")).unwrap();
    assert_eq!(result["version"], "1.5.0");
    assert_eq!(
        result["bindings"]["archiveTask.http"]["operation"],
        "archiveTask"
    );
}

/// A patch keeps a document in ob's layout, so `ob fmt --check` passes after
/// it (ut-docs friction 2). In another layout, the document keeps the bytes
/// the patch does not change, and what the patch writes is laid out as ob
/// fmt lays it out, in the document's own indent unit (round three,
/// e2e2-contracts: a 4-space document stays 4-space).
#[test]
fn patch_keeps_a_formatted_document_formatted() {
    let d = Dir::new();
    d.run(&["init", "new.obi.json", "--name", "N"], "").code(0);
    let p = r#"[{"op":"add","path":"/operations/createTask","value":{"input":{"type":"object","properties":{"title":{"type":"string"}},"required":["title"]},"output":{"type":"object"}}},{"op":"add","path":"/x-owner","value":"team"}]"#;
    d.put("p", p);
    d.run(&["patch", "new.obi.json", "p"], "")
        .expect(0, "", "applied 2 changes: 2 add\n");
    d.run(&["fmt", "--check", "new.obi.json"], "")
        .expect(0, "", "");
    assert!(
        d.get("new.obi.json")
            .contains("\n    \"createTask\": {\n      \"input\": {\n")
    );
    let other = "{\n    \"openbindings\": \"0.2.0\",\n    \"operations\": {}\n}\n";
    d.put("other", other);
    d.run(&["patch", "other", "p"], "").code(0);
    assert_eq!(
        d.get("other"),
        r#"{
    "openbindings": "0.2.0",
    "operations": {
        "createTask": {
            "input": {
                "type": "object",
                "properties": { "title": { "type": "string" } },
                "required": ["title"]
            },
            "output": { "type": "object" }
        }
    },
    "x-owner": "team"
}
"#
    );
    // A replaced value and an inserted element follow the document too,
    // whatever whitespace the patch file holds; in a document that puts
    // every member and element on a line of its own where ob fmt would
    // not, so does what the patch writes (round four, e2e3-dogfood F10).
    let revoke = "{\n    \"openbindings\": \"0.2.0\",\n    \"operations\": {\n        \"revoke\": {\n            \"input\": {\n                \"type\": \"object\",\n                \"required\": [\n                    \"token\"\n                ],\n                \"properties\": {\n                    \"token\": {\n                        \"type\": \"string\"\n                    }\n                }\n            }\n        }\n    }\n}\n";
    d.put("revoke", revoke);
    d.put(
        "break.patch",
        "[\n  {\n    \"op\": \"add\",\n    \"path\": \"/operations/revoke/input/properties/reason\",\n    \"value\": {\n      \"type\":   \"string\"\n    }\n  },\n  {\n    \"op\": \"add\",\n    \"path\": \"/operations/revoke/input/required/0\",\n    \"value\": \"reason\"\n  }\n]\n",
    );
    d.run(&["patch", "revoke", "break.patch"], "").code(0);
    assert_eq!(
        d.get("revoke"),
        revoke
            .replace(
                "[\n                    \"token\"",
                "[\n                    \"reason\",\n                    \"token\""
            )
            .replace(
                "                    }\n                }",
                "                    },\n                    \"reason\": {\n                        \"type\": \"string\"\n                    }\n                }"
            )
    );
    d.put("revoke", revoke);
    d.run(
        &["patch", "revoke", "-"],
        "[{\"op\": \"replace\", \"path\": \"/operations/revoke/input/required\",\n  \"value\": [\n\"token\",\n  \"reason\"]}]",
    )
    .code(0);
    assert_eq!(
        d.get("revoke"),
        revoke.replace(
            "[\n                    \"token\"\n                ]",
            "[\n                    \"token\",\n                    \"reason\"\n                ]"
        )
    );
}

#[test]
fn j14_patch_checks_its_precondition_and_warns_only_on_a_new_example_failure() {
    let d = Dir::new();
    d.run(&["patch", "tasks.obi.json", "-", "--dry-run"], BUMP)
        .expect(0, include_str!("fixtures/documents/j14-preview.txt"), "");
    assert_eq!(d.get("tasks.obi.json"), TASKS);
    d.run(&["patch", "tasks.obi.json", "-"], BUMP).expect(
        0,
        "",
        "applied 1 change: 1 replace (1 test held)\n",
    );
    assert_eq!(d.get("tasks.obi.json"), TASKS.replacen("1.4.0", "1.5.0", 1));
    d.run(&["patch","tasks.obi.json","-"],BUMP).expect(1,"","error: test failed at /version: the document has \"1.5.0\", the patch expects \"1.4.0\"; nothing was written\n");
    // The warning locates the problem as ob validate --examples does for
    // the same example (round five follow-up; draft J14 shows `at /:`).
    let trimmed = d.run(&["patch","tasks.obi.json","-"],r#"[{"op":"replace","path":"/operations/createTask/examples/basic/output","value":{"id":"t_1"}}]"#);
    let problem =
        "tasks.obi.json:21:21: anyOf: the value satisfies none of the alternatives (at /)";
    trimmed.expect(0,"",&format!("applied 1 change: 1 replace\nwarning: example basic of createTask: the patch changed its output value, which now fails the output schema\n  {problem}\n"));
    let examples = d.run(&["validate", "tasks.obi.json", "--examples"], "");
    examples.code(1);
    assert!(
        examples
            .out()
            .lines()
            .any(|line| line.trim_start() == problem),
        "{}",
        examples.out()
    );
    d.run(
        &["patch", "tasks.obi.json", "-"],
        r#"[{"op":"add","path":"/x-ok","value":true}]"#,
    )
    .expect(0, "", "applied 1 change: 1 add\n");
}

#[test]
fn j18_add_an_external_reference_without_fetching_it() {
    let d = Dir::new();
    d.run(&["patch","tasks.obi.json","-"],r#"[{"op":"add","path":"/schemas/Task/properties/dueDate","value":{"$ref":"https://schemas.example.com/common/date.json"}}]"#)
        .expect(0,"","applied 1 change: 1 add\n");
    let r = d.run(
        &[
            "validate",
            "tasks.obi.json",
            "--operation",
            "listTasks",
            "--output",
            r#"[{"id":"t_1","title":"Plan","dueDate":"2026-11-02"}]"#,
        ],
        "",
    );
    r.code(4);
    assert!(r.out().contains("resource-unavailable"));
}

#[test]
fn j19_fmt_checks_formats_hashes_and_shows_changes_across_files() {
    let d = Dir::new();
    d.put("packed.obi.json", PACKED);
    // The list is the answer; the hint says how to see each change.
    d.run(&["fmt", "--check", "tasks.obi.json", "packed.obi.json"], "")
        .expect(
            1,
            "packed.obi.json\n",
            "hint: --dry-run shows each change\n",
        );
    let canonical = || {
        let r = d.run(&["fmt", "--canonical", "packed.obi.json"], "");
        r.code(0);
        assert!(r.stderr.is_empty());
        r.stdout
    };
    let original = canonical();
    assert_eq!(
        format!("{:x}", Sha256::digest(&original)),
        "76db7d55936b12dfce7e26c1ecd7c6fd860ba984424bcb2d758ccfd813d1496b"
    );
    d.run(&["fmt", "packed.obi.json"], "")
        .expect(0, "", "formatted packed.obi.json\n");
    assert_eq!(d.get("packed.obi.json"), TASKS);
    d.run(&["fmt", "--check", "tasks.obi.json", "packed.obi.json"], "")
        .expect(0, "", "");
    assert_eq!(canonical(), original);
    d.run(&["fmt","--canonical","--check","packed.obi.json"],"").expect(2,"","error: --canonical cannot be used with --check: it writes nothing and prints other bytes\nhint: ob fmt --help shows the syntax\n");
    d.put(
        "billing.obi.json",
        "{\"openbindings\":\"0.2.0\",\"name\":\"Billing\",\"operations\":{}}\n",
    );
    d.run(
        &[
            "fmt",
            "--check",
            "--dry-run",
            "tasks.obi.json",
            "billing.obi.json",
        ],
        "",
    )
    .expect(1, include_str!("fixtures/documents/j19-preview.txt"), "");
    d.run(&["fmt", "--check", "billing.obi.json", "taks.obi.json"], "")
        .expect(
            2,
            "billing.obi.json\n",
            "error: taks.obi.json does not exist\nhint: --dry-run shows each change\n",
        );
}

#[test]
fn j20_patch_refuses_unknown_fields_and_accepts_extensions() {
    let d = Dir::new();
    d.run(&["patch","tasks.obi.json","-"],r#"[{"op":"add","path":"/owner","value":"tasks-team"}]"#).expect(3,"","error: the patch introduces a violation of OBI-02, a rule the document met, so nothing was written\n  tasks.obi.json after the patch: OBI-02: \"owner\" is not a field OpenBindings defines for the document (at /owner)\nhint: a field of your own is an extension, named with x- (spec §12), such as /x-owner\n");
    assert_eq!(d.get("tasks.obi.json"), TASKS);
    d.run(
        &["patch", "tasks.obi.json", "-"],
        r#"[{"op":"add","path":"/x-owner","value":"tasks-team"}]"#,
    )
    .expect(0, "", "applied 1 change: 1 add\n");
    let r = d.run(&["show", "tasks.obi.json", "-F", "json"], "");
    r.code(0);
    assert_eq!(
        serde_json::from_slice::<Value>(&r.stdout).unwrap()["x-owner"],
        "tasks-team"
    );
}

/// R6 and fmt's help keep --canonical to one document, so the refusal says
/// how to digest several (ut-docs friction 4); --canonical prints bytes, not
/// a report, so it takes no -F json.
#[test]
fn fmt_refuses_several_canonical_documents_and_a_canonical_report() {
    let d = Dir::new();
    d.put("packed.obi.json", PACKED);
    d.run(&["fmt", "--canonical", "tasks.obi.json", "packed.obi.json"], "").expect(
        2,
        "",
        "error: --canonical prints the RFC 8785 bytes of one document, so it takes one <obi>\nhint: give it one document at a time: for f in tasks.obi.json packed.obi.json; do ob fmt --canonical \"$f\" | shasum -a 256; done\n",
    );
    d.run(&["fmt", "--canonical", "--format=json", "tasks.obi.json"], "").expect(
        2,
        "",
        "error: --canonical cannot be used with -F json: it prints the RFC 8785 bytes, not a report\nhint: ob fmt --help shows the syntax\n",
    );
}

/// e2e3-ci F4 and e2e3-dogfood F3: fmt --check lists names with controls
/// escaped, so a name holding a newline and one holding the six characters
/// \u000a read alike. -F json gives each name as a JSON string, in one
/// report shaped like validate's, with an entry for each document it could
/// not format; it holds no patch, since formatting changes no value.
#[cfg(unix)]
#[test]
fn fmt_reports_each_document_in_json_with_its_exact_name() {
    let d = Dir::new();
    let (newline, escaped) = ("real\nname.obi.json", "lit\\u000aname.obi.json");
    d.put(newline, MIN);
    d.put(escaped, MIN);
    d.put("package.json", "{\"name\":\"x\"}");
    let entry = |name: &str, change: &str, applied: bool| json!({"document": name, "change": change, "applied": applied});
    let r = d.run(
        &[
            "fmt",
            "--check",
            "-F",
            "json",
            newline,
            escaped,
            "tasks.obi.json",
            "missing.json",
            "package.json",
        ],
        "",
    );
    r.code(2);
    let report: Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!(
        report,
        json!({"formatVersion": 1, "documents": [
            entry(newline, "changed", false),
            entry(escaped, "changed", false),
            entry("tasks.obi.json", "no-change", false),
            {"document": "missing.json", "error": {"code": "ERR_DOCUMENT_UNREADABLE", "message": "missing.json does not exist"}},
            {"document": "package.json", "error": {"code": "ERR_DOCUMENT_NON_CONFORMANT", "message": "package.json declares no OpenBindings version (OBI-03), so ob does not format it"}},
        ]})
    );
    // Standard error is unchanged by -F (STYLE S1): the errors, no list.
    assert!(
        r.err()
            .starts_with("error: missing.json does not exist\nerror: package.json")
    );
    assert_eq!(d.get(newline), MIN);
    // A run that writes says what it applied; standard input checks alike.
    let r = d.run(&["fmt", "-F", "json", newline, "tasks.obi.json"], "");
    r.code(0);
    assert_eq!(
        serde_json::from_slice::<Value>(&r.stdout).unwrap()["documents"],
        json!([
            entry(newline, "changed", true),
            entry("tasks.obi.json", "no-change", false)
        ])
    );
    assert_eq!(
        r.err(),
        "formatted real\\u000aname.obi.json\nno change to tasks.obi.json\n"
    );
    let r = d.run(&["fmt", "-", "--check", "-F", "json"], MIN);
    r.code(1);
    assert_eq!(
        serde_json::from_slice::<Value>(&r.stdout).unwrap()["documents"],
        json!([entry("-", "changed", false)])
    );
    d.run(&["fmt", "-", "-F", "json"], MIN).expect(
        2,
        "",
        "error: -F json needs --check or --dry-run when an <obi> is -: standard output carries the document\nhint: ob fmt --help shows the syntax\n",
    );
}

/// e2e4-newcomer F8: the help said `ob fmt *.json` "never rewrites other
/// JSON files", which read as safe for a CI gate, while such a file makes
/// the run exit 3. The page says what the run does, and the run does it.
#[test]
fn fmt_help_says_a_glob_holding_other_json_exits_3() {
    let d = Dir::new();
    let package = "{\"name\":\"x\"}";
    d.put("package.json", package);
    let r = d.run(&["fmt", "--check", "package.json", "tasks.obi.json"], "");
    r.code(3);
    assert_eq!(r.out(), "");
    assert_eq!(d.get("package.json"), package);
    let help = d.run(&["fmt", "--help"], "");
    help.code(0);
    let page = help.out().split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(!page.contains("never rewrites other JSON files"), "{page}");
    assert!(
        page.contains(
            "A glob that also matches such a file, as *.json may, therefore makes the run exit 3"
        ),
        "{page}"
    );
}

/// e2e4-ci F11, C8: a directory read `it is a directory` in validate but
/// `expected a regular file` in fmt and edits. Every command that reads a
/// document gives STYLE S4's other-read-failure sentence, and a cause the
/// system words reads in plain words, without its "(os error N)".
#[cfg(unix)]
#[test]
fn every_document_read_failure_reads_one_way() {
    let d = Dir::new();
    fs::create_dir(d.0.path().join("services")).unwrap();
    let directory = "error: cannot read services: it is a directory\n";
    for args in [
        &["validate", "services"][..],
        &["fmt", "services"],
        &["fmt", "--check", "services"],
        &["fmt", "--dry-run", "services"],
        &["show", "services"],
        &["operation", "add", "services", "ping"],
        &["patch", "services", "[]"],
    ] {
        let r = d.run(args, "");
        r.code(2);
        assert_eq!(r.err().lines().next(), directory.lines().next(), "{args:?}");
    }
    std::os::unix::fs::symlink("loop.obi.json", d.0.path().join("loop.obi.json")).unwrap();
    for args in [
        &["validate", "loop.obi.json"][..],
        &["fmt", "loop.obi.json"],
    ] {
        let r = d.run(args, "");
        r.code(2);
        assert_eq!(
            r.err().lines().next(),
            Some("error: cannot read loop.obi.json: too many levels of symbolic links"),
            "{args:?}"
        );
    }
}

/// e2e3-provider C5: over several files every summary names its document
/// last, as an edit's summary names its part: formatted <document>, no
/// change to <document>.
#[test]
fn fmt_summaries_over_several_documents_share_one_form() {
    let d = Dir::new();
    d.put("packed.obi.json", PACKED);
    d.run(&["fmt", "packed.obi.json", "tasks.obi.json"], "")
        .expect(
            0,
            "",
            "formatted packed.obi.json\nno change to tasks.obi.json\n",
        );
    d.run(
        &["fmt", "--dry-run", "packed.obi.json", "tasks.obi.json"],
        "",
    )
    .expect(
        0,
        "",
        "no change to packed.obi.json\nno change to tasks.obi.json\n",
    );
    d.run(&["fmt", "tasks.obi.json"], "")
        .expect(0, "", "no change\n");
}

#[test]
fn jcs_sorts_utf16_recursively_preserves_arrays_and_emits_utf8_without_lf() {
    let d = Dir::new();
    // U+1F600 sorts before U+E000 in UTF-16, unlike scalar/UTF-8 ordering.
    // Backspace and form feed have short escapes; DEL and U+2028 stay literal.
    let input = r#"{"x-z":{"\ue000":1,"😀":2,"A":3},"operations":{},"x-a":["\u0061","\/","\b\f\n\r\t\u000f\u007f\u2028","e\u0301","é"],"openbindings":"0.2.0"}"#;
    let expected = "{\"openbindings\":\"0.2.0\",\"operations\":{},\"x-a\":[\"a\",\"/\",\"\\b\\f\\n\\r\\t\\u000f\u{7f}\u{2028}\",\"e\u{301}\",\"é\"],\"x-z\":{\"A\":3,\"😀\":2,\"\u{e000}\":1}}";
    d.run(&["fmt", "--canonical", "-"], input)
        .expect(0, expected, "");
}

#[test]
fn jcs_renders_ecmascript_numbers_and_requires_exact_decimal_equality() {
    let d = Dir::new();
    // Includes RFC 8785 Appendix B's min/max finite values, the exponent
    // thresholds, signed zero, wide integers and the ties-to-even example.
    let input = "[-0.0,1.00,1e3,1e-6,1e-7,1e20,1e21,-1.2e21,5e-324,-5e-324,1.7976931348623157e308,9007199254740992,1000000000000000100,333333333.3333333,1424953923781206.2,0.10000]";
    let expected = "[0,1,1000,0.000001,1e-7,100000000000000000000,1e+21,-1.2e+21,5e-324,-5e-324,1.7976931348623157e+308,9007199254740992,1000000000000000100,333333333.3333333,1424953923781206.2,0.1]";
    let doc =
        |numbers: &str| format!(r#"{{"openbindings":"0.2.0","operations":{{}},"x-n":{numbers}}}"#);
    d.run(&["fmt", "--canonical", "-"], doc(input))
        .expect(0, &doc(expected), "");
    for bad in [
        "1000000000000000128",
        "9007199254740993",
        "333333333.33333329",
        "1e400",
        "1e-400",
        "-1e-400",
        r#""\ufdd0""#,
        r#"{"\udbff\udfff":0}"#,
        r#""\udc00""#,
        r#"{"a":1,"\u0061":2}"#,
    ] {
        let r = d.run(&["fmt", "--canonical", "-"], doc(bad));
        r.code(3);
        assert!(r.stdout.is_empty());
        assert!(r.err().contains("RFC 8785"));
    }
}

/// In a large document the author must be able to find the value RFC 8785
/// cannot carry (rv-docs m4).
#[test]
fn canonical_refusal_locates_the_value_and_hints_for_a_number() {
    let d = Dir::new();
    d.put(
        "cn.json",
        "{\"openbindings\":\"0.2.0\",\"operations\":{},\n  \"x-n\": [1, 1000000000000000128]}",
    );
    d.run(&["fmt", "--canonical", "cn.json"], "").expect(
        3,
        "",
        "error: RFC 8785 cannot carry this document exactly: binary64 rendering would change a number's exact decimal value\n  cn.json:2:14 (at /x-n/1)\nhint: write a number that must keep every digit as a string\n",
    );
    d.run(
        &["fmt", "--canonical", "-"],
        r#"{"openbindings":"0.2.0","operations":{},"x-s":{"k":"\ufdd0"}}"#,
    )
    .expect(
        3,
        "",
        "error: RFC 8785 cannot carry this document exactly: a string contains a Unicode noncharacter\n  <stdin>:1:52 (at /x-s/k)\n",
    );
}

#[test]
fn layout_orders_only_spec_fields_and_preserves_authored_tokens_and_extra_members() {
    let d = Dir::new();
    let input = r#"{"x-z":1e3,"schemas":{"Z":{"y":1,"a":2},"A":false},"operations":{"z":{"examples":{"e":{"output":false,"input":null,"description":"e"}},"output":true,"tags":[],"deprecated":false,"description":"d"},"a":{}},"\u006eame":"\u00e9","x-a":-0.00,"sources":{"q":{"description":"d","data":{"y":1.0,"a":1E+4},"kind":"k"}},"bindings":{"b":{"deprecated":false,"preference":1,"source":"q","operation":"z"}},"dependencies":{"dep":{"description":"d","kinds":["k"],"operation":"z"}},"openbindings":"0.2.0"}"#;
    let r = d.run(&["fmt", "-"], input);
    r.code(0);
    let pretty = r.out();
    for (before, after) in [
        ("\"openbindings\"", "\"\\u006eame\""),
        ("\"\\u006eame\"", "\"operations\""),
        ("\"operations\"", "\"sources\""),
        ("\"sources\"", "\"bindings\""),
        ("\"bindings\"", "\"dependencies\""),
        ("\"dependencies\"", "\"schemas\""),
        ("\"schemas\"", "\"x-z\""),
        ("\"x-z\"", "\"x-a\""),
        ("\"description\": \"d\"", "\"deprecated\""),
        ("\"tags\"", "\"output\": true"),
        ("\"output\": true", "\"examples\""),
        ("\"Z\"", "\"A\""),
    ] {
        assert!(
            pretty.find(before).unwrap() < pretty.find(after).unwrap(),
            "{pretty}"
        );
    }
    for token in [
        r#""\u006eame": "\u00e9""#,
        r#"{ "y": 1.0, "a": 1E+4 }"#,
        r#""x-a": -0.00"#,
        r#""x-z": 1e3"#,
        r#"{ "description": "e", "input": null, "output": false }"#,
        "\"operation\": \"z\",\n      \"source\": \"q\",\n      \"preference\": 1,\n      \"deprecated\": false",
        r#"{ "operation": "z", "kinds": ["k"], "description": "d" }"#,
    ] {
        assert!(pretty.contains(token), "{token:?}\n{pretty}");
    }
    assert!(pretty.ends_with("}\n"));
    // A filter says what it did, as every edit does with - (STYLE S7).
    assert_eq!(r.err(), "formatted <stdin>\n");
    d.run(&["fmt", "-"], pretty)
        .expect(0, pretty, "no change\n");
}

#[test]
fn layout_uses_actual_line_width_including_the_member_and_trailing_comma() {
    let d = Dir::new();
    for (n, inline) in [(68, true), (69, false)] {
        let s = "é".repeat(n);
        let input = format!(r#"{{"openbindings":"0.2.0","operations":{{}},"x":["{s}"],"x-z":0}}"#);
        let r = d.run(&["fmt", "-"], input);
        r.code(0);
        assert_eq!(
            r.out().contains(&format!("\"x\": [\"{s}\"]")),
            inline,
            "{}",
            r.out()
        );
    }
}

#[test]
fn formatting_processes_readable_documents_after_a_refusal_and_after_io_errors() {
    let d = Dir::new();
    d.put("foreign", r#"{"openbindings":"0.4.0","operations":{}}"#);
    d.put("packed", MIN);
    let r = d.run(&["fmt", "missing", "foreign", "packed"], "");
    r.code(2);
    assert!(r.err().contains("ERR_UNSUPPORTED_VERSION"));
    assert!(r.err().contains("formatted packed"));
    d.run(&["fmt", "--check", "packed"], "").expect(0, "", "");
    d.put("packed", MIN);
    let r = d.run(&["fmt", "foreign", "packed", "--check"], "");
    r.code(3);
    assert_eq!(r.out(), "packed\n");
    assert_eq!(d.get("packed"), MIN);
    let r = d.run(&["fmt", "--dry-run", "packed"], "");
    r.code(0);
    assert!(r.out().starts_with("--- packed\n+++ packed\n"));
    assert_eq!(d.get("packed"), MIN);
}

#[test]
fn rfc6902_sequences_all_six_operations_with_escaped_pointers_and_shifted_indexes() {
    let d = Dir::new();
    let input = r#"  { "openbindings" : "0.2.0", "operations":{}, "x-a": ["a","c"], "x-o": {"a/b": {"~key":1.00}, "":null}, "x-keep" : [1e300, "\u0061"] }  "#;
    let patch = r#"[{"op":"add","path":"/x-a/1","value":"b"},{"op":"add","path":"/x-a/3","value":"d"},{"op":"add","path":"/x-a/-","value":"e"},{"op":"move","from":"/x-a/0","path":"/x-a/2"},{"op":"copy","from":"/x-o/a~1b","path":"/x-o/~01"},{"op":"test","path":"/x-o/~01/~0key","value":1e0},{"op":"replace","path":"/x-o/","value":false,"ignored":true},{"op":"remove","path":"/x-a/1"},{"op":"add","path":"/x-a/-","value":null}]"#;
    d.put("p", patch);
    let r = d.run(&["patch", "-", "p"], input);
    r.code(0);
    let json: Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!(json["x-a"], json!(["b", "a", "d", "e", null]));
    assert_eq!(json["x-o"]["~1"]["~key"], json!(1.0));
    assert_eq!(json["x-o"][""], false);
    assert!(r.out().starts_with("  {"));
    assert!(r.out().ends_with("}  "));
    assert!(r.out().contains(r#""x-keep" : [1e300, "\u0061"]"#));
    assert!(r.out().contains("1.00"));
}

#[test]
fn object_and_array_replacement_and_copy_use_exact_values_and_whole_patch_rollback() {
    let d = Dir::new();
    let input = r#"{"openbindings":"0.2.0","operations":{},"x-o":{"a":null,"b":1e400},"x-a":[0],"x-secret":"keep-private"}"#;
    for (op, code) in [
        (r#"{"op":"test","path":"/x-o/b","value":11e399}"#, 1),
        (
            r#"{"op":"test","path":"/x-secret","value":"other-private"}"#,
            1,
        ),
        (r#"{"op":"test","path":"/missing","value":null}"#, 1),
        (r#"{"op":"remove","path":"/missing"}"#, 2),
        (r#"{"op":"replace","path":"/missing","value":null}"#, 2),
        (r#"{"op":"add","path":"/x-a/01","value":0}"#, 2),
        (r#"{"op":"add","path":"/x-a/+1","value":0}"#, 2),
        (r#"{"op":"add","path":"/x-a/2","value":0}"#, 2),
        (
            r#"{"op":"add","path":"/x-a/99999999999999999999999","value":0}"#,
            2,
        ),
        (r#"{"op":"move","from":"/x-o","path":"/x-o/a"}"#, 2),
        (r#"{"op":"copy","from":"/missing","path":"/x-a"}"#, 2),
        (r#"{"op":"add","path":"/parent/field","value":0}"#, 2),
        (r#"{"op":"add","path":"/x-secret/0","value":0}"#, 2),
        (r#"{"op":"add","path":"/x-o/~2","value":0}"#, 2),
        (r#"{"op":"add","path":"/x-o/a"}"#, 2),
        (r#"{"op":"move","path":"/x-o/a"}"#, 2),
        (r#"{"op":"other","path":""}"#, 2),
    ] {
        d.put("doc", input);
        let p = format!(r#"[{{"op":"add","path":"/x-added","value":true}},{op}]"#);
        let r = d.run(&["patch", "doc", "-"], p);
        r.code(code);
        assert!(r.stdout.is_empty());
        // Only a failed test repeats values: both of them (rv-docs m2).
        assert_eq!(
            r.err().contains("keep-private"),
            op.contains("other-private")
        );
        assert_eq!(d.get("doc"), input);
    }
    let p = r#"[{"op":"test","path":"/x-o","value":{"b":10e399,"a":null}},{"op":"add","path":"/x-o","value":null}]"#;
    d.put("p", p);
    let r = d.run(&["patch", "-", "p"], input);
    r.code(0);
    assert!(r.out().contains(r#""x-o":null"#));
}

/// A failed test shows what the document has and what the patch expects, at
/// every path, each spelled as written, on one line, escaped and shortened
/// (rv-docs m2; J14 shows the form at /version).
#[test]
fn a_failed_test_shows_both_values_escaped_and_shortened() {
    let d = Dir::new();
    let long = "x".repeat(100);
    let input = format!(
        "{{\"openbindings\":\"0.2.0\",\"operations\":{{}},\"x-o\":{{\n  \"a\": [1, 2]\n}},\"x-s\":\"a\u{202e}b\",\"x-l\":\"{long}\",\"x-m\":\"{long}y\",\"x-b\":{{\"d\":\"{long}\",\"n\":[1,{{\"k\":true}}]}}}}"
    );
    let cut = format!("\"{}…", "x".repeat(38));
    for (path, value, detail) in [
        (
            "/x-o",
            r#"{"a":[1]}"#,
            r#"the document has {"a":[1,2]}, the patch expects {"a":[1]}"#.to_owned(),
        ),
        (
            "/x-s",
            r#""ab""#,
            "the document has \"a\\u202eb\", the patch expects \"ab\"".to_owned(),
        ),
        (
            "/x-l",
            "1.50",
            format!("the document has {cut}, the patch expects 1.50"),
        ),
        (
            "/x-m",
            &format!("\"{long}z\""),
            "the values differ after their first 39 characters".to_owned(),
        ),
        // Round four (e2e3-contracts F3): in values too long to show whole,
        // the place they first differ, shown whole once both fit.
        (
            "/x-b",
            &format!(r#"{{"d":"{long}","n":[1,{{"k":false}}]}}"#),
            "the values first differ at /x-b/n, where the document has [1,{\"k\":true}] and the patch expects [1,{\"k\":false}]".to_owned(),
        ),
        (
            "/x-b",
            &format!(r#"{{"d":"{long}"}}"#),
            "the values first differ at /x-b/n, where the document has [1,{\"k\":true}] and the patch expects no value".to_owned(),
        ),
        (
            "/x-b",
            &format!(r#"{{"d":"{long}z","n":[1,{{"k":true}}]}}"#),
            "the values first differ at /x-b/d, after the first 39 characters there".to_owned(),
        ),
    ] {
        let p = format!(r#"[{{"op":"test","path":"{path}","value":{value}}}]"#);
        d.put("p", p);
        d.run(&["patch", "-", "p"], &input).expect(
            1,
            "",
            &format!("error: test failed at {path}: {detail}; nothing was written\n"),
        );
    }
}

#[test]
fn test_preconditions_and_net_no_change_keep_all_original_bytes() {
    let d = Dir::new();
    let input = r#"  { "operations":{}, "x-n":1.00, "openbindings":"0.2.0" } "#;
    for p in [
        r#"[]"#,
        r#"[{"op":"test","path":"/x-n","value":1}]"#,
        r#"[{"op":"replace","path":"/x-n","value":1e0}]"#,
        r#"[{"op":"add","path":"/x-t","value":false},{"op":"remove","path":"/x-t"}]"#,
        r#"[{"op":"move","from":"/x-n","path":"/x-n"}]"#,
    ] {
        d.put("p", p);
        d.run(&["patch", "-", "p"], input)
            .expect(0, input, "no change\n");
        d.put("doc", input);
        d.run(&["patch", "doc", "p", "--dry-run"], "")
            .expect(0, "", "no change\n");
        assert_eq!(d.get("doc"), input);
    }
}

#[test]
fn guard_is_per_rule_reports_alias_hints_and_allows_incremental_repair() {
    let d = Dir::new();
    let alias = r#"[{"op":"replace","path":"/bindings/listTasks.http/operation","value":"acme.tasks.listTasks"}]"#;
    let r = d.run(&["patch", "tasks.obi.json", "-"], alias);
    r.code(3);
    assert!(r.err().contains("OBI-06"));
    assert!(r.err().contains(
        "hint: acme.tasks.listTasks is an alias of listTasks; bindings name operations by key"
    ));
    assert_eq!(d.get("tasks.obi.json"), TASKS);
    let broken = TASKS.replacen(
        "\"operation\": \"createTask\"",
        "\"operation\": \"stale\"",
        1,
    );
    d.put("doc", &broken);
    let r = d.run(&["patch", "doc", "-"], alias);
    r.code(0);
    assert_eq!(
        r.err()
            .lines()
            .filter(|l| l.starts_with("warning:"))
            .count(),
        1
    );
    assert!(
        r.err()
            .contains("hint: acme.tasks.listTasks is an alias of listTasks")
    );
    let r=d.run(&["patch","doc","-"],r#"[{"op":"replace","path":"/bindings/listTasks.http/operation","value":"listTasks"},{"op":"replace","path":"/bindings/createTask.http/operation","value":"createTask"}]"#);
    r.code(0);
    assert!(!r.err().contains("warning:"));
    d.run(&["validate", "doc", "-q"], "").code(0);
    d.run(
        &["patch", "doc", "-"],
        r#"[{"op":"remove","path":"/operations/createTask"}]"#,
    )
    .code(3);
    d.run(
        &["patch", "doc", "-"],
        r#"[{"op":"replace","path":"/openbindings","value":"0.3.0"}]"#,
    )
    .code(3);
}

/// R3, as ruled: "an edit may not break a rule the document met". A draft that
/// repeats a member name violates OBI-01, so OBI-02 to OBI-14 are not
/// applicable (§10). Repairing the repetition surfaces findings the draft
/// already had; it breaks no rule the document met (rv-docs m1).
#[test]
fn repairing_obi01_is_written_with_warnings_for_rules_it_unmasks() {
    let d = Dir::new();
    let original = r#"{"openbindings":"0.2.0","x":{"a":1,"a":2},"summary":"s","operations":{}}"#;
    d.put("draft.json", original);
    let r = d.run(
        &["patch", "draft.json", "-"],
        r#"[{"op":"replace","path":"/x","value":{}}]"#,
    );
    r.code(0);
    let warnings: Vec<_> = r
        .err()
        .lines()
        .filter(|l| l.starts_with("warning: draft.json:1:"))
        .collect();
    assert_eq!(warnings.len(), 2, "{}", r.err());
    assert!(warnings.iter().all(|l| l.contains(": OBI-02: ")));
    assert!(
        r.err()
            .starts_with("applied 1 change: 1 replace\nwarning: ")
    );
    assert_ne!(d.get("draft.json"), original);
}

/// An edit's finding warnings name the document as validate's findings do,
/// a backslash doubled (STYLE S3), so one name reads the same in both.
#[test]
fn an_edits_finding_warnings_name_the_document_as_validate_does() {
    let d = Dir::new();
    let name = r"dr\aft.json";
    d.put(
        name,
        r#"{"openbindings":"0.2.0","x":{"a":1,"a":2},"summary":"s","operations":{}}"#,
    );
    let r = d.run(
        &["patch", name, "-"],
        r#"[{"op":"replace","path":"/x","value":{}}]"#,
    );
    r.code(0);
    let warned: Vec<_> = r
        .err()
        .lines()
        .filter(|l| l.starts_with("warning: "))
        .map(|l| l.trim_start_matches("warning: ").to_owned())
        .collect();
    assert_eq!(warned.len(), 2, "{}", r.err());
    assert!(
        warned.iter().all(|l| l.starts_with(r"dr\\aft.json:1:")),
        "{}",
        r.err()
    );
    let v = d.run(&["validate", name], "");
    let found: Vec<_> = v
        .out()
        .lines()
        .filter(|l| l.contains(": OBI-02: "))
        .map(str::to_owned)
        .collect();
    assert_eq!(warned, found, "{}", v.out());
}

#[test]
fn guard_checks_examples_against_an_edited_referenced_schema() {
    let d = Dir::new();
    let r = d.run(
        &["patch", "tasks.obi.json", "-"],
        r#"[{"op":"add","path":"/schemas/Task/required/-","value":"newField"}]"#,
    );
    r.code(0);
    assert!(r.err().contains(
        "warning: example basic of createTask: the patch changed the schema for its output value"
    ));
    assert!(
        r.err()
            .contains("anyOf: the value satisfies none of the alternatives")
    );
}

#[test]
fn json_reports_retain_submitted_tests_exact_numbers_and_the_applied_flag() {
    let d = Dir::new();
    d.put("doc", MIN);
    let patch = r#"[{"op":"test","path":"/operations","value":{}},{"op":"add","path":"/x-v","value":1.2300e+40}]"#;
    d.put("p", patch);
    let schema = include_str!("../docs/reports/v1/patch.schema.json");
    // Give the standalone schema its own resource URI inside the validation OBI.
    let mut schema: Value = serde_json::from_str(schema).unwrap();
    schema["$id"] = json!("https://test.example/report");
    d.put(
        "report-contract",
        json!({"openbindings":"0.2.0","operations":{"report":{"input":schema}}}).to_string(),
    );
    for dry in [true, false] {
        let mut args = vec!["patch", "doc", "p", "-F", "json"];
        if dry {
            args.push("--dry-run");
        }
        let r = d.run(&args, "");
        r.code(0);
        assert!(r.out().starts_with("{\n  \"formatVersion\": 1,"));
        assert!(r.out().contains("1.2300e+40"));
        let report: Value = serde_json::from_slice(&r.stdout).unwrap();
        assert_eq!(
            report,
            json!({"formatVersion":1,"document":"doc","change":"changed","applied":!dry,"patch":serde_json::from_str::<Value>(patch).unwrap()})
        );
        d.put("report", &r.stdout);
        d.run(
            &[
                "validate",
                "report-contract",
                "--operation",
                "report",
                "--input",
                "@report",
                "-q",
            ],
            "",
        )
        .code(0);
        assert_eq!(d.get("doc").contains("1.2300e+40"), !dry);
    }
    let r = d.run(&["patch", "-", "p", "-F", "json", "--dry-run"], MIN);
    r.code(0);
    assert_eq!(
        serde_json::from_slice::<Value>(&r.stdout).unwrap()["document"],
        "<stdin>"
    );
}

/// R7: messages say what went wrong in words, not the SDK's codes (rv-docs m6).
#[test]
fn patch_failures_name_the_problem_in_plain_words() {
    let d = Dir::new();
    let doc = r#"{"openbindings":"0.2.0","operations":{},"x-a":{"b":{}}}"#;
    // Admissible as a patch, two levels too deep inside the document.
    let deep = "[".repeat(9998) + "0" + &"]".repeat(9998);
    d.put(
        "p",
        format!(r#"[{{"op":"add","path":"/x-a/b/c","value":{deep}}}]"#),
    );
    d.run(&["patch", "-", "p"], doc).expect(
        2,
        "",
        "error: the patched document nests deeper than the 10000 levels the SDK admits; nothing was written\n",
    );
    d.put("p", r#"[{"op":"remove","path":"/x-a/b/01"}]"#);
    d.run(&["patch", "-", "p"], doc).expect(
        2,
        "",
        "error: patch operation 1: /x-a/b/01 does not exist; nothing was written\n",
    );
}

/// One form for a missing file, J19's, in every document command; a missing
/// directory is named as the directory; argument errors use R7's error: and
/// hint: lines (rv-docs m6).
#[test]
fn missing_files_and_directories_are_named_alike() {
    let d = Dir::new();
    d.put("p", "[]");
    for args in [
        &["fmt", "nope.json"][..],
        &["fmt", "--check", "nope.json"],
        &["show", "nope.json"],
        &["patch", "nope.json", "p"],
        &["patch", "nope.json", "p", "--dry-run"],
        &["patch", "tasks.obi.json", "nope.json"],
    ] {
        d.run(args, "")
            .expect(2, "", "error: nope.json does not exist\n");
    }
    d.run(&["init", "nodir/a.json"], "").expect(
        2,
        "",
        "error: cannot write nodir/a.json: the directory nodir does not exist\n",
    );
    d.run(&["init", "tasks.obi.json/a.json"], "").expect(
        2,
        "",
        "error: cannot write tasks.obi.json/a.json: tasks.obi.json is not a directory\n",
    );
    d.run(&["patch", "-", "p", "-F", "json"], MIN).expect(
        2,
        "",
        "error: -F json needs --dry-run when <obi> is -: standard output carries the document\nhint: ob patch --help shows the syntax\n",
    );
}

#[test]
fn root_edits_are_sequential_and_only_the_final_state_is_judged() {
    let d = Dir::new();
    let p = r#"[{"op":"remove","path":""},{"op":"add","path":"","value":{"x-tmp":{}}},{"op":"add","path":"/x-tmp/v","value":{"openbindings":"0.2.0","operations":{}}},{"op":"move","from":"/x-tmp/v","path":""},{"op":"add","path":"/x-n","value":0}]"#;
    d.put("p", p);
    let r = d.run(&["patch", "-", "p"], MIN);
    r.code(0);
    assert_eq!(
        serde_json::from_slice::<Value>(&r.stdout).unwrap(),
        json!({"openbindings":"0.2.0","operations":{},"x-n":0})
    );
}

#[test]
fn invalid_options_and_unreadable_inputs_write_nothing() {
    let d = Dir::new();
    for args in [
        vec!["fmt", "--canonical", "tasks.obi.json", "missing"],
        vec!["fmt", "--canonical", "--dry-run", "tasks.obi.json"],
        vec!["fmt", "-", "-"],
        vec!["fmt", "-F", "yaml", "tasks.obi.json"],
        vec!["patch", "-", "-"],
        vec!["patch", "-", "p", "-F", "json"],
        vec!["patch", "tasks.obi.json", "missing"],
        vec!["init", "https://example.test/path"],
        vec!["fmt", "http://example.test"],
        vec!["patch", "https://example.test", "-"],
        vec!["show", "missing"],
        vec!["init", "."],
        vec!["show", "https://private:credential@example.test/x"],
    ] {
        let r = d.run(&args, "");
        if args == ["init", "."] {
            r.code(3);
        } else {
            r.code(2);
        }
        assert!(r.stdout.is_empty());
        assert!(!r.err().contains("credential@example"));
    }
    for p in [
        "",
        "{",
        "42",
        "{}",
        r#"["invalid"]"#,
        r#"[{"op":"add","op":"remove","path":"/x"}]"#,
    ] {
        d.run(&["patch", "tasks.obi.json", "-"], p).code(2);
    }
    assert_eq!(d.get("tasks.obi.json"), TASKS);
}

#[test]
fn concurrent_creators_and_patch_preconditions_publish_once() {
    let d = Dir::new();
    fn race(d: &Dir, args: &[&str]) -> Vec<i32> {
        let children: Vec<_> = (0..6)
            .map(|_| {
                Command::new(env!("CARGO_BIN_EXE_ob"))
                    .args(args)
                    .current_dir(d.0.path())
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        let mut codes: Vec<_> = children
            .into_iter()
            .map(|mut c| c.wait().unwrap().code().unwrap())
            .collect();
        codes.sort();
        codes
    }
    assert_eq!(race(&d, &["init", "created"]), [0, 3, 3, 3, 3, 3]);
    d.put("bump", BUMP);
    assert_eq!(
        race(&d, &["patch", "tasks.obi.json", "bump"]),
        [0, 1, 1, 1, 1, 1]
    );
    assert_eq!(d.get("tasks.obi.json"), TASKS.replacen("1.4.0", "1.5.0", 1));
    assert_eq!(fs::read_dir(d.0.path()).unwrap().count(), 3);
}

#[cfg(unix)]
#[test]
fn file_replacement_is_atomic_preserves_mode_and_skips_noop_rewrites() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let d = Dir::new();
    let path = d.0.path().join("tasks.obi.json");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    fs::hard_link(&path, d.0.path().join("old-inode")).unwrap();
    let inode = || fs::metadata(&path).unwrap().ino();
    let old = inode();
    d.run(&["fmt", "tasks.obi.json"], "").code(0);
    d.run(&["patch", "tasks.obi.json", "-"], "[]").code(0);
    assert_eq!(inode(), old);
    d.run(&["patch", "tasks.obi.json", "-"], BUMP).code(0);
    assert_ne!(inode(), old);
    assert_eq!(d.get("old-inode"), TASKS);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
}

#[test]
fn commands_explain_their_actual_behavior_in_help() {
    let d = Dir::new();
    for command in ["init", "show", "fmt", "patch"] {
        let long = d.run(&[command, "--help"], "");
        long.code(0);
        let short = d.run(&[command, "-h"], "");
        assert!(!long.out().contains("COMMAND SURFACE ONLY"));
        assert!(short.out().len() < long.out().len());
        assert!(short.out().contains("Exit status:"));
        assert!(long.out().contains(&format!("Usage: ob {command} ")));
        assert_eq!(long.stdout, d.run(&["help", command], "").stdout);
        assert!(!long.out().contains("PREVIEW"));
        // The drafted text (rv-docs m5): show's statuses distinguish an
        // origin that publishes nothing from a URL that does not exist.
        for page in [long.out(), short.out()] {
            match command {
                "show" => assert!(
                    page.contains("no OBI is published at the origin given\n")
                        && page.contains("a file or URL that does not exist")
                ),
                "fmt" | "patch" => {
                    assert!(page.contains("--dry-run            Write nothing; print the change"))
                }
                _ => {}
            }
        }
    }
}

#[test]
fn safe_deep_formatting_preserves_values_or_explains_expansion_beyond_admission() {
    let d = Dir::new();
    let deep = format!(
        r#"{{"openbindings":"0.2.0","operations":{{}},"x-deep":{}0{}}}"#,
        "[".repeat(8000),
        "]".repeat(8000)
    );
    let r = d.run(&["fmt", "--canonical", "-"], &deep);
    r.expect(0, &deep, "");
    let r = d.run(&["fmt", "-"], deep);
    r.code(2);
    assert!(r.stdout.is_empty());
    assert!(r.err().contains("byte limit"));
}

#[cfg(unix)]
#[test]
fn non_utf8_document_argument_is_a_usage_error() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let output = Command::new(env!("CARGO_BIN_EXE_ob"))
        .arg("show")
        .arg(OsString::from_vec(vec![0xff]))
        .output()
        .unwrap();
    output.code(2);
    assert!(!output.err().contains("panicked"));
}

#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn show_reads_discovery_and_direct_urls_distinguishes_404_and_follows_redirects() {
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        thread,
    };
    let d = Dir::new();
    fn server(status: u16, body: &str, extra: &str) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let response = format!(
            "HTTP/1.1 {status} Response\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{body}",
            body.len()
        );
        let join = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&stream);
            let mut request = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                request.push_str(&line);
            }
            stream.write_all(response.as_bytes()).unwrap();
            request
        });
        (url, join)
    }
    for (suffix, path, status, code) in [
        ("", "/.well-known/openbindings", 200, 0),
        ("/", "/.well-known/openbindings", 404, 1),
        ("/file?version=2", "/file?version=2", 200, 0),
        ("/file", "/file", 404, 2),
        ("/file", "/file", 403, 2),
    ] {
        let (origin, request) = server(status, MIN, "");
        let url = format!("{origin}{suffix}");
        let r = d.run(&["show", &url, "-F", "json"], "");
        r.code(code);
        if code == 0 {
            assert_eq!(r.out(), MIN);
        }
        if status == 403 {
            assert!(
                r.err()
                    .contains("hint: fetch it with a tool that holds the credential")
            );
        }
        let req = request.join().unwrap().to_lowercase();
        assert!(req.starts_with(&format!("get {path} http")));
        assert!(!req.contains("authorization:"));
        // One network policy: every read says who it is and what it takes.
        let agent = format!("user-agent: ob/{}\r\n", env!("CARGO_PKG_VERSION"));
        assert!(req.contains(&agent), "{req}");
        assert!(req.contains("accept: application/vnd.openbindings+json, application/json\r\n"));
        assert!(req.contains("accept-encoding: identity\r\n"));
    }
    // ob asks for identity encoding and refuses a body coded anyway.
    let (origin, request) = server(200, MIN, "Content-Encoding: gzip\r\n");
    d.run(&["show", &format!("{origin}/file"), "-F", "json"], "").expect(
        2,
        "",
        &format!(
            "error: cannot read {origin}/file: the response has a content encoding ob does not decode\n"
        ),
    );
    request.join().unwrap();
    let foreign = r#" {"openbindings":"0.3.0","a":0,"a":1} "#;
    let (target, t) = server(200, foreign, "");
    let (start, s) = server(302, "", &format!("Location: {target}/next\r\n"));
    d.run(&["show", &format!("{start}/file"), "-F", "json"], "")
        .expect(0, foreign, "");
    s.join().unwrap();
    assert!(t.join().unwrap().starts_with("GET /next HTTP"));
}

#[test]
fn patch_repairs_duplicate_member_drafts_and_rejects_ambiguous_pointers() {
    let d = Dir::new();
    let dup = r#"{"openbindings":"0.2.0","operations":{},"x-bad":{"n":1,"n":2},"x-a":0}"#;
    d.put("doc", dup);
    for p in [
        r#"[{"op":"test","path":"/x-bad/n","value":1}]"#,
        r#"[{"op":"replace","path":"/x-bad/n","value":0}]"#,
        r#"[{"op":"add","path":"/x-bad/n","value":0}]"#,
        r#"[{"op":"remove","path":"/x-bad/n"}]"#,
    ] {
        d.run(&["patch", "doc", "-"], p).code(2);
        assert_eq!(d.get("doc"), dup);
    }
    d.run(
        &["patch", "doc", "-"],
        r#"[{"op":"remove","path":"/x-a"},{"op":"replace","path":"/x-bad","value":{}}]"#,
    )
    .code(0);
    d.run(&["validate", "doc", "-q"], "").code(0);
    d.run(
        &["patch", "doc", "-"],
        r#"[{"op":"add","path":"/x-bad","value":{"n":1,"n":2}}]"#,
    )
    .code(3);
    d.run(
        &["patch", "doc", "-"],
        r#"[{"op":"add","path":"/x-bad","value":null,"ignored":1,"ignored":2}]"#,
    )
    .code(0);
}

#[test]
fn malformed_fields_outside_the_overview_are_located_on_the_entry() {
    let d = Dir::new();
    let doc = r#"{"openbindings":"0.2.0","operations":{"bad":{"tags":false},"good":{}}}"#;
    let r = d.run(&["show", "-"], doc);
    r.code(0);
    assert!(r.out().contains("(at /operations/bad/tags)"));
    assert!(r.out().contains("neither realized nor consumed"));
}

#[test]
fn dry_run_of_many_blank_lines_is_a_valid_bounded_memory_unified_diff() {
    let d = Dir::new();
    d.put("doc", format!("{}{MIN}", "\n".repeat(250_000)));
    let r = d.run(&["fmt", "doc", "--check", "--dry-run"], "");
    r.code(1);
    assert!(
        r.out()
            .starts_with("--- doc\n+++ doc\n@@ -1,250001 +1,4 @@\n-\n")
    );
    assert!(r.out().contains("\n\\ No newline at end of file\n+{\n"));
}

/// R5: "Edits change <obi> in place." A document reached through a symbolic
/// link is changed where it lives, and the link stays a link (rv-docs M1).
#[cfg(unix)]
#[test]
fn patch_writes_through_a_symlinked_document() {
    let d = Dir::new();
    fs::create_dir(d.0.path().join("real")).unwrap();
    d.put("real/doc.json", MIN);
    std::os::unix::fs::symlink("real/doc.json", d.0.path().join("link.json")).unwrap();
    d.run(
        &["patch", "link.json", "-"],
        r#"[{"op":"add","path":"/name","value":"N"}]"#,
    )
    .expect(0, "", "applied 1 change: 1 add\n");
    let link = fs::symlink_metadata(d.0.path().join("link.json")).unwrap();
    assert!(link.file_type().is_symlink(), "the link was replaced");
    assert!(d.get("real/doc.json").contains(r#""name""#));
}

#[cfg(unix)]
#[test]
fn fmt_and_init_force_write_through_a_symlinked_document() {
    let d = Dir::new();
    d.put("doc.json", MIN);
    std::os::unix::fs::symlink("doc.json", d.0.path().join("link.json")).unwrap();
    let linked = || {
        fs::symlink_metadata(d.0.path().join("link.json"))
            .unwrap()
            .file_type()
            .is_symlink()
    };
    d.run(&["fmt", "link.json"], "")
        .expect(0, "", "formatted link.json\n");
    assert!(linked());
    assert_eq!(
        d.get("doc.json"),
        "{\n  \"openbindings\": \"0.2.0\",\n  \"operations\": {}\n}\n"
    );
    d.run(&["init", "link.json", "--force", "--name", "N"], "")
        .expect(0, "", "wrote link.json\n");
    assert!(linked());
    assert!(d.get("doc.json").contains(r#""name": "N""#));
}

#[cfg(unix)]
#[test]
fn init_creates_with_the_callers_umask() {
    use std::os::unix::fs::PermissionsExt;
    let d = Dir::new();
    let output = Command::new("sh")
        .args([
            "-c",
            r#"umask 027; exec "$1" init doc"#,
            "sh",
            env!("CARGO_BIN_EXE_ob"),
        ])
        .current_dir(d.0.path())
        .output()
        .unwrap();
    output.code(0);
    assert_eq!(
        fs::metadata(d.0.path().join("doc"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o640
    );
}

/// ob patch closes up a map or array its removals empty, as every edit
/// command's writer does (documents::write), in a document laid out other
/// than as ob fmt lays it out; every other byte stays as it was.
#[test]
fn a_patch_that_empties_a_map_or_array_closes_it_up() {
    let d = Dir::new();
    d.put(
        "doc.json",
        "{\n    \"openbindings\": \"0.2.0\",\n    \"operations\": {},\n    \"x-a\": {\n        \"k\": 1,\n        \"m\": 2\n    },\n    \"x-l\": [\n        1\n    ]\n}\n",
    );
    d.run(
        &["patch", "doc.json", "-"],
        r#"[{"op":"remove","path":"/x-a/k"},{"op":"remove","path":"/x-a/m"},{"op":"remove","path":"/x-l/0"}]"#,
    )
    .expect(0, "", "applied 3 changes: 3 remove\n");
    assert_eq!(
        d.get("doc.json"),
        "{\n    \"openbindings\": \"0.2.0\",\n    \"operations\": {},\n    \"x-a\": {},\n    \"x-l\": []\n}\n"
    );
}

// Round two (R5, STYLE S7, S10): fmt says "no change" as every other edit
// does, one per document when it was given several; a dry run that changes
// nothing says so too; --check stays a predicate.
#[test]
fn fmt_says_no_change_as_every_edit_does() {
    let d = Dir::new();
    d.put("packed.obi.json", PACKED);
    d.run(&["fmt", "tasks.obi.json"], "")
        .expect(0, "", "no change\n");
    d.run(&["fmt", "tasks.obi.json", "--dry-run"], "")
        .expect(0, "", "no change\n");
    d.run(&["fmt", "tasks.obi.json", "--check"], "")
        .expect(0, "", "");
    d.run(&["fmt", "tasks.obi.json", "packed.obi.json"], "")
        .expect(
            0,
            "",
            "no change to tasks.obi.json\nformatted packed.obi.json\n",
        );
}

// Round two: --canonical writes nothing, but a URL is still not a file; the
// hint gives the pipeline that canonicalizes the published document, never
// echoing a query that may hold a secret.
#[test]
fn fmt_canonical_given_a_url_hints_the_pipeline_that_reads_it() {
    let d = Dir::new();
    d.run(&["fmt", "--canonical", "https://api.example.com/tasks.obi.json"], "").expect(
        2,
        "",
        "error: ob fmt --canonical reads a path or -, not a URL\nhint: ob show https://api.example.com/tasks.obi.json -F json | ob fmt --canonical -\n",
    );
    let r = d.run(
        &[
            "fmt",
            "--canonical",
            "https://api.example.com/t.json?sig=abc",
        ],
        "",
    );
    r.code(2);
    assert!(
        r.err()
            .ends_with("hint: ob show <url> -F json | ob fmt --canonical -\n")
    );
    assert!(!r.err().contains("sig=abc"));
    d.run(&["init", "https://api.example.com/new.json"], "").expect(
        2,
        "",
        "error: the document to write must be a path or -\nhint: ob init --help shows the syntax\n",
    );
}

// Round two (spine R5): the patch argument takes a file, @FILE, - or the
// patch inline, as every other value argument takes JSON.
#[test]
fn the_patch_argument_takes_a_file_at_file_stdin_or_inline_json() {
    let d = Dir::new();
    d.put("bump.json", BUMP);
    for (patch, stdin) in [
        ("bump.json", ""),
        ("@bump.json", ""),
        ("-", BUMP),
        (BUMP, ""),
    ] {
        d.put("tasks.obi.json", TASKS);
        d.run(&["patch", "tasks.obi.json", patch], stdin).expect(
            0,
            "",
            "applied 1 change: 1 replace (1 test held)\n",
        );
        assert!(d.get("tasks.obi.json").contains("\"version\": \"1.5.0\""));
    }
    d.run(&["patch", "tasks.obi.json", "@nope.json"], "")
        .expect(2, "", "error: nope.json does not exist\n");
    d.run(&["patch", "tasks.obi.json", "[{\"op\":"], "").expect(
        2,
        "",
        "error: <patch> is not JSON: expected a JSON value at byte 7\n",
    );
}

// Round two (inventory S12-3, recommendation adopted): the report lays the
// patch out as every edit report does, each operation a member to a line,
// its value as ob fmt lays a value out; every token stays as spelled.
#[test]
fn patch_reports_lay_the_patch_out_as_other_edit_reports_do() {
    let d = Dir::new();
    let r = d.run(
        &["patch", "tasks.obi.json", BUMP, "-F", "json", "--dry-run"],
        "",
    );
    r.code(0);
    assert!(r.out().contains(
        "  \"patch\": [\n    {\n      \"op\": \"test\",\n      \"path\": \"/version\",\n      \"value\": \"1.4.0\"\n    },\n    {\n      \"op\": \"replace\","
    ), "{}", r.out());
    let exact = r#"[{"op":"add","path":"/x-n","value":{"a":1.0E+2,"b":[1,2]}}]"#;
    let r = d.run(
        &["patch", "tasks.obi.json", exact, "-F", "json", "--dry-run"],
        "",
    );
    assert!(
        r.out()
            .contains("\"value\": { \"a\": 1.0E+2, \"b\": [1, 2] }"),
        "{}",
        r.out()
    );
}

// Round five (e2e5-newcomer F5): a source entry a patch changes the kind or
// data of, renames or removes starts with no stored context (choice 49), as
// after a source edit: the patch removes what was stored and says so in the
// source edits' words and JSON member; a dry run warns and removes nothing.
// A change that leaves the kind and data alone keeps the context.
#[test]
fn a_patch_that_changes_a_source_entry_removes_its_stored_context() {
    let d = Dir::new();
    d.put("ctx.json", r#"{"token":"test-secret"}"#);
    let store = |source: &str| {
        d.run(
            &["context", "set", "tasks.obi.json", source, "@ctx.json"],
            "",
        )
        .code(0);
    };
    let stored = || {
        let r = d.run(&["context", "list", "-F", "json"], "");
        r.code(0);
        let report: Value = serde_json::from_str(r.out()).unwrap();
        report["contexts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["source"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    store("httpApi");
    store("mcpServer");
    let describe = r#"[{"op":"replace","path":"/sources/httpApi/description","value":"Tasks"}]"#;
    d.run(&["patch", "tasks.obi.json", describe], "").expect(
        0,
        "",
        "applied 1 change: 1 replace\n",
    );
    assert_eq!(stored(), ["httpApi", "mcpServer"]);
    let origin = r#"[{"op":"replace","path":"/sources/httpApi/data/origin","value":"https://tasks.example.com/openapi.json"}]"#;
    let warning = "warning: the context stored for source httpApi would be removed; ob context list tasks.obi.json httpApi shows it\n";
    let r = d.run(&["patch", "tasks.obi.json", origin, "--dry-run"], "");
    r.code(0);
    assert_eq!(r.err(), warning);
    let r = d.run(
        &["patch", "tasks.obi.json", origin, "--dry-run", "-F", "json"],
        "",
    );
    let report: Value = serde_json::from_str(r.out()).unwrap();
    assert_eq!(
        (&report["applied"], &report["contextRemoved"]),
        (&json!(false), &json!(true))
    );
    assert_eq!(stored(), ["httpApi", "mcpServer"]);
    d.run(&["patch", "tasks.obi.json", origin], "").expect(
        0,
        "",
        "applied 1 change: 1 replace; removed stored context\n",
    );
    assert_eq!(stored(), ["mcpServer"]);
    // A source renamed or removed by a patch is no longer that entry.
    let rename = r#"[{"op":"move","from":"/sources/mcpServer","path":"/sources/mcp"},{"op":"replace","path":"/bindings/createTask.mcp/source","value":"mcp"}]"#;
    let r = d.run(&["patch", "tasks.obi.json", rename, "-F", "json"], "");
    r.code(0);
    assert_eq!(
        r.err(),
        "applied 2 changes: 1 move, 1 replace; removed stored context\n"
    );
    let report: Value = serde_json::from_str(r.out()).unwrap();
    assert_eq!(report["contextRemoved"], json!(true));
    assert!(stored().is_empty());
}

// Round two (e2e-contracts): an add over a member that holds a different
// value replaces it, as RFC 6902 says, and tests nothing; ob patch writes it
// and warns, naming the operation. An add of the value already there is quiet.
#[test]
fn an_add_that_replaces_a_different_value_warns() {
    let d = Dir::new();
    let patch = r#"[{"op":"add","path":"/version","value":"2.0.0"},{"op":"add","path":"/name","value":"Task Manager"},{"op":"add","path":"/x-new","value":1}]"#;
    d.run(&["patch", "tasks.obi.json", patch], "").expect(
        0,
        "",
        "applied 3 changes: 3 add\nwarning: the add in patch operation 1 replaced \"1.4.0\" at /version; a test operation before it would make the patch require that value\n",
    );
    assert!(d.get("tasks.obi.json").contains("\"version\": \"2.0.0\""));
    let r = d.run(
        &[
            "patch",
            "tasks.obi.json",
            r#"[{"op":"add","path":"/version","value":"2.0.0"}]"#,
        ],
        "",
    );
    r.code(0);
    assert_eq!(r.err(), "no change\n");
}

// Round five (e2e4-newcomer F6, e2e4-contracts F6): the warning says what
// the add replaced and what would have guarded it, and a value the patch
// knew is no surprise: one a test before it required, at that place or
// around it, or one an earlier operation of the patch wrote. A replace
// expects a value, so the help's release-pipeline example warns about
// nothing.
#[test]
fn an_add_over_a_value_the_patch_knew_is_quiet() {
    let d = Dir::new();
    let tested = r#"[{"op":"test","path":"/version","value":"1.4.0"},{"op":"add","path":"/version","value":"2.0.0"}]"#;
    d.run(&["patch", "tasks.obi.json", tested], "").expect(
        0,
        "",
        "applied 1 change: 1 add (1 test held)\n",
    );
    let around = r##"[{"op":"test","path":"/operations/listTasks/description","value":"List all tasks."},{"op":"test","path":"/operations/completeTask","value":{"description":"Mark a task done.","input":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]},"output":{"anyOf":[{"$ref":"#/schemas/Task"},{"$ref":"#/schemas/Problem"}]}}},{"op":"add","path":"/operations/completeTask/description","value":"Mark a task finished."}]"##;
    let r = d.run(&["patch", "tasks.obi.json", around], "");
    r.code(0);
    assert!(!r.err().contains("warning"), "{}", r.err());
    let written =
        r#"[{"op":"add","path":"/x-a","value":{"b":1}},{"op":"add","path":"/x-a/b","value":2}]"#;
    d.run(&["patch", "tasks.obi.json", written], "")
        .expect(0, "", "applied 2 changes: 2 add\n");
    let copied = r#"[{"op":"copy","from":"/operations/listTasks/description","path":"/operations/createTask/description"}]"#;
    d.run(&["patch", "tasks.obi.json", copied], "").expect(
        0,
        "",
        "applied 1 change: 1 copy\nwarning: the copy in patch operation 1 replaced \"Create a new task.\" at /operations/createTask/description; a test operation before it would make the patch require that value\n",
    );
    let pipeline = r#"[{"op":"replace","path":"/version","value":"1.5.0"}]"#;
    d.run(&["patch", "tasks.obi.json", pipeline], "").expect(
        0,
        "",
        "applied 1 change: 1 replace\n",
    );
}

// Round three (e2e2-newcomer's trust bug): a JSON file that declares no
// OpenBindings version, such as a package.json, is not an OBI. No edit
// writes into it and ob fmt does not reformat it: each refuses (exit 3) and
// leaves its bytes as they were. A draft that declares a version is still
// changed under the guard however many rules it breaks.
#[test]
fn edits_and_fmt_refuse_a_document_that_declares_no_version() {
    let d = Dir::new();
    let package = "{\n    \"name\": \"x\",\n  \"version\":\"1.0.0\"}\n";
    d.put("package.json", package);
    let hint = "hint: an OBI declares its version, such as \"openbindings\": \"0.2.0\"; ob init <file> writes a new one\n";
    let refused = format!(
        "error: package.json declares no OpenBindings version (OBI-03), so nothing was written (ERR_DOCUMENT_NON_CONFORMANT)\n{hint}"
    );
    let api = r#"{"artifact":{"openapi":"3.1.0","info":{"title":"T","version":"1"},"paths":{}}}"#;
    for args in [
        vec!["operation", "add", "package.json", "foo"],
        vec!["operation", "add", "package.json", "foo", "--dry-run"],
        vec!["operation", "add", "package.json", "foo", "-F", "json"],
        vec![
            "operation",
            "example",
            "add",
            "package.json",
            "e",
            "--operation",
            "a",
            "--input",
            "1",
        ],
        vec!["operation", "rename", "package.json", "a", "b"],
        vec!["operation", "remove", "package.json", "a"],
        vec![
            "binding",
            "add",
            "package.json",
            "b",
            "--operation",
            "a",
            "--source",
            "s",
        ],
        vec!["dependency", "add", "package.json", "d", "--operation", "a"],
        vec!["schema", "add", "package.json", "S", "{}"],
        vec!["schema", "rename", "package.json", "S", "T"],
        vec!["schema", "remove", "package.json", "S"],
        vec!["schema", "bundle", "package.json"],
        vec!["patch", "package.json", "[]"],
        vec![
            "patch",
            "package.json",
            r#"[{"op":"add","path":"/x","value":1}]"#,
        ],
        vec![
            "source",
            "add",
            "package.json",
            "s",
            "--kind",
            "example.openapi@1",
            "--data",
            api,
        ],
    ] {
        d.run(&args, "").expect(3, "", &refused);
        assert_eq!(d.get("package.json"), package, "{args:?}");
    }
    let unformatted = format!(
        "error: package.json declares no OpenBindings version (OBI-03), so ob does not format it (ERR_DOCUMENT_NON_CONFORMANT)\n{hint}"
    );
    for flag in [
        None,
        Some("--check"),
        Some("--dry-run"),
        Some("--canonical"),
    ] {
        let args: Vec<_> = ["fmt", "package.json"].into_iter().chain(flag).collect();
        d.run(&args, "").expect(3, "", &unformatted);
        assert_eq!(d.get("package.json"), package);
    }
    // Standard input is named as findings name it; a member that is there
    // but declares nothing gets the finding that says why.
    d.run(&["operation", "add", "-", "foo"], package).expect(
        3,
        "",
        &format!("error: <stdin> declares no OpenBindings version (OBI-03), so nothing was written (ERR_DOCUMENT_NON_CONFORMANT)\n{hint}"),
    );
    d.put("draft.json", r#"{"openbindings":"0.2","operations":{}}"#);
    d.run(&["operation", "add", "draft.json", "foo"], "").expect(
        3,
        "",
        &format!("error: draft.json declares no OpenBindings version (OBI-03), so nothing was written (ERR_DOCUMENT_NON_CONFORMANT)\n  draft.json:1:17: OBI-03: openbindings must be a SemVer 2.0.0 string (at /openbindings)\n{hint}"),
    );
    // JSON that is not an object is input ob cannot read, as every command
    // reads it (R3).
    d.put("array.json", "[1,2]\n");
    let r = d.run(&["fmt", "array.json"], "");
    r.code(2);
    assert!(
        r.err()
            .starts_with("error: cannot read array.json as an OpenBindings document\n")
    );
    // In a batch, fmt goes on to the next document and the refusal sets the
    // status (R8).
    d.put("ok.obi.json", MIN);
    let r = d.run(&["fmt", "package.json", "ok.obi.json"], "");
    r.code(3);
    assert_eq!(r.err(), format!("{unformatted}formatted ok.obi.json\n"));
    // A draft that declares a version but breaks OBI-02 is still changed.
    d.put("versioned.json", r#"{"openbindings":"0.2.0","name":"x"}"#);
    let r = d.run(&["operation", "add", "versioned.json", "foo"], "");
    r.code(0);
    assert!(r.err().starts_with("added operation foo\n"), "{}", r.err());
    d.run(&["fmt", "versioned.json"], "").code(0);
}

// Round three (e2e2-newcomer): a refused edit's result is never written, so
// its findings cite no line of it. One located at a value the document holds
// unchanged keeps that value's line and column in the file; one inside what
// the edit wrote is placed in the result by its pointer alone.
#[test]
fn refused_edit_findings_cite_the_file_or_say_they_are_in_the_result() {
    let d = Dir::new();
    let doc = "{\n  \"openbindings\": \"0.2.0\",\n  \"operations\": {\n    \"a\": {}\n  },\n  \"sources\": {\"s\": {\"kind\": \"k@1\"}},\n  \"bindings\": {\n    \"a.s\": {\"operation\": \"a\", \"source\": \"s\"}\n  }\n}\n";
    d.put("two.json", doc);
    d.run(&["patch", "two.json", r#"[{"op":"remove","path":"/operations/a"}]"#], "").expect(
        3,
        "",
        "error: the patch introduces a violation of OBI-06, a rule the document met, so nothing was written\n  two.json:8:26: OBI-06: \"a\" is not a key in operations (at /bindings/a.s/operation)\n",
    );
    // A one-line document an edit would lay out over several lines.
    d.put("one.json", MIN);
    d.run(&["schema", "add", "one.json", "X", r#"{"type":"strin"}"#], "").expect(
        3,
        "",
        "error: the edit introduces a violation of OBI-10, a rule the document met, so nothing was written\n  one.json after the edit: OBI-10: the value of the type keyword does not satisfy the JSON Schema 2020-12 meta-schema (at /schemas/X/type)\n",
    );
    d.run(&["operation", "add", "-", "b", "--input", r##"{"$ref":"#/schemas/Nope"}"##], MIN).expect(
        3,
        "",
        "error: the edit introduces a violation of OBI-12, a rule the document met, so nothing was written\n  <stdin> after the edit: OBI-12: \"#/schemas/Nope\" identifies no schema (at /operations/b/input/$ref)\n",
    );
    assert_eq!(d.get("two.json"), doc);
    assert_eq!(d.get("one.json"), MIN);
}

// Round three: a value a patch moves or copies is the document's own text.
// At the same depth, such as a binding moved to a new key, it stays as
// written; at another depth it is laid out there as any insert is.
#[test]
fn a_moved_value_keeps_its_text_at_the_same_depth() {
    let d = Dir::new();
    let doc = "{\n    \"openbindings\": \"0.2.0\",\n    \"operations\": {\n        \"a\": {}\n    },\n    \"sources\": {\n        \"s\": {\"kind\": \"k@1\"}\n    },\n    \"bindings\": {\n        \"a.s\": {\"operation\":\"a\",\"source\":\"s\"}\n    },\n    \"x-n\": {\n        \"deep\": {\"k\":[1,2]}\n    }\n}\n";
    d.put("doc.json", doc);
    d.run(
        &["patch", "doc.json", "-"],
        r#"[{"op":"move","from":"/bindings/a.s","path":"/bindings/a.http"},{"op":"copy","from":"/x-n/deep","path":"/x-k"}]"#,
    )
    .expect(0, "", "applied 2 changes: 1 copy, 1 move\n");
    assert_eq!(
        d.get("doc.json"),
        doc.replace("\"a.s\": {\"operation\"", "\"a.http\": {\"operation\"")
            .replace("    }\n}\n", "    },\n    \"x-k\": { \"k\": [1, 2] }\n}\n")
    );
}

// Round three (e2e2-provider): a description ob writes uses \n, as RFC 8785
// and ob fmt write a newline, never \u000a: one a kind composed from an
// OpenAPI summary and description, and a value given on the command line.
#[test]
fn edits_write_newlines_in_strings_as_short_escapes() {
    let d = Dir::new();
    d.put("p.obi.json", MIN);
    let api = r#"{"artifact":{"openapi":"3.1.0","info":{"title":"T","version":"1"},"paths":{"/a":{"get":{"operationId":"getA","summary":"List tasks","description":"Returns every task.","responses":{"200":{"description":"ok","content":{"application/json":{"schema":{"type":"string"}}}}}}}}}}"#;
    d.run(
        &[
            "source",
            "add",
            "p.obi.json",
            "s",
            "--kind",
            "example.openapi@1",
            "--data",
            api,
        ],
        "",
    )
    .code(0);
    d.run(&["source", "pull", "p.obi.json", "s"], "").code(0);
    let doc = d.get("p.obi.json");
    assert!(
        doc.contains(r#""description": "List tasks\n\nReturns every task.""#),
        "{doc}"
    );
    assert!(!doc.contains("\\u000a"), "{doc}");
    d.run(
        &[
            "operation",
            "add",
            "p.obi.json",
            "b",
            "--input",
            r#"{"description":"one\u000atwo\u0009\u0061"}"#,
        ],
        "",
    )
    .code(0);
    assert!(
        d.get("p.obi.json")
            .contains(r#""input": { "description": "one\ntwo\t\u0061" }"#),
        "{}",
        d.get("p.obi.json")
    );
}

// Round three (e2e2-ci): ob fmt --check lists one file a line, each name
// escaped as validate escapes it, so a name holding a newline cannot read
// as two files; a dry run's diff header escapes it too.
#[cfg(unix)]
#[test]
fn fmt_check_and_dry_run_escape_a_file_name_holding_a_newline() {
    let d = Dir::new();
    d.put("a\nb.obi.json", PACKED);
    let r = d.run(&["fmt", "--check", "a\nb.obi.json"], "");
    r.code(1);
    assert_eq!(r.out(), "a\\u000ab.obi.json\n");
    let r = d.run(&["fmt", "--dry-run", "a\nb.obi.json"], "");
    r.code(0);
    assert!(
        r.out()
            .starts_with("--- a\\u000ab.obi.json\n+++ a\\u000ab.obi.json\n"),
        "{}",
        r.out()
    );
    let r = d.run(&["validate", "a\nb.obi.json"], "");
    assert!(
        r.out().starts_with("a\\u000ab.obi.json: conformant"),
        "{}",
        r.out()
    );
}

// Round three (e2e2-ci): a limit the text exceeds is one fact the SDK
// reports under every rule; ob cannot read the document (exit 2) and says
// the fact once.
#[test]
fn a_document_past_a_limit_is_unreadable_and_says_so_once() {
    let d = Dir::new();
    let values = vec!["0"; 1_000_001].join(",");
    d.put(
        "big.obi.json",
        format!(r#"{{"openbindings":"0.2.0","operations":{{}},"x":[{values}]}}"#),
    );
    for args in [["fmt", "big.obi.json"], ["show", "big.obi.json"]] {
        let r = d.run(&args, "");
        r.code(2);
        assert_eq!(
            r.err(),
            format!(
                "error: cannot read big.obi.json as an OpenBindings document\n  big.obi.json:1:{}: OBI-01 to OBI-14: the document exceeds the admission limit of 1,000,000 JSON values\nhint: ob validate big.obi.json lists the findings\n",
                values.len() + 32
            ),
            "{args:?}"
        );
    }
}

// Round four (e2e3-contracts F8): a patch path through an operation's
// alias names nothing, so the error's hint gives the path through the key,
// in the words of the OBI-06 refusal's hint; a test there says so too.
#[test]
fn a_patch_path_through_an_alias_hints_the_key() {
    let d = Dir::new();
    d.run(
        &["patch", "tasks.obi.json", "-"],
        r#"[{"op":"add","path":"/operations/acme.tasks.listTasks/input/properties/limit","value":{}}]"#,
    )
    .expect(
        2,
        "",
        "error: patch operation 1: /operations/acme.tasks.listTasks/input/properties does not exist; nothing was written\nhint: acme.tasks.listTasks is an alias of listTasks; patch paths name operations by key: /operations/listTasks/input/properties\n",
    );
    d.run(
        &["patch", "tasks.obi.json", "-"],
        r#"[{"op":"test","path":"/operations/acme.tasks.createTask/description","value":"x"}]"#,
    )
    .expect(
        1,
        "",
        "error: test failed at /operations/acme.tasks.createTask/description: the path does not exist; nothing was written\nhint: acme.tasks.createTask is an alias of createTask; patch paths name operations by key: /operations/createTask/description\n",
    );
    // A missing path through a key, or through no operation at all, has no
    // alias to name.
    d.run(
        &["patch", "tasks.obi.json", "-"],
        r#"[{"op":"remove","path":"/operations/nope"}]"#,
    )
    .expect(
        2,
        "",
        "error: patch operation 1: /operations/nope does not exist; nothing was written\n",
    );
    assert_eq!(d.get("tasks.obi.json"), TASKS);
}
