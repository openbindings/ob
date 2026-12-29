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

#[path = "support/warnings.rs"]
mod warnings;

const TASKS: &str = include_str!("fixtures/validate/tasks.obi.json");
const ACME: &str = include_str!("fixtures/validate/acme-tasks.obi.json");
const DRAFT: &str = include_str!("fixtures/validate/draft.obi.json");
const PACKED: &str = include_str!("fixtures/documents/j19-packed.json");
const MIN: &str = "{\"openbindings\":\"0.2.0\",\"operations\":{}}";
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
            .env_remove("COLUMNS")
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
        let output = child.wait_with_output().unwrap();
        warnings::check(&output.stdout, &output.stderr);
        output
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

/// An operation that is deprecated says so in the overview, as a binding
/// does; one that says it is not, or nothing, has no such cell (choice 77).
#[test]
fn the_overview_marks_a_deprecated_operation() {
    let d = Dir::new();
    d.put(
        "d.json",
        r#"{"openbindings":"0.2.0","operations":{
        "old":{"deprecated":true,"aliases":["older"]},
        "called":{"deprecated":true},
        "kept":{"deprecated":false},"plain":{}},
        "sources":{"s":{"kind":"k"}},
        "bindings":{"called.s":{"operation":"called","source":"s","deprecated":true}}}"#,
    );
    let r = d.run(&["show", "d.json"], "");
    r.code(0);
    assert!(
        r.out().contains(
            "
Operations
  old (older)   neither realized nor consumed   deprecated true
  called        realized through called.s       deprecated true
  kept          neither realized nor consumed
  plain         neither realized nor consumed
"
        ),
        "{}",
        r.out()
    );
    assert!(
        r.out().contains("called   s   deprecated true"),
        "{}",
        r.out()
    );
}

#[test]
fn the_overview_shows_only_the_first_line_of_an_operation_description() {
    let d = Dir::new();
    let long = "é".repeat(100);
    let doc = json!({"openbindings":"0.2.0", "operations": {
        "listed": {"description":"List all tasks.\r\nExplain each field."},
        "long": {"description":long},
        "blank": {"description":"\nA later paragraph."},
        "plain": {}
    }});
    d.put("d.json", doc.to_string());
    let shown = d.run(&["show", "d.json"], "");
    shown.code(0);
    assert!(
        shown
            .out()
            .contains("neither realized nor consumed   List all tasks.")
    );
    assert!(!shown.out().contains("Explain each field."));
    assert!(!shown.out().contains("A later paragraph."));
    let long_line = shown
        .out()
        .lines()
        .find(|line| line.starts_with("  long "))
        .unwrap();
    assert_eq!(long_line.chars().count(), 80);
    assert!(long_line.ends_with("é..."));
    let json = d.run(&["show", "d.json", "-F", "json"], "");
    json.code(0);
    let shown: serde_json::Value = serde_json::from_str(json.out()).unwrap();
    assert_eq!(shown, doc);

    let fixed = "     neither realized nor consumed   ".len();
    for room in [19, 20] {
        let key = "x".repeat(80 - fixed - room);
        let doc = json!({"openbindings":"0.2.0", "operations": {
            (&key): {"description":"Describe the operation in detail."}
        }});
        d.put("limit.json", doc.to_string());
        let shown = d.run(&["show", "limit.json"], "");
        shown.code(0);
        assert!(shown.out().contains("Describe the"));
        assert_eq!(shown.out().contains("operation in detail."), room < 20);
        let part = d.run(&["show", "limit.json", &key], "");
        part.code(0);
        assert!(part.out().contains("Describe the operation in detail."));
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
    assert_eq!(
        r.err()
            .lines()
            .filter(|line| line.starts_with("warning:"))
            .count(),
        1
    );
    assert!(
        r.err()
            .contains("hint: make sources an object keyed by entry name")
    );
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
        "N\\u001b[31m, declares OpenBindings 0.2.0\n  One.\n\n  Two\\u0007.\n\nOperations\n  none\n",
        "",
    );
    let data = r#"{"openbindings":"0.2.0","description":7,"operations":{}}"#;
    let result = d.run(&["show", "-"], data);
    result.code(0);
    assert!(
        result.out().contains("\n  unreadable: <stdin>:1:"),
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
            assert!(r.err().contains("ob validate '<obi>' lists the findings"));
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
    let billing =
        "{\n  \"openbindings\": \"0.2.0\",\n  \"name\": \"Billing\",\n  \"operations\": {}\n}\n";
    d.run(&["init", "billing.obi.json", "--name", "Billing"], "")
        .expect(0, "", "wrote billing.obi.json\n");
    assert_eq!(d.get("billing.obi.json"), billing);
    // In the editor, the author adds the interface-version label (J12).
    d.put(
        "billing.obi.json",
        billing.replace("\"Billing\",", "\"Billing\",\n  \"version\": \"0.1.0\","),
    );
    d.run(&["validate", "billing.obi.json"], "").expect(
        0,
        "billing.obi.json: conformant (OpenBindings 0.2.0, revision 424df1a)\n",
        "",
    );
    let edited = d.get("billing.obi.json");
    d.run(&["init", "billing.obi.json", "--name", "Billing"], "")
        .expect(
            3,
            "",
            "error: billing.obi.json already exists; give --force to replace it\n",
        );
    assert_eq!(d.get("billing.obi.json"), edited);
    d.run(&["init", "billing.obi.json", "--force"], "")
        .expect(0, "", "wrote billing.obi.json\n");
    assert!(!d.get("billing.obi.json").contains("Billing"));
    d.run(
        &["init", "tasks-new.obi.json", "--name", "Task Manager"],
        "",
    )
    .expect(0, "", "wrote tasks-new.obi.json\n");
    d.run(&["fmt", "--check", "tasks-new.obi.json"], "")
        .expect(0, "", "");
    let r = d.run(&["init", "-", "--name", "-"], "");
    r.code(0);
    assert_eq!(
        serde_json::from_slice::<Value>(&r.stdout).unwrap(),
        json!({"openbindings":"0.2.0","name":"-","operations":{}})
    );
    d.run(&["init", "absent/a"], "").code(2);
}

/// init keeps --name and --force only (choice 69): the description and the
/// interface-version label are written in the editor, and init prints no
/// report, since with - its standard output is the document.
#[test]
fn init_takes_only_a_name_and_force() {
    let d = Dir::new();
    for option in ["--description", "--interface-version", "-F"] {
        let r = d.run(&["init", "new.obi.json", option, "x"], "");
        r.code(2);
        assert!(
            r.err()
                .starts_with(&format!("error: ob init takes no {option} option\n")),
            "{}",
            r.err()
        );
        assert!(r.stdout.is_empty());
    }
    assert!(!d.0.path().join("new.obi.json").exists());
}

#[test]
fn j18_add_an_external_reference_without_fetching_it() {
    let d = Dir::new();
    // The reference is written in the editor (J18; choice 62).
    d.put(
        "tasks.obi.json",
        TASKS.replacen(
            r#""done": { "type": "boolean" }"#,
            r#""done": { "type": "boolean" },
        "dueDate": { "$ref": "https://schemas.example.com/common/date.json" }"#,
            1,
        ),
    );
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
            "formatting would change the listed documents\nhint: --dry-run shows each change\n",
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
    d.run(&["fmt", "packed.obi.json"], "").expect(
        0,
        "",
        "formatted packed.obi.json (whitespace)\n",
    );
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
            "error: taks.obi.json does not exist (ERR_DOCUMENT_UNREADABLE)\nhint: check the path, or run ob init taks.obi.json to start a new document\nformatting would change the listed documents\nhint: --dry-run shows each change\n",
        );
}

/// R6 and fmt's help keep --canonical to one document, so the refusal says
/// how to digest several (ut-docs friction 4); --canonical prints bytes, not
/// a report, so it takes no -F json. Windows PowerShell re-encodes what one
/// program pipes to another, so there the hint gives each command alone.
#[test]
fn fmt_refuses_several_canonical_documents_and_a_canonical_report() {
    let d = Dir::new();
    d.put("packed.obi.json", PACKED);
    let commands = if cfg!(windows) {
        "\n    ob fmt --canonical tasks.obi.json\n    ob fmt --canonical packed.obi.json"
    } else {
        " for f in tasks.obi.json packed.obi.json; do ob fmt --canonical \"$f\" | shasum -a 256; done"
    };
    d.run(&["fmt", "--canonical", "tasks.obi.json", "packed.obi.json"], "").expect(
        2,
        "",
        &format!("error: --canonical prints the RFC 8785 bytes of one document, so it takes one <obi>\nhint: give it one document at a time:{commands}\n"),
    );
    d.run(&["fmt", "--canonical", "--format=json", "tasks.obi.json"], "").expect(
        2,
        "",
        "error: --canonical cannot be used with -F json: it prints the RFC 8785 bytes, not a report\nhint: ob fmt --help shows the syntax\n",
    );
}

/// A document fmt could not format keeps in JSON the detail lines its text
/// prints below the error, such as the finding that says why the text is
/// not JSON (section 5, choice 79).
#[test]
fn fmt_json_carries_an_errors_detail_lines() {
    let d = Dir::new();
    d.put("notjson.json", r#"{"openbindings":"0.2.0","#);
    let r = d.run(&["fmt", "notjson.json", "--check", "-F", "json"], "");
    r.code(2);
    let detail =
        "notjson.json:1:25: OBI-01: the text is not JSON: expected a quoted object member name";
    assert!(r.err().contains(&format!("\n  {detail}\n")), "{}", r.err());
    let report: Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!(
        report["documents"][0]["error"],
        json!({
            "code": "ERR_DOCUMENT_UNREADABLE",
            "message": "cannot read notjson.json as an OpenBindings document",
            "details": [detail],
            "reason": "not-readable"
        })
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
    // Each of these documents is packed, so formatting changes its
    // whitespace alone (choice 74).
    let entry = |name: &str, change: &str, applied: bool| {
        let changes: &[&str] = if change == "changed" {
            &["whitespace"]
        } else {
            &[]
        };
        json!({"document": name, "change": change, "formatChanges": changes, "applied": applied})
    };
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
            {"document": "missing.json", "error": {"code": "ERR_DOCUMENT_UNREADABLE", "message": "missing.json does not exist", "details": [], "reason": "not-found"}},
            {"document": "package.json", "error": {"code": "ERR_DOCUMENT_NON_CONFORMANT", "message": "package.json declares no OpenBindings version (OBI-03), so ob does not format it", "details": ["package.json:1:1: OBI-02: the document needs the fields \"openbindings\" and \"operations\" (at /)", "1 other finding"]}},
        ], "warnings": []})
    );
    // Standard error is unchanged by -F (STYLE S1): the errors, no list.
    assert!(r.err().starts_with(
        "error: missing.json does not exist (ERR_DOCUMENT_UNREADABLE)\nhint: check the path, or run ob init missing.json to start a new document\nerror: package.json"
    ));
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
        "formatted real\\u000aname.obi.json (whitespace)\nno change to tasks.obi.json\n"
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
            "A glob that matches a file without an OpenBindings version makes the run exit 3"
        ),
        "{page}"
    );
}

/// e2e4-ci F11, C8: a directory read `it is a directory` in validate but
/// `expected a regular file` in fmt and edits. Every command that reads a
/// document gives STYLE S4's other-read-failure sentence, and a cause the
/// system words reads in plain words, without its "(os error N)".
#[test]
fn every_document_read_failure_reads_one_way() {
    let d = Dir::new();
    fs::create_dir(d.0.path().join("services")).unwrap();
    let directory = "error: cannot read services: it is a directory (ERR_DOCUMENT_UNREADABLE)\n";
    for args in [
        &["validate", "services"][..],
        &["fmt", "services"],
        &["fmt", "--check", "services"],
        &["fmt", "--dry-run", "services"],
        &["show", "services"],
        &["show", "services", "schemas/x"],
        &["bundle", "services"],
    ] {
        let r = d.run(args, "");
        r.code(2);
        assert_eq!(r.err().lines().next(), directory.lines().next(), "{args:?}");
    }
    // Windows has sentences of its own for a link in a circle.
    #[cfg(unix)]
    std::os::unix::fs::symlink("loop.obi.json", d.0.path().join("loop.obi.json")).unwrap();
    #[cfg(unix)]
    for args in [
        &["validate", "loop.obi.json"][..],
        &["fmt", "loop.obi.json"],
    ] {
        let r = d.run(args, "");
        r.code(2);
        assert_eq!(
            r.err().lines().next(),
            Some(
                "error: cannot read loop.obi.json: too many levels of symbolic links (ERR_DOCUMENT_UNREADABLE)"
            ),
            "{args:?}"
        );
    }
}

/// A change to what is no regular file is refused as a read failure, whatever
/// the command: the change of a FIFO waited for a reader that never came
/// (e2e10-security F3).
#[cfg(unix)]
#[test]
fn a_change_to_a_fifo_is_refused() {
    let d = Dir::new();
    let pipe = d.0.path().join("pipe");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    let refused = "error: cannot read pipe: it is not a regular file (ERR_DOCUMENT_UNREADABLE)\nhint: give a readable document file or pipe its contents to standard input\n";
    for (args, text) in [
        (
            &["fmt", "pipe"][..],
            "{\"operations\":{},\"openbindings\":\"0.2.0\"}",
        ),
        (&["merge", "pipe", "tasks.obi.json"], MIN),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .current_dir(d.0.path())
            .env("OB_CONFIG_DIR", d.0.path().join("config"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (writer, text) = (pipe.clone(), text.to_owned());
        let writer = std::thread::spawn(move || fs::write(writer, text).unwrap());
        for _ in 0..200 {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // Nothing else happens to one that waits still.
        let _ = child.kill();
        child.wait_with_output().unwrap().expect(2, "", refused);
        writer.join().unwrap();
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
            "formatted packed.obi.json (whitespace)\nno change to tasks.obi.json\n",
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
        "error: RFC 8785 cannot carry this document exactly: a string contains a Unicode noncharacter\n  <stdin>:1:52 (at /x-s/k)\nhint: replace the invalid character or escape with a Unicode character allowed by RFC 8785\n",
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
    assert_eq!(r.err(), "formatted <stdin> (field order and whitespace)\n");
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

/// A document in JSON.stringify(value, null, 4) form, as the interfaces
/// repository writes one, with its root members given in pieces.
fn stringified(members: &[&str]) -> String {
    format!(
        "{{\n    \"openbindings\": \"0.2.0\",\n    \"name\": \"Notes\",\n{}\n}}\n",
        members.join(",\n")
    )
}
const SCHEMAS4: &str = r##"    "schemas": {
        "Note": {
            "type": "object",
            "properties": {
                "id": {
                    "type": "string"
                },
                "tags": {
                    "type": "array",
                    "items": {
                        "type": "string"
                    }
                }
            },
            "required": [
                "id"
            ]
        }
    }"##;
const OPERATIONS4: &str = r##"    "operations": {
        "getNote": {
            "description": "Get one note.",
            "input": {
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string"
                    }
                },
                "required": [
                    "id"
                ]
            },
            "output": {
                "$ref": "#/schemas/Note"
            }
        },
        "listNotes": {
            "output": {
                "type": "array",
                "items": {
                    "$ref": "#/schemas/Note"
                }
            }
        }
    }"##;
const JOINED: (&str, &str) = (
    "\"output\": {\n                \"$ref\": \"#/schemas/Note\"\n            }",
    "\"output\": {\"$ref\": \"#/schemas/Note\"}",
);

/// ob fmt of `input` gives `want`, and ob fmt of that is no change.
fn formats_to(d: &Dir, input: &str, want: &str) {
    let r = d.run(&["fmt", "-"], input);
    r.code(0);
    assert_eq!(r.out(), want);
    d.run(&["fmt", "-"], want).expect(0, want, "no change\n");
}

/// Choice 73: ob fmt keeps the document's whitespace and applies ob's field
/// order, so a repository written by JSON.stringify(value, null, 4) passes
/// --check once its fields are in order; one object joined by hand is
/// corrected, not adopted; and arrays are judged apart from objects.
#[test]
fn fmt_keeps_a_stringified_documents_whitespace_and_moves_only_root_fields() {
    let d = Dir::new();
    let want = stringified(&[OPERATIONS4, SCHEMAS4]);
    formats_to(&d, &stringified(&[SCHEMAS4, OPERATIONS4]), &want);
    formats_to(&d, &want.replacen(JOINED.0, JOINED.1, 1), &want);
    let packed = want
        .replace(
            "[\n                    \"id\"\n                ]",
            "[\"id\"]",
        )
        .replace("[\n                \"id\"\n            ]", "[\"id\"]");
    assert_eq!(packed.matches("[\"id\"]").count(), 2, "{packed}");
    formats_to(&d, &packed, &packed);
}

/// The indent unit and the line ending stay the document's, the line
/// ending as most of its line breaks have it.
#[test]
fn fmt_keeps_tabs_and_crlf_as_most_of_the_document_has_them() {
    let d = Dir::new();
    let (input, want) = (
        stringified(&[SCHEMAS4, OPERATIONS4]),
        stringified(&[OPERATIONS4, SCHEMAS4]),
    );
    formats_to(
        &d,
        &input.replace("    ", "\t"),
        &want.replace("    ", "\t"),
    );
    formats_to(
        &d,
        &input.replace('\n', "\r\n"),
        &want.replace('\n', "\r\n"),
    );
    formats_to(&d, &want.replacen('\n', "\r\n", 1), &want);
}

/// A kind is expanded when more than half of the containers judged are;
/// half is not.
#[test]
fn fmt_expands_a_kind_only_when_more_than_half_of_it_is_expanded() {
    let d = Dir::new();
    let doc = |members: &[&str]| {
        format!(
            "{{\n  \"openbindings\": \"0.2.0\",\n  \"operations\": {{}},\n{}\n}}\n",
            members.join(",\n")
        )
    };
    let (packed, expanded) = (
        |k: &str| format!("  \"{k}\": {{ \"k\": 1 }}"),
        |k: &str| format!("  \"{k}\": {{\n    \"k\": 1\n  }}"),
    );
    formats_to(
        &d,
        &doc(&[&packed("x-a"), &expanded("x-b")]),
        &doc(&[&packed("x-a"), &packed("x-b")]),
    );
    formats_to(
        &d,
        &doc(&[&packed("x-a"), &expanded("x-b"), &expanded("x-c")]),
        &doc(&[&expanded("x-a"), &expanded("x-b"), &expanded("x-c")]),
    );
}

/// A document in ob's packing stays in it: one short object expanded by
/// hand is packed again, and one line, as jq -c writes it, gets two spaces
/// and ob's packing (J19: the sample's own bytes).
#[test]
fn fmt_packs_a_hand_expanded_object_and_lays_out_one_line_in_obs_packing() {
    let d = Dir::new();
    let expanded = TASKS.replacen(
        "\"done\": { \"type\": \"boolean\" }",
        "\"done\": {\n          \"type\": \"boolean\"\n        }",
        1,
    );
    assert_ne!(expanded, TASKS);
    formats_to(&d, &expanded, TASKS);
    formats_to(&d, PACKED, TASKS);
}

/// The edits read the document's whitespace as ob fmt does, so what they
/// insert follows most of the document: expanded beside one joined object,
/// and LF beside one stray CRLF.
#[test]
fn edits_insert_in_the_whitespace_most_of_the_document_has() {
    let d = Dir::new();
    d.put(
        "from.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"deleteNote":{"input":{"type":"object","properties":{"id":{"type":"string"}}}}}}"#,
    );
    let merge = [
        "merge",
        "notes.obi.json",
        "from.obi.json",
        "--operation",
        "deleteNote",
    ];
    let want = stringified(&[OPERATIONS4, SCHEMAS4]);
    let joined = want.replacen(JOINED.0, JOINED.1, 1);
    d.put("notes.obi.json", &joined);
    d.run(&merge, "").code(0);
    let written = d.get("notes.obi.json");
    let block = r##"        },
        "deleteNote": {
            "input": {
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string"
                    }
                }
            }
        }
    },"##;
    assert!(written.contains(block), "{written}");
    // Every other byte stays, the joined object included.
    assert!(written.contains(JOINED.1), "{written}");
    let stray = want.replacen('\n', "\r\n", 1);
    d.put("notes.obi.json", &stray);
    d.run(&merge, "").code(0);
    let written = d.get("notes.obi.json");
    assert_eq!(written.matches("\r\n").count(), 1, "{written:?}");
    assert!(written.contains(block), "{written}");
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
        &["show", "nope.json", "createTask"],
        &["bundle", "nope.json"],
        &["bundle", "nope.json", "--dry-run"],
    ] {
        d.run(args, "").expect(
            2,
            "",
            "error: nope.json does not exist (ERR_DOCUMENT_UNREADABLE)\nhint: check the path, or run ob init nope.json to start a new document\n",
        );
    }
    // What --force cannot replace is not offered it (e2e10-evaluator).
    fs::create_dir(d.0.path().join("dir")).unwrap();
    #[cfg(not(unix))]
    let named = [("dir", "it is a directory")];
    #[cfg(unix)]
    let named = {
        std::os::unix::fs::symlink("dir", d.0.path().join("link")).unwrap();
        let made = Command::new("mkfifo").arg(d.0.path().join("pipe")).status();
        assert!(made.unwrap().success());
        [
            ("dir", "it is a directory"),
            ("link", "it is a directory"),
            ("pipe", "it is not a regular file"),
        ]
    };
    for (name, cause) in named {
        let step = if name == "pipe" {
            "choose a regular file in a directory you can write"
        } else {
            "give a file path inside the directory"
        };
        for args in [&["init", name][..], &["init", "--force", name]] {
            d.run(args, "").expect(
                2,
                "",
                &format!("error: cannot write {name}: {cause}\nhint: {step}\n"),
            );
        }
    }
    d.run(&["init", "nodir/a.json"], "").expect(
        2,
        "",
        "error: cannot write nodir/a.json: the directory nodir does not exist\nhint: create it first\n",
    );
    d.run(&["init", "tasks.obi.json/a.json"], "").expect(
        2,
        "",
        "error: cannot write tasks.obi.json/a.json: tasks.obi.json is not a directory\nhint: choose a path inside an existing directory\n",
    );
    d.run(&["bundle", "-", "-F", "json"], MIN).expect(
        2,
        "",
        "error: -F json needs --dry-run when <obi> is -: standard output carries the document\nhint: ob bundle --help shows the syntax\n",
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
        vec!["bundle", "-", "-F", "json"],
        vec!["bundle", "missing"],
        vec!["init", "https://example.test/path"],
        vec!["fmt", "http://example.test"],
        vec!["bundle", "https://example.test"],
        vec!["show", "missing"],
        vec!["init", "."],
        vec!["show", "https://private:credential@example.test/x"],
    ] {
        let r = d.run(&args, "");
        r.code(2);
        assert!(r.stdout.is_empty());
        assert!(!r.err().contains("credential@example"));
    }
    assert_eq!(d.get("tasks.obi.json"), TASKS);
}

#[test]
fn concurrent_creators_publish_once() {
    let d = Dir::new();
    fn race(d: &Dir, args: &[&str]) -> Vec<i32> {
        let children: Vec<_> = (0..6)
            .map(|_| {
                Command::new(env!("CARGO_BIN_EXE_ob"))
                    .args(args)
                    .current_dir(d.0.path())
                    .env("OB_CONFIG_DIR", d.0.path().join("config"))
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
    assert_eq!(d.get("tasks.obi.json"), TASKS);
    assert_eq!(fs::read_dir(d.0.path()).unwrap().count(), 2);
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
    assert_eq!(inode(), old);
    // A document a change rewrites is replaced, never written in place.
    let spread = TASKS.replacen(
        "\"openbindings\": \"0.2.0\"",
        "\"openbindings\":   \"0.2.0\"",
        1,
    );
    fs::write(&path, &spread).unwrap();
    d.run(&["fmt", "tasks.obi.json"], "").code(0);
    assert_ne!(inode(), old);
    assert_eq!(d.get("old-inode"), spread);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
}

#[test]
fn commands_explain_their_actual_behavior_in_help() {
    let d = Dir::new();
    for command in ["init", "show", "fmt", "bundle"] {
        let long = d.run(&[command, "--help"], "");
        long.code(0);
        let short = d.run(&[command, "-h"], "");
        assert!(!long.out().contains("COMMAND SURFACE ONLY"));
        assert!(short.out().len() < long.out().len());
        // The summary points to the exit statuses; the page lists them
        // (choice 76).
        assert!(!short.out().contains("Exit status:"));
        assert!(short.out().ends_with("\n\n  See 'ob help exit-codes'.\n"));
        assert!(long.out().contains(&format!("Usage: ob {command} ")));
        assert_eq!(long.stdout, d.run(&["help", command], "").stdout);
        assert!(!long.out().contains("PREVIEW"));
        // The drafted text (rv-docs m5): show's statuses distinguish an
        // origin that publishes nothing from a URL that does not exist.
        match command {
            "show" => assert!(
                long.out()
                    .contains("no OBI is published at the origin given\n")
                    && long
                        .out()
                        .contains("a file or URL\n       that does not exist")
            ),
            "fmt" | "bundle" => {
                for page in [long.out(), short.out()] {
                    assert!(page.contains("--dry-run            Write nothing; print the change"))
                }
            }
            _ => {}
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
    // A result past the limit is a change ob declines (exit 3), as every
    // command that changes a document declines it, and each error names its
    // document, in the words ob help documents gives the limit (STYLE S2,
    // S4; e2e6-ci F6).
    let limit = "the result would exceed the admission limit of 72 MiB (75,497,472 bytes); nothing was written";
    let hint = "reduce the size of the document before applying the edit";
    let r = d.run(&["fmt", "-"], &deep);
    r.expect(
        3,
        "",
        &format!("error: cannot format <stdin>: {limit}\nhint: {hint}\n"),
    );
    d.put("deep.obi.json", &deep);
    d.put("deep2.obi.json", &deep);
    let r = d.run(&["fmt", "--check", "deep.obi.json", "deep2.obi.json"], "");
    r.expect(
        3,
        "",
        &format!(
            "error: cannot format deep.obi.json: {limit}\nhint: {hint}\nerror: cannot format deep2.obi.json: {limit}\nhint: {hint}\n"
        ),
    );
    d.run(&["fmt", "--check", "-q", "deep.obi.json"], "")
        .expect(
            3,
            "",
            &format!("error: cannot format deep.obi.json: {limit}\n"),
        );
    let r = d.run(&["fmt", "deep.obi.json", "-F", "json"], "");
    r.code(3);
    assert_eq!(
        r.err(),
        format!("error: cannot format deep.obi.json: {limit}\nhint: {hint}\n")
    );
    let report: serde_json::Value = serde_json::from_str(r.out()).unwrap();
    assert_eq!(
        report["documents"][0]["error"],
        serde_json::json!({ "message": format!("cannot format deep.obi.json: {limit}"), "details": [] })
    );
    assert_eq!(d.get("deep.obi.json"), deep);
}

#[cfg(unix)]
#[test]
fn non_utf8_document_argument_is_a_usage_error() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let output = Command::new(env!("CARGO_BIN_EXE_ob"))
        .env(
            "OB_CONFIG_DIR",
            std::env::temp_dir().join(format!("ob-test-config-{}", std::process::id())),
        )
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
    for (suffix, path, status, code, extra) in [
        ("", "/.well-known/openbindings", 200, 0, ""),
        ("/", "/.well-known/openbindings", 404, 1, ""),
        ("/file?version=2", "/file?version=2", 200, 0, ""),
        ("/file", "/file", 404, 2, ""),
        ("/file", "/file", 403, 2, ""),
        ("/file", "/file", 403, 2, "WWW-Authenticate: Bearer\r\n"),
    ] {
        let (origin, request) = server(status, MIN, extra);
        let url = format!("{origin}{suffix}");
        let r = d.run(&["show", &url, "-F", "json"], "");
        r.code(code);
        if code == 0 {
            assert_eq!(r.out(), MIN);
        }
        if status == 403 {
            // With a challenge or without one.
            for words in [
                "refused access (HTTP 403)",
                "hint: a sign-in may be needed, which ob does not supply: fetch it with a tool that holds the credential",
            ] {
                assert!(r.err().contains(words), "{}", r.err());
            }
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
    // A local reference is valid in a file, but cannot cross the
    // discovery boundary. No response bytes are exposed as a proof.
    let referenced = r##"{"openbindings":"0.2.0","operations":{"o":{"$ref":"#/x-o"}},"x-o":{}}"##;
    let (origin, request) = server(200, referenced, "");
    let r = d.run(&["show", &origin, "-F", "json"], "");
    r.code(2);
    assert!(r.out().is_empty());
    assert!(
        r.err()
            .contains("HTTP discovery does not support OBIs with native references"),
        "{}",
        r.err()
    );
    request.join().unwrap();
    let (origin, request) = server(200, referenced, "");
    let r = d.run(&["show", &format!("{origin}/demo.json?ticket=private")], "");
    r.code(0);
    assert!(r.out().contains("operations/o"));
    assert!(!r.out().contains("private") && !r.err().contains("private"));
    request.join().unwrap();
    // ob asks for identity encoding and refuses a body coded anyway.
    let (origin, request) = server(200, MIN, "Content-Encoding: gzip\r\n");
    d.run(&["show", &format!("{origin}/file"), "-F", "json"], "").expect(
        2,
        "",
        &format!(
            "error: cannot read {origin}/file: the response has Content-Encoding gzip, which ob does not decode here (ERR_DOCUMENT_UNREADABLE)\nhint: check the service and retry the read, or give ob a readable local document\n"
        ),
    );
    request.join().unwrap();
    let foreign = r#" {"openbindings":"0.3.0","a":0,"a":1} "#;
    let (target, t) = server(200, foreign, "");
    let (start, s) = server(302, "", &format!("Location: {target}/next\r\n"));
    // Another port served it, which the read warns of (panel r14 item 31).
    d.run(&["show", &format!("{start}/file"), "-F", "json"], "")
        .expect(
            0,
            foreign,
            &format!("warning: {start}/file was served by {target}/next, after a redirect\n"),
        );
    s.join().unwrap();
    assert!(t.join().unwrap().starts_with("GET /next HTTP"));
}

/// A loopback server that answers each of `answers` in turn, one connection
/// each, and returns the request lines it was sent.
fn answering(answers: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{BufRead, BufReader};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let join = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for answer in answers {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            requests.push(line.trim_end().to_owned());
            stream.write_all(answer.as_bytes()).unwrap();
        }
        requests
    });
    (url, join)
}
fn http(status: &str, extra: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{body}",
        body.len()
    )
}
/// ob with only the proxy variables given, whatever the test's own
/// environment holds.
fn with_proxies(d: &Dir, args: &[&str], vars: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
    command
        .args(args)
        .current_dir(d.0.path())
        .env("OB_CONFIG_DIR", d.0.path().join("config"))
        .stdin(Stdio::null());
    for name in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
        "REQUEST_METHOD",
    ] {
        command.env_remove(name);
    }
    let output = command.envs(vars.iter().copied()).output().unwrap();
    warnings::check(&output.stdout, &output.stderr);
    output
}

/// Panel r14 item 31: every read of a document by URL warns once when
/// another host or port served it, in JSON too, and -q hides it.
#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn a_document_another_host_served_is_warned_of_once() {
    let d = Dir::new();
    let (target, served) = answering(vec![http("200 OK", "", MIN); 3]);
    let moved = format!("Location: {target}/moved?sig=1\r\n");
    let (start, asked) = answering(vec![http("302 Found", &moved, ""); 3]);
    let url = format!("{start}/d.json?ticket=1");
    let warning = format!("{start}/d.json was served by {target}/moved, after a redirect");
    d.run(&["show", &url, "-F", "json"], "")
        .expect(0, MIN, &format!("warning: {warning}\n"));
    let r = d.run(&["validate", &url, "-F", "json"], "");
    r.code(0);
    let report: Value = serde_json::from_str(r.out()).unwrap();
    assert_eq!(
        report["warnings"],
        json!([{"message": warning, "details": []}])
    );
    d.run(&["validate", &url, "-q"], "").expect(0, "", "");
    assert_eq!(asked.join().unwrap(), ["GET /d.json?ticket=1 HTTP/1.1"; 3]);
    assert_eq!(served.join().unwrap(), ["GET /moved?sig=1 HTTP/1.1"; 3]);
}

/// Panel r14 item 33: a proxy variable ob cannot use is refused before any
/// request, naming it and its value without userinfo, never passed over for
/// a direct connection; a proxy that refuses the connection is named.
#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn a_proxy_ob_cannot_use_is_refused_and_a_refusing_proxy_is_named() {
    let d = Dir::new();
    let url = "http://documents.invalid/d.json";
    let read_step =
        "hint: check the service and retry the read, or give ob a readable local document";
    let unread = |cause: &str| {
        format!("error: cannot read {url}: {cause} (ERR_DOCUMENT_UNREADABLE)\n{read_step}\n")
    };
    // Windows variable names ignore case, so there ob finds this one by the
    // spelling it tries first, and names it so.
    let lowercase = if cfg!(windows) {
        "HTTP_PROXY"
    } else {
        "http_proxy"
    };
    for (var, named, value, shown) in [
        (
            "http_proxy",
            lowercase,
            "ftp://joe:secret@proxy.example",
            "ftp://proxy.example",
        ),
        (
            "ALL_PROXY",
            "ALL_PROXY",
            "socks5://127.0.0.1:1080",
            "socks5://127.0.0.1:1080",
        ),
    ] {
        with_proxies(&d, &["show", url], &[(var, value)]).expect(
            2,
            "",
            &unread(&format!(
                "{named} names the proxy {shown}, and ob uses only http and https proxies"
            )),
        );
    }
    with_proxies(&d, &["show", url], &[("HTTP_PROXY", "http://")]).expect(
        2,
        "",
        &unread("HTTP_PROXY names the proxy http://, which is not a valid URL"),
    );
    // A port nothing listens on refuses the connection. It is fixed: one that
    // was just opened and closed can still be open for a moment.
    let proxy = "127.0.0.1:9".to_owned();
    with_proxies(
        &d,
        &["show", url],
        &[("http_proxy", &format!("http://joe:pw@{proxy}"))],
    )
    .expect(
        2,
        "",
        &format!("error: cannot read {url}: the proxy {proxy} refused the connection (ERR_DOCUMENT_UNREADABLE)\nhint: check that the proxy at {proxy} is running, or give ob a local document\n"),
    );
    let add = |url: &str, var: &str, proxy: &str| {
        with_proxies(
            &d,
            &["source", "add", "tasks.obi.json", "api", "--from", url],
            &[(var, &format!("http://joe:pw@{proxy}"))],
        )
    };
    let running = |proxy: &str| {
        format!(
            "check that the proxy at {proxy} is running, or give a file with --from FILE --location URL"
        )
    };
    add(url, "HTTP_PROXY", &proxy).expect(
        2,
        "",
        &format!(
            "error: cannot read {url}: the proxy {proxy} refused the connection (ERR_DOCUMENT_UNREADABLE)\nhint: {}\n",
            running(&proxy)
        ),
    );
    // So does a proxy that will not open a tunnel for an https URL; one
    // that asks for sign-in says so.
    let secure = url.replacen("http:", "https:", 1);
    for (answer, cause) in [
        ("403 Forbidden", "refused the connection"),
        (
            "407 Proxy Authentication Required",
            "asks for sign-in (407), which ob does not supply",
        ),
    ] {
        let (proxy, connects) = answering(vec![http(answer, "", ""); 2]);
        let at = proxy.trim_start_matches("http://");
        with_proxies(&d, &["show", &secure], &[("HTTPS_PROXY", &proxy)]).expect(
            2,
            "",
            &format!(
                "error: cannot read {secure}: the proxy {at} {cause} (ERR_DOCUMENT_UNREADABLE)\n{show_hint}\n",
                show_hint = if answer.starts_with("407") { read_step.to_owned() } else { format!("hint: check that the proxy at {at} is running, or give ob a local document") },
            ),
        );
        let hint = if answer.starts_with("407") {
            "fetch the description with a tool that can sign in, and give it to --from - with its URL as --location".to_owned()
        } else {
            running(at)
        };
        add(&secure, "HTTPS_PROXY", at).expect(
            2,
            "",
            &format!("error: cannot read {secure}: the proxy {at} {cause} (ERR_DOCUMENT_UNREADABLE)\nhint: {hint}\n"),
        );
        assert_eq!(
            connects.join().unwrap(),
            ["CONNECT documents.invalid:443 HTTP/1.1"; 2]
        );
    }
}

#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn loopback_document_reads_bypass_the_proxy_even_after_a_redirect() {
    let d = Dir::new();
    let (origin, served) = answering(vec![http("200 OK", "", MIN); 2]);
    let url = format!("{origin}/d.json");
    let unreachable = "http://127.0.0.1:9";
    with_proxies(
        &d,
        &["show", &url, "-F", "json"],
        &[("HTTP_PROXY", unreachable), ("ALL_PROXY", unreachable)],
    )
    .expect(0, MIN, "");

    let moved = || http("302 Found", &format!("Location: {url}\r\n"), "");
    let (first, asked) = answering(vec![moved()]);
    let first = format!("{first}/start");
    with_proxies(
        &d,
        &["show", &first, "-F", "json"],
        &[("HTTP_PROXY", unreachable), ("ALL_PROXY", unreachable)],
    )
    .expect(
        0,
        MIN,
        &format!("warning: {first} was served by {url}, after a redirect\n"),
    );
    assert_eq!(asked.join().unwrap(), ["GET /start HTTP/1.1"]);
    assert_eq!(served.join().unwrap(), ["GET /d.json HTTP/1.1"; 2]);

    // Nobody outside leads ob to this computer.
    let remote = "http://documents.invalid/start";
    let (proxy, forwarded) = answering(vec![moved()]);
    let run = with_proxies(&d, &["show", remote], &[("HTTP_PROXY", &proxy)]);
    run.code(2);
    assert!(run.err().contains("ob follows no redirect from outside"));
    assert_eq!(
        forwarded.join().unwrap(),
        [format!("GET {remote} HTTP/1.1")]
    );
}

#[test]
#[ignore = "requires permission to bind a loopback listener"]
fn document_redirects_through_a_proxy_need_the_same_host_and_port() {
    let d = Dir::new();
    let origin = "http://docs.invalid";
    let file = "http://docs.invalid/start";
    let moved = |to: &str| http("302 Found", &format!("Location: {to}\r\n"), "");
    let ok = || http("200 OK", "", MIN);
    for (given, first, to) in [
        (file, file, "http://other.invalid/obi.json"),
        (
            origin,
            "http://docs.invalid/.well-known/openbindings",
            "http://docs.invalid:8080/obi.json",
        ),
    ] {
        // The proxy should get its second request only when the person names
        // that destination directly. A redirect alone cannot choose it.
        let (proxy, requests) = answering(vec![moved(to), ok()]);
        let get = |url: &str| with_proxies(&d, &["get", url, "-"], &[("HTTP_PROXY", &proxy)]);
        let denied = get(given);
        denied.code(2);
        assert!(
            denied.err().contains("a proxy resolves"),
            "{}",
            denied.err()
        );
        assert!(denied.out().is_empty());
        let named = get(to);
        named.code(0);
        assert_eq!(named.out(), MIN);
        assert_eq!(
            requests.join().unwrap(),
            [
                format!("GET {first} HTTP/1.1"),
                format!("GET {to} HTTP/1.1")
            ]
        );
    }

    let next = "http://docs.invalid/next";
    let (proxy, requests) = answering(vec![moved(next), ok()]);
    let same = with_proxies(&d, &["get", file, "-"], &[("HTTP_PROXY", &proxy)]);
    same.code(0);
    assert_eq!(same.out(), MIN);
    assert_eq!(
        requests.join().unwrap(),
        [
            format!("GET {file} HTTP/1.1"),
            format!("GET {next} HTTP/1.1")
        ]
    );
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

#[test]
fn fmt_and_init_force_write_through_a_symlinked_document() {
    let d = Dir::new();
    d.put("doc.json", MIN);
    #[cfg(unix)]
    std::os::unix::fs::symlink("doc.json", d.0.path().join("link.json")).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file("doc.json", d.0.path().join("link.json")).unwrap();
    let linked = || {
        fs::symlink_metadata(d.0.path().join("link.json"))
            .unwrap()
            .file_type()
            .is_symlink()
    };
    d.run(&["fmt", "link.json"], "")
        .expect(0, "", "formatted link.json (whitespace)\n");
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
        .env("OB_CONFIG_DIR", d.0.path().join("config"))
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

/// So is one created over a dangling link, which has no file whose
/// permissions it could take (e2e9-security L4).
#[cfg(unix)]
#[test]
fn init_over_a_dangling_link_creates_with_the_callers_umask() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let d = Dir::new();
    let mode = |name: &str| fs::symlink_metadata(d.0.path().join(name)).unwrap().mode() & 0o7777;
    std::os::unix::fs::symlink("nowhere", d.0.path().join("link")).unwrap();
    d.run(&["init", "new"], "").code(0);
    d.run(&["init", "--force", "link"], "").code(0);
    assert_eq!(mode("link"), mode("new"));
    assert!(d.get("link").contains("openbindings"));
    // A file that is there keeps its own.
    let new = d.0.path().join("new");
    fs::set_permissions(&new, fs::Permissions::from_mode(0o600)).unwrap();
    d.run(&["init", "--force", "new"], "").code(0);
    assert_eq!(mode("new"), 0o600);
}

/// A text that is no URL is refused as that (STYLE S4; e2e9-security L5), not
/// for the scheme it has or credentials it lacks; what a URL may hide, its
/// credentials and its query, is hidden there too.
#[test]
fn a_url_that_is_not_one_is_named_as_such() {
    let d = Dir::new();
    let not = "it is not a valid URL; percent-encode the characters a URL cannot hold";
    let refused = "ob fetches only http and https URLs without credentials";
    for (url, shown, cause) in [
        ("http://127.0.0.1:1/`x`", "http://127.0.0.1:1/`x`", not),
        ("http://127.0.0.1:1/a b", "http://127.0.0.1:1/a b", not),
        ("http://127.0.0.1:1/%zz", "http://127.0.0.1:1/%zz", not),
        (
            "http://127.0.0.1:1/\u{e9}",
            "http://127.0.0.1:1/\u{e9}",
            not,
        ),
        ("http://[::1", "http://[::1", not),
        ("http:///x", "http:///x", not),
        ("https://127.0.0.1:99999", "https://127.0.0.1:99999", not),
        (
            "http://user:SECRET@127.0.0.1:1/|?SECRET",
            "http://127.0.0.1:1/|",
            not,
        ),
        (
            "http://user:SECRET@127.0.0.1:1/x?SECRET",
            "http://127.0.0.1:1/x",
            refused,
        ),
        ("http://user@127.0.0.1:1", "http://127.0.0.1:1", refused),
    ] {
        let run = d.run(&["show", url], "");
        run.code(2);
        assert_eq!(
            run.err(),
            format!(
                "error: cannot fetch {shown}: {cause} (ERR_DOCUMENT_UNREADABLE)\nhint: give the document's final URL or a local document file\n"
            )
        );
    }
}

/// A write the system fails is worded as the system's, without its number or
/// the temporary file's path, for a document and for stored context (STYLE
/// S4; e2e9-operator 15).
#[cfg(unix)]
#[test]
fn a_write_failure_is_in_plain_words() {
    let d = Dir::new();
    let tags = vec!["tag"; 2000];
    let document = serde_json::json!({
        "operations":{"a":{"tags":[],"description":tags.join(" ")}},"openbindings":"0.2.0",
        "sources":{"s":{"kind":"k"}}})
    .to_string();
    d.put("doc.json", &document);
    let context = serde_json::json!({"token": "x".repeat(8192)}).to_string();
    d.put("context.json", &context);
    let limited = |args: &[&str]| {
        Command::new("sh")
            .args(["-c", r#"trap "" XFSZ; ulimit -f 1; exec "$@""#, "sh"])
            .arg(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .current_dir(d.0.path())
            .env("OB_CONFIG_DIR", d.0.path().join("config"))
            .output()
            .unwrap()
    };
    let run = limited(&["fmt", "doc.json"]);
    run.code(2);
    assert_eq!(
        run.err(),
        "error: cannot write doc.json: file too large\nhint: reduce the document size or choose a destination that accepts larger files\n"
    );
    assert_eq!(d.get("doc.json"), document);
    let run = limited(&["context", "set", "doc.json", "s", "@context.json"]);
    run.code(2);
    let first = run.err().lines().next().unwrap().to_owned();
    assert!(first.ends_with("contexts: file too large"), "{first}");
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
            "no change to tasks.obi.json\nformatted packed.obi.json (whitespace)\n",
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
            .ends_with("hint: ob show '<url>' -F json | ob fmt --canonical -\n")
    );
    assert!(!r.err().contains("sig=abc"));
    d.run(&["init", "https://api.example.com/new.json"], "").expect(
        2,
        "",
        "error: the document to write must be a path or -\nhint: ob init --help shows the syntax\n",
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
    let hint = "hint: an OBI declares its version, such as \"openbindings\": \"0.2.0\"; ob init '<file>' writes a new one\n";
    let finding = "  package.json:1:1: OBI-02: the document needs the fields \"openbindings\" and \"operations\" (at /)\n  1 other finding\n";
    let validate = "hint: ob validate package.json lists the findings\n";
    let refused = format!(
        "error: package.json declares no OpenBindings version (OBI-03), so nothing was written (ERR_DOCUMENT_NON_CONFORMANT)\n{finding}{hint}{validate}"
    );
    let api = r#"{"document":{"openapi":"3.1.0","info":{"title":"T","version":"1"},"paths":{}}}"#;
    for args in [
        vec!["bundle", "package.json"],
        vec!["bundle", "package.json", "--dry-run"],
        vec!["bundle", "package.json", "--dry-run", "-F", "json"],
        vec![
            "source",
            "add",
            "package.json",
            "s",
            "--kind",
            "local.openapi-3.1.r3",
            "--data",
            api,
        ],
    ] {
        d.run(&args, "").expect(3, "", &refused);
        assert_eq!(d.get("package.json"), package, "{args:?}");
    }
    let unformatted = format!(
        "error: package.json declares no OpenBindings version (OBI-03), so ob does not format it (ERR_DOCUMENT_NON_CONFORMANT)\n{finding}{hint}{validate}"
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
    d.run(&["bundle", "-"], package).expect(
        3,
        "",
        &format!("error: <stdin> declares no OpenBindings version (OBI-03), so nothing was written (ERR_DOCUMENT_NON_CONFORMANT)\n{}{hint}hint: ob validate '<obi>' lists the findings\n", finding.replace("package.json", "<stdin>")),
    );
    d.put("draft.json", r#"{"openbindings":"0.2","operations":{}}"#);
    d.run(&["bundle", "draft.json"], "").expect(
        3,
        "",
        &format!("error: draft.json declares no OpenBindings version (OBI-03), so nothing was written (ERR_DOCUMENT_NON_CONFORMANT)\n  draft.json:1:17: OBI-03: openbindings must be a SemVer 2.0.0 string (at /openbindings)\n  1 other finding\n{hint}hint: ob validate draft.json lists the findings\n"),
    );
    // JSON that is not an object is input ob cannot read, as every command
    // reads it (R3).
    d.put("array.json", "[1,2]\n");
    let r = d.run(&["fmt", "array.json"], "");
    r.code(2);
    assert!(r.err().starts_with(
        "error: cannot read array.json as an OpenBindings document (ERR_DOCUMENT_UNREADABLE)\n"
    ));
    // In a batch, fmt goes on to the next document and the refusal sets the
    // status (R8).
    d.put("ok.obi.json", MIN);
    let r = d.run(&["fmt", "package.json", "ok.obi.json"], "");
    r.code(3);
    assert_eq!(
        r.err(),
        format!("{unformatted}formatted ok.obi.json (whitespace)\n")
    );
    // A draft that declares a version but breaks OBI-02 is still changed.
    d.put("versioned.json", r#"{"openbindings":"0.2.0","name":"x"}"#);
    d.run(&["bundle", "versioned.json"], "")
        .expect(0, "", "no change\n");
    d.run(&["fmt", "versioned.json"], "").code(0);
}

// Round three (e2e2-provider): a description ob writes uses \n, as RFC 8785
// and ob fmt write a newline, never \u000a: here one a kind composed from an
// OpenAPI summary and description.
#[test]
fn edits_write_newlines_in_strings_as_short_escapes() {
    let d = Dir::new();
    d.put("p.obi.json", MIN);
    let api = r#"{"document":{"openapi":"3.1.0","info":{"title":"T","version":"1"},"paths":{"/a":{"get":{"operationId":"getA","summary":"List tasks","description":"Returns every task.","responses":{"200":{"description":"ok","content":{"application/json":{"schema":{"type":"string"}}}}}}}}}}"#;
    d.run(
        &[
            "source",
            "add",
            "p.obi.json",
            "s",
            "--kind",
            "local.openapi-3.1.r3",
            "--data",
            api,
        ],
        "",
    )
    .code(0);
    d.run(&["source", "pull", "p.obi.json", "s"], "").code(0);
    let doc = d.get("p.obi.json");
    assert!(
        doc.contains(r#""description":"List tasks\n\nReturns every task.""#),
        "{doc}"
    );
    assert!(!doc.contains("\\u000a"), "{doc}");
}

/// ob fmt --check -q answers through the exit status: no list, diff, report
/// or hint, with -F json and --dry-run too, and an error's line alone,
/// without its hint (R11; choice 76). It is --check's: alone, it would hide
/// what fmt wrote.
#[test]
fn fmt_check_quiet_prints_nothing_and_answers_through_the_exit_status() {
    let d = Dir::new();
    d.put("packed.obi.json", PACKED);
    for quiet in ["-q", "--quiet"] {
        let check = ["fmt", "--check", quiet];
        for more in [
            &[][..],
            &["--dry-run"],
            &["-F", "json"],
            &["--dry-run", "-F", "json"],
        ] {
            let args = |files: &[&'static str]| [&check[..], more, files].concat();
            d.run(&args(&["tasks.obi.json"]), "").expect(0, "", "");
            d.run(&args(&["tasks.obi.json", "packed.obi.json"]), "")
                .expect(1, "", "");
            d.run(&args(&["-"]), PACKED).expect(1, "", "");
            d.run(&args(&["packed.obi.json", "missing.json"]), "")
                .expect(
                    2,
                    "",
                    "error: missing.json does not exist (ERR_DOCUMENT_UNREADABLE)\n",
                );
        }
    }
    assert_eq!(d.get("packed.obi.json"), PACKED);
    // The line and its details, not the hint it has without -q.
    d.put("package.json", r#"{"name":"not an OBI"}"#);
    d.put("list.json", "[]");
    let files = ["package.json", "list.json", "packed.obi.json"];
    let errors = "error: package.json declares no OpenBindings version (OBI-03), so ob does not format it (ERR_DOCUMENT_NON_CONFORMANT)
  package.json:1:1: OBI-02: the document needs the fields \"openbindings\" and \"operations\" (at /)
  1 other finding
error: cannot read list.json as an OpenBindings document (ERR_DOCUMENT_UNREADABLE)
  list.json:1:1: OBI-02: the document must be an object (at /)
  list.json:1:1: OBI-03: the document has no field \"openbindings\", which declares its version (at /)
";
    d.run(&[&["fmt", "--check", "-q"], &files[..]].concat(), "")
        .expect(2, "", errors);
    let loud = d.run(&[&["fmt", "--check"], &files[..]].concat(), "");
    loud.code(2);
    assert_eq!(loud.out(), "packed.obi.json\n");
    let without_hints: String = loud
        .err()
        .lines()
        .filter(|line| !line.starts_with("hint: "))
        .map(|line| format!("{line}\n"))
        .collect();
    assert_eq!(
        without_hints,
        format!("{errors}formatting would change the listed documents\n")
    );
    assert_eq!(loud.err().matches("\nhint: ").count(), 4, "{}", loud.err());

    for more in [&[][..], &["--dry-run"], &["-F", "json"], &["--canonical"]] {
        d.run(&[&["fmt", "-q"], more, &["packed.obi.json"]].concat(), "")
            .expect(
                2,
                "",
                "error: ob fmt takes -q only with --check\nhint: ob fmt --help shows the syntax\n",
            );
    }
    assert_eq!(d.get("packed.obi.json"), PACKED);
}

/// What an edit writes into a document on one line goes on that line, with
/// no whitespace of its own, and every other byte stays, so a file of
/// one-line documents stays one; its fields keep ob's order. ob fmt alone
/// lays such a document out (choices 73, 76).
#[test]
fn a_document_on_one_line_stays_on_it_until_fmt() {
    let d = Dir::new();
    d.put(
        "from.json",
        r##"{
  "openbindings": "0.2.0",
  "operations": {
    "b": {
      "output": { "$ref": "#/schemas/T" },
      "description": "Two  spaces,\n: and a \"quote\".",
      "x-e": [ 1.50, { "y": {} }, [] ]
    }
  },
  "sources": { "s": { "data": [ 1, 2 ], "kind": "k@1" } },
  "bindings": { "b.s": { "source": "s", "operation": "b" } },
  "schemas": { "T": { "type": "string" } }
}
"##,
    );
    let merged = r##"{"openbindings":"0.2.0","operations":{"a":{},"b":{"description":"Two  spaces,\n: and a \"quote\".","output":{"$ref":"#/schemas/T"},"x-e":[1.50,{"y":{}},[]]}},"sources":{"s":{"kind":"k@1","data":[1,2]}},"bindings":{"b.s":{"operation":"b","source":"s"}},"schemas":{"T":{"type":"string"}}}"##;
    let one = r#"{"openbindings":"0.2.0","operations":{"a":{}}}"#;
    // In place and through a filter, with whatever follows the document.
    for end in ["", "\n", "\r\n\n"] {
        d.put("one.json", format!("{one}{end}"));
        d.run(&["merge", "one.json", "from.json"], "").code(0);
        assert_eq!(d.get("one.json"), format!("{merged}{end}"));
        let r = d.run(&["merge", "-", "from.json"], format!("{one}{end}"));
        r.code(0);
        assert_eq!(r.out(), format!("{merged}{end}"));
    }
    let r = d.run(&["merge", "one.json", "from.json", "--dry-run"], "");
    r.expect(0, "", "no change\n");
    // The document's own spaces stay; what ob writes brings none, and a
    // replaced value is ob's whole.
    d.put(
        "spaced.json",
        r#"{ "openbindings": "0.2.0", "operations": { "a": {}, "b": { "input": true } }, "x-z": 1 }"#,
    );
    let theirs = [
        "merge",
        "spaced.json",
        "from.json",
        "--theirs",
        "--attach",
        "b.s",
    ];
    d.run(&theirs, "").code(0);
    assert_eq!(
        d.get("spaced.json"),
        r##"{ "openbindings": "0.2.0", "operations": { "a": {}, "b": {"description":"Two  spaces,\n: and a \"quote\".","output":{"$ref":"#/schemas/T"},"x-e":[1.50,{"y":{}},[]]} }, "sources":{"s":{"kind":"k@1","data":[1,2]}},"bindings":{"b.s":{"operation":"b","source":"s"}},"schemas":{"T":{"type":"string"}},"x-z": 1 }"##
    );
    // A line break anywhere between the first byte and the last, and the
    // document is laid out as before.
    d.put("two.json", format!("{{\n{}", &one[1..]));
    d.run(&["merge", "two.json", "from.json"], "").code(0);
    assert!(
        d.get("two.json")
            .contains("\"b.s\": { \"operation\": \"b\", \"source\": \"s\" }"),
        "{}",
        d.get("two.json")
    );
    // ob fmt lays it out, with two spaces.
    d.run(&["fmt", "one.json"], "").code(0);
    assert!(
        d.get("one.json").starts_with(
            "{\n  \"openbindings\": \"0.2.0\",\n  \"operations\": {\n    \"a\": {},\n"
        ),
        "{}",
        d.get("one.json")
    );

    // A source and a pull, into maps that are absent, then into ones that
    // hold entries; the report lays its values out as every report does.
    let api = r#"{"document":{"openapi":"3.1.0","info":{"title":"T","version":"1"},"paths":{"/a":{"get":{"operationId":"getA","responses":{"200":{"description":"ok"}}}}}}}"#;
    let add = |key: &str| {
        let kind = "local.openapi-3.1.r3";
        d.run(
            &[
                "source",
                "add",
                "pull.json",
                key,
                "--kind",
                kind,
                "--data",
                api,
            ],
            "",
        )
        .code(0);
    };
    d.put("pull.json", format!("{one}\n"));
    add("s");
    let added = d.get("pull.json");
    assert_eq!(
        added,
        format!(
            "{},\"sources\":{{\"s\":{{\"kind\":\"local.openapi-3.1.r3\",\"data\":{api}}}}}}}\n",
            &one[..one.len() - 1]
        )
    );
    let r = d.run(
        &[
            "source",
            "pull",
            "pull.json",
            "s",
            "--dry-run",
            "-F",
            "json",
        ],
        "",
    );
    r.code(0);
    assert!(
        r.out()
            .contains("\n      \"value\": {\n        \"operation\": \"getA\",\n"),
        "{}",
        r.out()
    );
    d.run(&["source", "pull", "pull.json", "s"], "").code(0);
    add("t");
    let pulled = d.get("pull.json");
    assert_eq!(pulled.lines().count(), 1, "{pulled}");
    assert!(
        pulled.contains(
            r##""getA.s":{"operation":"getA","source":"s","data":{"path":"/a","method":"get","input":{}}}"##
        ),
        "{pulled}"
    );
    // As jq -c writes it: no space.
    assert_eq!(pulled.matches(' ').count(), 0);
    d.run(&["validate", "pull.json"], "").code(0);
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

#[test]
fn validate_and_fmt_read_a_document_past_the_sdk_byte_default() {
    let d = Dir::new();
    // Significant data at the far end catches a reader truncating at 32 MiB.
    let mut bytes = vec![b' '; openbindings::JsonLimits::default().max_bytes];
    bytes.extend_from_slice(br#"{"openbindings":"0.2.0","operations":{},"x-end":"kept"}"#);
    d.put("large.obi", bytes);
    d.run(&["validate", "large.obi"], "").code(0);
    d.run(&["fmt", "large.obi"], "").code(0);
    let written: Value = serde_json::from_str(&d.get("large.obi")).unwrap();
    assert_eq!(written["x-end"], "kept");
}

// Round three (e2e2-ci): a limit the text exceeds is one fact the SDK
// reports under every rule; ob cannot read the document (exit 2) and says
// the fact once.
#[test]
fn a_document_past_a_limit_is_unreadable_and_says_so_once() {
    let d = Dir::new();
    let values = vec!["0"; 3_000_001].join(",");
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
                "error: cannot read big.obi.json as an OpenBindings document (ERR_DOCUMENT_UNREADABLE)\n  big.obi.json:1:{}: OBI-01 to OBI-16: the document exceeds the admission limit of 3,000,000 JSON values\nhint: ob help documents gives the limits\n",
                values.len() + 32
            ),
            "{args:?}"
        );
    }
}

/// Choice 74 (item 21): fmt's summary names what it changed, field order
/// when it moved a member and whitespace when it changed any byte outside
/// the members' order, from what the formatter did; --dry-run says it in
/// the conditional, -F json reports formatChanges, and --check still lists
/// names only.
#[test]
fn fmt_names_what_it_changed_field_order_whitespace_or_both() {
    let d = Dir::new();
    let reordered = TASKS.replacen("{\n  \"openbindings\": \"0.2.0\",\n", "{\n", 1);
    let reordered = reordered.replacen("\n}\n", ",\n  \"openbindings\": \"0.2.0\"\n}\n", 1);
    let misindent =
        |text: &str| text.replacen("\n    \"createTask\": {", "\n      \"createTask\": {", 1);
    let four: String = TASKS
        .lines()
        .map(|line| {
            let body = line.trim_start_matches(' ');
            format!("{}{body}\n", " ".repeat(2 * (line.len() - body.len())))
        })
        .collect();
    d.put("order.obi.json", &reordered);
    d.put("indent.obi.json", misindent(TASKS));
    d.put("both.obi.json", misindent(&reordered));
    d.put("four.obi.json", four);
    for (file, words, tokens) in [
        (
            "order.obi.json",
            Some("field order"),
            json!(["field-order"]),
        ),
        ("indent.obi.json", Some("whitespace"), json!(["whitespace"])),
        (
            "both.obi.json",
            Some("field order and whitespace"),
            json!(["field-order", "whitespace"]),
        ),
        ("tasks.obi.json", None, json!([])),
    ] {
        let summary = |verb: &str| match words {
            Some(words) => format!("{verb} {file} ({words})\n"),
            None => "no change\n".to_owned(),
        };
        let r = d.run(&["fmt", "--dry-run", file], "");
        r.code(0);
        assert_eq!(r.err(), summary("would format"), "{file}");
        let r = d.run(&["fmt", "--dry-run", "-F", "json", file], "");
        r.code(0);
        assert_eq!(r.err(), summary("would format"), "{file}");
        let report: Value = serde_json::from_slice(&r.stdout).unwrap();
        assert_eq!(report["documents"][0]["formatChanges"], tokens, "{file}");
        match words {
            Some(_) => d.run(&["fmt", "--check", file], "").expect(
                1,
                &format!("{file}\n"),
                "formatting would change the listed documents\nhint: --dry-run shows each change\n",
            ),
            None => d.run(&["fmt", "--check", file], "").expect(0, "", ""),
        }
        d.run(&["fmt", file], "")
            .expect(0, "", &summary("formatted"));
    }
    // A wider indent can carry a short array past 80 columns, where the
    // line breaks: whitespace alone.
    d.run(&["fmt", "four.obi.json"], "")
        .expect(0, "", "formatted four.obi.json (whitespace)\n");
    d.run(&["fmt", "-"], TASKS.as_bytes())
        .expect(0, TASKS, "no change\n");
}
