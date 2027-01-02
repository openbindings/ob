//! End-to-end contracts for the two-document commands. The two sample OBIs
//! are shared with validate. Derived versions contain just the session edits.
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

#[path = "support/warnings.rs"]
mod warnings;

const TASKS: &str = include_str!("fixtures/validate/tasks.obi.json");
const ACME: &str = include_str!("fixtures/validate/acme-tasks.obi.json");
const DELETE: &str = "acme.tasks.deleteTask";
struct Files(tempfile::TempDir);
impl Files {
    fn new() -> Self {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/compare-tests");
        fs::create_dir_all(&base).unwrap();
        Self(tempfile::tempdir_in(base).unwrap())
    }
    fn sample() -> Self {
        let f = Self::new();
        f.write("tasks.obi.json", TASKS);
        f.write("acme-tasks.obi.json", ACME);
        f
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap()
    }
    fn value(&self, name: &str) -> Value {
        serde_json::from_str(&self.read(name)).unwrap()
    }
    fn write(&self, name: &str, text: &str) {
        fs::write(self.path(name), text).unwrap();
    }
    fn json(&self, name: &str, value: Value) {
        self.write(name, &value.to_string());
    }
    fn cmd(&self, argv: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ob"));
        cmd.current_dir(self.0.path())
            .args(argv)
            .env("OB_CONFIG_DIR", self.0.path().join("config"))
            .env("NO_COLOR", "1");
        cmd
    }
    fn run(&self, argv: &[&str], code: i32) -> Output {
        checked(self.cmd(argv).output().unwrap(), code, argv)
    }
    fn stdin(&self, argv: &[&str], text: &str, code: i32) -> Output {
        let mut child = self
            .cmd(argv)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
        checked(child.wait_with_output().unwrap(), code, argv)
    }
    fn next(&self) {
        let mut doc: Value = serde_json::from_str(TASKS).unwrap();
        doc["version"] = json!("1.5.0");
        doc["operations"]["completeTask"]["input"]["properties"]["doneBy"] =
            json!({"type":"string"});
        doc["operations"]["completeTask"]["input"]["required"] = json!(["id", "doneBy"]);
        doc["operations"]["archiveTask"] = json!({"description":"Archive a task."});
        doc["bindings"]["archiveTask.http"] = json!({"operation":"archiveTask","source":"httpApi"});
        self.json("tasks-next.obi.json", doc);
    }
    fn acme_next(&self) {
        let mut doc: Value = serde_json::from_str(ACME).unwrap();
        doc["version"] = json!("2.1.0");
        doc["operations"][DELETE]["input"]["properties"]["id"]["pattern"] = json!("^t_");
        self.json("acme-tasks-next.obi.json", doc);
    }
    fn two(&self, a: Value, b: Value) {
        self.json("a", a);
        self.json("b", b);
    }
}
fn checked(output: Output, code: i32, argv: &[&str]) -> Output {
    assert_eq!(
        output.status.code(),
        Some(code),
        "{argv:?}\nstdout {}\nstderr {}",
        stdout(&output),
        stderr(&output)
    );
    warnings::check(&output.stdout, &output.stderr);
    output
}
fn stdout(o: &Output) -> &str {
    std::str::from_utf8(&o.stdout).unwrap()
}
fn stderr(o: &Output) -> &str {
    std::str::from_utf8(&o.stderr).unwrap()
}
fn report(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap()
}
fn doc(operations: Value) -> Value {
    json!({"openbindings":"0.2.0","operations":operations})
}

/// The fixtures hold the SDK's verdicts under the pinned profile, not the
/// draft's J8 transcript, which is stale (draft issue D1): createTask's
/// alternatives, a Task and a Problem, are both objects, so union coverage
/// makes it compatible; listTasks's Problem object has no counterpart in
/// Acme's array, so it is incompatible, for that reason rather than `type`.
#[test]
fn j8_sample_text_json_quiet_and_missing_remedies() {
    let f = Files::sample();
    let cmd = ["compat", "tasks.obi.json", "acme-tasks.obi.json"];
    let out = f.run(&cmd, 1);
    assert_eq!(stdout(&out), include_str!("fixtures/compare/j8.txt"));
    assert_eq!(stderr(&out), include_str!("fixtures/compare/j8-hints.txt"));
    let out = f.run(&[&cmd[..], &["-F", "json"]].concat(), 1);
    assert_eq!(stdout(&out), include_str!("fixtures/compare/j8.json"));
    assert_eq!(stderr(&out), include_str!("fixtures/compare/j8-hints.txt"));
    let out = f.run(&[&cmd[..], &["-q"]].concat(), 1);
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
}
#[test]
fn j9_new_release_checks_only_the_old_operations() {
    let f = Files::sample();
    f.next();
    let out = f.run(&["compat", "tasks-next.obi.json", "tasks.obi.json"], 1);
    assert_eq!(stdout(&out), include_str!("fixtures/compare/j9.txt"));
    // notifications.send, which the document consumes, has no binding: it
    // is checked as the document's own call, so no note, count or hint, while
    // JSON unbound means no bindings (choice 74).
    assert!(out.stderr.is_empty(), "{}", stderr(&out));
    let r = report(&f.run(
        &[
            "compat",
            "tasks-next.obi.json",
            "tasks.obi.json",
            "-F",
            "json",
        ],
        1,
    ));
    assert_eq!(r["operations"][3]["checkedAs"], json!(["consumed"]));
    assert_eq!(r["operations"][3]["unbound"], true);
}
#[test]
fn j31_pattern_boundary_is_no_verdict() {
    let f = Files::sample();
    f.acme_next();
    let cmd = [
        "compat",
        "acme-tasks-next.obi.json",
        "acme-tasks.obi.json",
        "--check-as",
        "realized",
    ];
    let out = f.run(&cmd, 4);
    assert_eq!(stdout(&out), include_str!("fixtures/compare/j31.txt"));
    let out = f.run(&[&cmd[..], &["-F", "json"]].concat(), 4);
    let issues = &report(&out)["operations"][2]["issues"];
    assert_eq!(issues[0]["issue"], "outside-profile");
    assert_eq!(issues[0]["keyword"], "pattern");
    assert_eq!(issues[0]["slot"], "input");
    assert_eq!(issues[0]["pointer"], "/properties/id");
    assert_eq!(
        issues[0]["detail"],
        "pattern is outside the profile, at /properties/id"
    );
    f.run(&["validate", "acme-tasks-next.obi.json"], 0);
}
/// As in J8, the fixtures hold the SDK's verdicts where the draft's J17
/// transcript is stale (D1): after the copy, compat finds 2 compatible and
/// 1 incompatible. A claim is an alias the author writes (choice 62), and
/// compat judges it: completeTask's claim on deleteTask gives no verdict,
/// and its hint names the two operations to judge by hand.
#[test]
fn j17_copy_and_claim_preview_preserve_bytes() {
    let f = Files::sample();
    let cmd = [
        "merge",
        "tasks.obi.json",
        "acme-tasks.obi.json",
        "--operation",
        DELETE,
    ];
    let copy = f.run(&[&cmd[..], &["--no-bindings", "--dry-run"]].concat(), 0);
    assert_eq!(
        stdout(&copy),
        include_str!("fixtures/compare/j17-copy.diff")
    );
    // The dry run says what the merge would do (choice 74; STYLE S10).
    assert_eq!(
        String::from_utf8_lossy(&copy.stderr),
        format!("would add operation {DELETE}\n")
    );
    assert_eq!(f.read("tasks.obi.json"), TASKS);
    // In the editor, the author adds the name to completeTask's aliases.
    let mut claimed: Value = serde_json::from_str(TASKS).unwrap();
    claimed["operations"]["completeTask"]["aliases"] = json!([DELETE]);
    f.json("claimed.obi.json", claimed);
    let out = f.run(
        &[
            "compat",
            "claimed.obi.json",
            "acme-tasks.obi.json",
            "--operation",
            DELETE,
        ],
        4,
    );
    assert!(
        stdout(&out).contains("acme.tasks.deleteTask   completeTask   alias"),
        "{}",
        stdout(&out)
    );
    assert_eq!(
        stderr(&out),
        "hint: to judge by hand, compare the two operations:\n    ob show claimed.obi.json completeTask\n    ob show acme-tasks.obi.json acme.tasks.deleteTask\n"
    );
    let out = f.run(&[&cmd[..], &["--no-bindings"]].concat(), 0);
    assert!(out.stdout.is_empty());
    assert_eq!(stderr(&out), "added operation acme.tasks.deleteTask\n");
    let out = f.run(&["compat", "tasks.obi.json", "acme-tasks.obi.json"], 1);
    assert_eq!(
        stdout(&out),
        include_str!("fixtures/compare/j17-checked.txt")
    );
    // The copy has no binding yet: the row notes it (choice 73), and the
    // hints name a pull, then the editor (choice 74).
    assert_eq!(
        stderr(&out),
        "hint: ob source pull tasks.obi.json binds it when a source offers it under one of its names\n\
         hint: or write a binding for acme.tasks.deleteTask in your editor; ob help obi shows the smallest binding\n"
    );
    assert_eq!(stderr(&f.run(&cmd, 0)), "no change\n");
}
#[test]
fn j17_claim_then_resolve_an_alias_conflict() {
    let f = Files::sample();
    f.acme_next();
    let mut ours: Value = serde_json::from_str(TASKS).unwrap();
    ours["operations"]["deleteTask"] =
        serde_json::from_str::<Value>(ACME).unwrap()["operations"][DELETE].clone();
    ours["bindings"]["deleteTask.httpApi"] = json!({"operation":"deleteTask","source":"httpApi"});
    // The claim is the author's own, written in the editor (choice 62);
    // compat finds it compatible.
    ours["operations"]["deleteTask"]["aliases"] = json!([DELETE]);
    f.json("tasks.obi.json", ours);
    f.run(
        &[
            "compat",
            "tasks.obi.json",
            "acme-tasks.obi.json",
            "--operation",
            DELETE,
        ],
        0,
    );
    let before = f.read("tasks.obi.json");
    let cmd = [
        "merge",
        "tasks.obi.json",
        "acme-tasks-next.obi.json",
        "--operation",
        DELETE,
    ];
    let out = f.run(&cmd, 3);
    assert_eq!(
        stderr(&out),
        include_str!("fixtures/compare/j17-conflict.txt")
    );
    assert_eq!(before, f.read("tasks.obi.json"));
    // deleteTask.httpApi was written for deleteTask's input before the
    // pattern (e2e4-contracts F4), a warning the draft's J17 predates; and
    // the summary omits the draft's "added no alias", a non-event (STYLE
    // S7, e2e4-contracts C6).
    let out = f.run(&[&cmd[..], &["--theirs"]].concat(), 0);
    assert_eq!(
        stderr(&out),
        "replaced deleteTask with acme.tasks.deleteTask from acme-tasks-next.obi.json, keeping its key and its aliases\n\
         warning: binding deleteTask.httpApi may no longer match source httpApi, because --theirs changed deleteTask's input; ob source pull tasks.obi.json httpApi --check shows whether it does\n"
    );
    let after: Value = serde_json::from_str(&f.read("tasks.obi.json")).unwrap();
    assert_eq!(
        after["operations"]["deleteTask"]["aliases"],
        json!([DELETE])
    );
    assert_eq!(
        after["operations"]["deleteTask"]["input"]["properties"]["id"]["pattern"],
        "^t_"
    );
    assert_eq!(
        after["bindings"]["deleteTask.httpApi"]["operation"],
        "deleteTask"
    );
}

fn notification_service() -> Value {
    let sample: Value = serde_json::from_str(TASKS).unwrap();
    let mut send = sample["operations"]["notifications.send"].clone();
    send["aliases"] = json!(["notifications.send"]);
    json!({"openbindings":"0.2.0","operations":{"send":send},
        "sources":{"grpcApi":{"kind":"example.grpc@1"},"httpApi":{"kind":"example.openapi@1"}},
        "bindings":{"send.grpc":{"operation":"send","source":"grpcApi"},"send.http":{"operation":"send","source":"httpApi"}}})
}
#[test]
fn j26_candidate_serves_through_one_binding() {
    let f = Files::sample();
    f.json("notify", notification_service());
    let cmd = [
        "compat",
        "notify",
        "tasks.obi.json",
        "--dependency",
        "assigneeNotifier",
    ];
    let out = f.run(&cmd, 0);
    assert_eq!(stdout(&out), include_str!("fixtures/compare/j26.txt"));
    assert!(out.stderr.is_empty());
    let out = f.run(&[&cmd[..], &["-F", "json"]].concat(), 0);
    assert_eq!(report(&out)["dependency"]["answer"], "serves");
}

#[test]
fn conformance_gates_drafts_and_read_errors() {
    let f = Files::new();
    f.two(doc(json!({})), doc(json!({})));
    f.write("b", "{}");
    for cmd in ["compat", "merge"] {
        let out = f.run(&[cmd, "a", "b"], 3);
        assert!(
            stderr(&out).contains("ERR_DOCUMENT_NON_CONFORMANT") && stderr(&out).contains("OBI-02")
        );
    }
    f.write("b", r#"{"openbindings":"0.3.0"}"#);
    for cmd in ["compat", "merge"] {
        assert!(stderr(&f.run(&[cmd, "a", "b"], 3)).contains("ERR_UNSUPPORTED_VERSION"));
        f.run(&[cmd, "absent", "a"], 2);
        f.run(&[cmd, "-", "-"], 2);
    }
    let deep = "[".repeat(10001) + &"]".repeat(10001);
    for (cmd, status) in [("compat", 4), ("merge", 3)] {
        f.stdin(&[cmd, "a", "-"], &deep, status);
    }
}
#[test]
fn syntax_selection_help_and_remedy_quoting() {
    let f = Files::new();
    f.two(
        doc(json!({})),
        doc(json!({"operation":{"aliases":["alias"]},"other":{}})),
    );
    for cmd in ["compat", "merge"] {
        for option in ["-h", "--help"] {
            let out = f.run(&[cmd, option], 0);
            assert!(!stdout(&out).contains("not implemented"));
            assert!(stdout(&out).contains("Usage:"));
        }
        assert_eq!(
            f.run(&[cmd, "--help"], 0).stdout,
            f.run(&["help", cmd], 0).stdout
        );
    }
    f.run(&["compat", "a", "b", "--dependency", "absent"], 2);
    f.run(
        &[
            "compat",
            "a",
            "b",
            "--dependency",
            "d",
            "--check-as",
            "both",
        ],
        2,
    );
    f.run(
        &["compat", "a", "b", "--dependency", "d", "--operation", "x"],
        2,
    );
    for cmd in ["compat", "merge"] {
        let out = f.run(&[cmd, "a", "b", "--operation", "operatio"], 2);
        assert!(stderr(&out).contains("did you mean operation"));
    }
    f.run(&["merge", "a", "b", "--ours", "--theirs"], 2);
    // merge takes neither --onto nor --check-as (choices 5, 6): a claim is
    // an alias written in the editor, and merge checks as compat's default.
    for option in [&["--onto", "x"][..], &["--check-as", "both"]] {
        let out = f.run(&[&["merge", "a", "b"][..], option].concat(), 2);
        assert!(
            stderr(&out).starts_with(&format!("error: ob merge takes no {} option\n", option[0])),
            "{}",
            stderr(&out)
        );
    }
    // A usage error ends with the syntax hint, as bundle's, init's and
    // fmt's refusals of a URL do (STYLE S4; e2e8-provider C5).
    assert_eq!(
        stderr(&f.run(&["merge", "https://foo.invalid", "b"], 2)),
        "error: the document to change must be a path or -\nhint: ob merge --help shows the syntax\n"
    );
    f.run(&["merge", "-", "b", "-F", "json"], 2);
    let local = "my docs' copy";
    f.json(local, doc(json!({})));
    let r = report(&f.run(
        &[
            "compat",
            local,
            "b",
            "--operation",
            "alias",
            "--operation",
            "operation",
            "-F",
            "json",
        ],
        1,
    ));
    assert_eq!(r["operations"].as_array().unwrap().len(), 1);
    assert_eq!(
        r["operations"][0]["remedies"][0],
        json!({"remedy": "alias", "alias": "operation"})
    );
    let rem = &r["operations"][0]["remedies"][1];
    assert_eq!(rem["remedy"], "merge");
    assert_eq!(rem["argv"][2], local);
    assert_eq!(rem["argv"][6], "--no-bindings");
    assert!(
        rem["command"]
            .as_str()
            .unwrap()
            // A quote in a quoted word, as a POSIX shell, or on Windows
            // PowerShell, writes it.
            .contains(if cfg!(windows) {
                "'my docs'' copy'"
            } else {
                "'my docs'\\'' copy'"
            })
    );
    let r = report(&f.stdin(
        &["compat", "-", "b", "-F", "json"],
        &doc(json!({})).to_string(),
        1,
    ));
    assert!(r["operations"][0].get("remedies").is_none());
}
/// The cut -h prints: usage, first paragraph, arguments, options, examples
/// and the pointer that ends the exit table.
fn summary_cut(page: &str) -> String {
    let lines: Vec<_> = page.lines().collect();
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
    cut.replace(
        "Print help (see a summary with '-h')",
        "Print help (see more with '--help')",
    ) + "\n"
}
/// The command pages match their fixtures and the merge topic explains
/// bindings skipped because the schemas are compatible in one direction.
#[test]
fn help_prints_the_compare_pages() {
    let f = Files::new();
    for (cmd, page) in [
        ("compat", include_str!("fixtures/compare/compat-page.txt")),
        ("merge", include_str!("fixtures/compare/merge-page.txt")),
    ] {
        assert_eq!(stdout(&f.run(&[cmd, "--help"], 0)), page, "{cmd} --help");
        assert_eq!(
            stdout(&f.run(&[cmd, "-h"], 0)),
            summary_cut(page),
            "{cmd} -h"
        );
        for retired in ["value contract", "described component", "exits 4, not 1"] {
            assert!(!page.contains(retired), "{cmd}: {retired}");
        }
    }
    let merging = f.run(&["help", "merging"], 0);
    assert!(stdout(&merging).contains("bindingsSkipped"));
    assert!(stdout(&merging).contains("work on a separate copy"));
    assert!(stdout(&merging).contains("other operations of <obi> use too"));
    assert!(stdout(&merging).contains("Check the target of each binding"));
    assert!(!stdout(&merging).contains("--replace"));
    let topic = f.run(&["help", "exit-codes"], 0);
    assert!(!stdout(&topic).contains("warns when that hides a definite no"));
}
#[test]
fn sdk_roles_skipped_slots_errors_and_dominance() {
    let f = Files::new();
    let mut a = doc(
        json!({"local":{"aliases":["public"],"input":{"type":"number"},"output":{"$ref":"https://absent.invalid/out"}},"both":{"input":{"type":"string"}},"empty":{}}),
    );
    a["dependencies"] = json!({"d":{"operation":"both"}});
    a["sources"] = json!({"s":{"kind":"k"}});
    a["bindings"] = json!({"b":{"operation":"both","source":"s"}});
    let b = doc(
        json!({"public":{"input":{"type":"string"},"output":{"type":"string"}},"both":{"input":{"type":"number"}},"empty":{"output":{"$ref":"https://missing.invalid"}}}),
    );
    f.two(a, b);
    let r = report(&f.run(
        &["compat", "a", "b", "--check-as", "realized", "-F", "json"],
        1,
    ));
    // In the shared contract's order (both, empty, public), input first.
    let ops = r["operations"].as_array().unwrap();
    assert_eq!(ops[0]["checkedAs"], json!(["realized", "consumed"]));
    assert_eq!(ops[0]["issues"].as_array().unwrap().len(), 2);
    assert_eq!(ops[1]["verdict"], "compatible");
    assert_eq!(ops[1]["issues"], json!([]));
    assert_eq!(ops[2]["verdict"], "incompatible");
    assert_eq!(ops[2]["issues"][0]["issue"], "input-incompatible");
    assert_eq!(ops[2]["issues"][1]["issue"], "comparison-error");
    f.two(
        doc(json!({"x":{"input":{"$ref":"#/operations/x/input"}}})),
        doc(json!({"x":{"input":{"type":"string"}}})),
    );
    let r = report(&f.run(&["compat", "a", "b", "-F", "json"], 4));
    assert_eq!(r["operations"][0]["verdict"], "indeterminate");
    assert_eq!(r["verdict"], "indeterminate");
    assert!(
        r["operations"][0]["issues"][0]["detail"]
            .as_str()
            .unwrap()
            .contains("cycle")
    );
}
// The interfaces' reference-cycle fixtures use a comment whose replies
// are themselves comments. Each document may name the schema differently.
fn comment_document(name: &str) -> Value {
    let reference = json!({"$ref":format!("#/schemas/{name}")});
    let mut document = doc(json!({"postComment":{"input":reference}}));
    document["schemas"][name] = json!({
        "type":"object", "properties":{
            "text":{"type":"string"}, "replies":{"type":"array","items":reference}
        }, "required":["text"]
    });
    document
}

#[test]
fn compat_accepts_an_unchanged_recursive_schema_even_when_renamed() {
    let f = Files::new();
    for name in ["Comment", "Reply"] {
        f.two(comment_document(name), comment_document("Comment"));
        let r = report(&f.run(&["compat", "a", "b", "-F", "json"], 0));
        assert_eq!(r["operations"][0]["verdict"], "compatible");
        assert_eq!(r["operations"][0]["issues"], json!([]));
    }
}

#[test]
fn compat_reports_where_a_changed_recursive_schema_closes_the_cycle() {
    let f = Files::new();
    let old = comment_document("Comment");
    let mut new = old.clone();
    new["schemas"]["Comment"]
        .as_object_mut()
        .unwrap()
        .remove("required");
    f.two(new, old);
    let r = report(&f.run(
        &["compat", "a", "b", "--check-as", "realized", "-F", "json"],
        4,
    ));
    let op = &r["operations"][0];
    assert_eq!(op["verdict"], "indeterminate");
    let issue = &op["issues"][0];
    assert_eq!(issue["issue"], "reference-cycle");
    assert_eq!(issue["slot"], "input");
    assert_eq!(issue["pointer"], "/properties/replies/items");
    assert!(
        issue["detail"]
            .as_str()
            .unwrap()
            .contains("reference-cycle"),
        "{issue}"
    );
    let out = f.run(&["merge", "a", "b", "-F", "json"], 3);
    assert!(stderr(&out).contains("reference-cycle: a reference closes a cycle"));
    assert!(
        report(&out)["conflicts"][0]["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue["issue"] == "reference-cycle")
    );
}

/// An external schema is an error ob names (choice 33): the document and
/// the URI, with the command that embeds it, in text, JSON and merge.
#[test]
fn external_schema_error_names_the_resource() {
    let f = Files::new();
    f.json(
        "c.json",
        json!({"openbindings":"0.2.0","name":"C","version":"1.0.0",
            "operations":{"c":{"input":{"$ref":"https://example.com/s.json"}}}}),
    );
    f.json(
        "i.json",
        json!({"openbindings":"0.2.0","name":"I","version":"1.0.0",
            "operations":{"c":{"input":{"type":"object"}}}}),
    );
    let cause = "c.json references the external schema https://example.com/s.json at /operations/c/input/$ref, and ob does not fetch it";
    let out = f.run(&["compat", "i.json", "c.json"], 4);
    assert!(
        stdout(&out).contains(&format!(
            "\n  the comparison gives no verdict for callers of c.json served by i.json (checked as realized):\n    input: {cause}\n"
        )),
        "{}",
        stdout(&out)
    );
    assert_eq!(stderr(&out), "hint: ob bundle c.json embeds it\n");
    let r = report(&f.run(&["compat", "i.json", "c.json", "-F", "json"], 4));
    assert_eq!(r["operations"][0]["issues"][0]["issue"], "comparison-error");
    assert_eq!(r["operations"][0]["issues"][0]["detail"], cause);
    assert_eq!(
        r["operations"][0]["issues"][0]["locations"],
        json!([{"document":"c.json","pointer":"/operations/c/input/$ref","line":1,"column":71,"offset":70}])
    );
    let out = f.run(&["merge", "i.json", "c.json"], 3);
    assert!(stderr(&out).contains(&format!("\n    input: {cause}\n")));
    assert!(stderr(&out).contains("\nhint: ob bundle c.json embeds it\n"));
}
/// The address in a reference can hold a password. No comparison or merge
/// shows it, whether the document lacks the schema or has it under that `$id`.
#[test]
fn a_reference_is_named_without_the_password_in_it() {
    let f = Files::new();
    let at = "https://me:pass-1@schemas.example/s.json";
    let refers = doc(json!({"c":{"input":{"$ref":at}}}));
    let shown = "https://schemas.example [userinfo removed]";
    let says = |args: &[&str], code: i32, cause: &str| {
        let out = f.run(args, code);
        let said = [stdout(&out), stderr(&out)].concat();
        assert!(said.contains(cause), "{said}");
        assert!(!said.contains("pass-1") && !said.contains("me:"), "{said}");
    };

    f.two(
        doc(json!({"c":{"input":{"type":"object"}}})),
        refers.clone(),
    );
    let lacks = format!("b references the external schema {shown} at /operations/c/input/$ref");
    says(&["compat", "a", "b"], 4, &lacks);
    says(&["compat", "a", "b", "-F", "json"], 4, &lacks);
    says(&["merge", "a", "b"], 3, &lacks);

    let named = |kind: &str| json!({"T":{"$id":at,"type":kind}});
    let captures = doc(json!({"existing":{"input":{"$id":at,"type":"string"}}}));
    f.two(captures, refers.clone());
    let target = format!("cannot keep an identical target for reference {shown}");
    says(&["merge", "a", "b"], 3, &target);

    let mut ours = doc(json!({"other":{}}));
    ours["schemas"] = named("string");
    let mut from = refers;
    from["schemas"] = named("number");
    f.two(ours, from);
    says(&["merge", "a", "b"], 3, &format!("which {shown} reaches"));
    let kept = format!("cannot keep an identical target for {shown} in a");
    says(&["merge", "a", "b", "--ours"], 3, &kept);
}
#[test]
fn dependency_uses_any_correspondence_and_any_matching_kind() {
    let f = Files::new();
    let mut c = doc(json!({"contract":{"aliases":["second","third"],"input":{"type":"string"}}}));
    c["dependencies"] = json!({"d":{"operation":"contract","kinds":["grpc"]}});
    let mut a = doc(
        json!({"one":{"aliases":["contract"],"input":{"type":"number"}},"second":{"input":{"type":"string","pattern":"a"}},"third":{"input":{"type":"string"}}}),
    );
    a["sources"] = json!({"g":{"kind":"grpc"},"h":{"kind":"http"}});
    a["bindings"] = json!({"one.grpc":{"operation":"one","source":"g"},"second.grpc":{"operation":"second","source":"g"},"third.grpc":{"operation":"third","source":"g"}});
    f.two(a.clone(), c.clone());
    let cmd = ["compat", "a", "b", "--dependency", "d", "-F", "json"];
    let r = report(&f.run(&cmd, 0));
    assert_eq!(r["verdict"], "incompatible");
    assert_eq!(r["dependency"]["answer"], "serves");
    assert_eq!(r["operations"][1]["identifiedBy"], "key");
    a["bindings"]["third.grpc"]["source"] = json!("h");
    f.json("a", a.clone());
    let r = report(&f.run(&cmd, 4));
    assert_eq!(r["dependency"]["answer"], "no-verdict");
    a["bindings"]["second.grpc"]["source"] = json!("h");
    f.json("a", a);
    let r = report(&f.run(&cmd, 1));
    assert_eq!(r["dependency"]["answer"], "cannot-serve");
    c["dependencies"]["d"]
        .as_object_mut()
        .unwrap()
        .remove("kinds");
    f.json("b", c);
    let r = report(&f.run(&cmd, 0));
    assert!(r["dependency"].get("kinds").is_none());
    f.json("a", doc(json!({})));
    let out = f.run(&cmd, 1);
    assert!(out.stderr.is_empty());
    assert!(report(&out)["operations"][0].get("remedies").is_none());
}

// What compat did not compare, in the report only (choice 73): the panel's
// probe documents, Notes 1.0.0 and the 2.0.0 that drops getNote's alias
// fetchNote, states no output for revoke and adds listNotes.
const NOTES_OLD: &str = include_str!("fixtures/compare/notes-old.obi.json");
const NOTES_NEW: &str = include_str!("fixtures/compare/notes-new.obi.json");
const NOTES_SVC: &str = include_str!("fixtures/compare/notes-svc.obi.json");
impl Files {
    fn notes() -> Self {
        let f = Self::new();
        f.write("old.obi.json", NOTES_OLD);
        f.write("new.obi.json", NOTES_NEW);
        f.write("svc.obi.json", NOTES_SVC);
        f
    }
}

/// A published name the operation does not carry is a note, never an
/// issue: one carried name is the claim (spec 5.1), so the verdict stays.
#[test]
fn a_row_names_each_published_name_the_operation_does_not_carry() {
    let f = Files::notes();
    let out = f.run(&["compat", "new.obi.json", "old.obi.json"], 0);
    assert!(
        stdout(&out).contains(
            "getNote          getNote     key             realized, consumed   compatible\n  \
             getNote does not carry fetchNote, which old.obi.json publishes for it\nrevoke"
        ),
        "{}",
        stdout(&out)
    );
    let r = report(&f.run(&["compat", "new.obi.json", "old.obi.json", "-F", "json"], 0));
    assert_eq!(r["verdict"], "compatible");
    assert_eq!(r["operations"][0]["namesNotCarried"], json!(["fetchNote"]));
    assert_eq!(r["operations"][0]["issues"], json!([]));
    assert_eq!(r["operations"][1]["namesNotCarried"], json!([]));
    // Identified by an alias, the key and the other aliases are not
    // carried, in the shared contract's order; a missing operation's entry
    // has no such member.
    f.two(
        doc(json!({"fetch":{"aliases":["fetchNote"]}})),
        doc(json!({"getNote":{"aliases":["readNote","fetchNote","loadNote"]},"gone":{}})),
    );
    let out = f.run(&["compat", "a", "b"], 1);
    assert!(
        stdout(&out).contains(
            "  fetch does not carry getNote, readNote or loadNote, which b publishes for it\n"
        ),
        "{}",
        stdout(&out)
    );
    let r = report(&f.run(&["compat", "a", "b", "-F", "json"], 1));
    assert_eq!(
        r["operations"][0]["namesNotCarried"],
        json!(["getNote", "readNote", "loadNote"])
    );
    assert!(r["operations"][1].get("namesNotCarried").is_none());
}

/// A slot only one operation states a schema for is skipped with no finding
/// (the profile's suppression); the row says so, once whatever the sides
/// checked, naming the document that states none. A slot neither states
/// gets no note.
#[test]
fn a_row_names_each_slot_only_one_document_states() {
    let f = Files::notes();
    let cmd = ["compat", "new.obi.json", "old.obi.json"];
    let out = f.run(&cmd, 0);
    assert!(
        stdout(&out).contains(
            "revoke           revoke      key             realized, consumed   compatible\n  \
             output not compared: new.obi.json states no output schema\n\n"
        ),
        "{}",
        stdout(&out)
    );
    let r = report(&f.run(&[&cmd[..], &["-F", "json"]].concat(), 0));
    assert_eq!(r["verdict"], "compatible");
    assert_eq!(r["operations"][0]["notCompared"], json!([]));
    assert_eq!(
        r["operations"][1]["notCompared"],
        json!([{"slot": "output", "document": "new.obi.json"}])
    );
    assert_eq!(r["operations"][1]["issues"], json!([]));
    // The other way round, the shared contract states none; a missing
    // operation's entry has no such member.
    f.two(
        doc(json!({"x":{"input":{"type":"string"}},"y":{}})),
        doc(json!({"x":{"output":{"type":"string"}},"y":{},"gone":{}})),
    );
    let out = f.run(&["compat", "a", "b"], 1);
    assert!(
        stdout(&out).contains(
            "  input not compared: b states no input schema\n  \
             output not compared: a states no output schema\ny "
        ),
        "{}",
        stdout(&out)
    );
    // The rows are gone, x and y, as b holds them.
    let r = report(&f.run(&["compat", "a", "b", "-F", "json"], 1));
    assert!(r["operations"][0].get("notCompared").is_none());
    assert_eq!(
        r["operations"][1]["notCompared"],
        json!([{"slot": "input", "document": "b"}, {"slot": "output", "document": "a"}])
    );
    assert_eq!(r["operations"][2]["notCompared"], json!([]));
}

/// <obi>'s operations that no published name of the shared contract
/// identifies are listed after the table, apart from the result, in <obi>'s
/// order: never checked, never counted. --operation and --dependency check
/// part of the shared contract, so neither the line nor the member appears.
#[test]
fn operations_no_published_name_identifies_are_listed_apart() {
    let f = Files::notes();
    let cmd = ["compat", "new.obi.json", "old.obi.json"];
    let out = f.run(&cmd, 0);
    assert!(
        stdout(&out).ends_with(
            "  output not compared: new.obi.json states no output schema\n\n\
             not in old.obi.json: listNotes\n\n\
             verdict: compatible (2 compatible; 1 slot not compared; 2 have no binding)\n"
        ),
        "{}",
        stdout(&out)
    );
    let r = report(&f.run(&[&cmd[..], &["-F", "json"]].concat(), 0));
    assert_eq!(r["additionalOperations"], json!(["listNotes"]));
    for extra in [&["--operation", "revoke"][..], &["--check-as", "realized"]] {
        let r = report(&f.run(&[&cmd[..], extra, &["-F", "json"]].concat(), 0));
        assert_eq!(
            r.get("additionalOperations").is_some(),
            extra[0] == "--check-as"
        );
    }
    let out = f.run(&[&cmd[..], &["--operation", "revoke"]].concat(), 0);
    assert!(!stdout(&out).contains("not in"));
    let mut old: Value = serde_json::from_str(NOTES_OLD).unwrap();
    old["dependencies"] = json!({"notes": {"operation": "getNote"}});
    f.json("old.obi.json", old);
    let dependency = [&cmd[..], &["--dependency", "notes"]].concat();
    assert!(!stdout(&f.run(&dependency, 1)).contains("not in"));
    let r = report(&f.run(&[&dependency[..], &["-F", "json"]].concat(), 1));
    assert!(r.get("additionalOperations").is_none());
    // An alias identifies as a key does; with none left over, the member is
    // empty and the line absent. Past 20 keys, the count of the rest.
    let out = f.run(&["compat", "old.obi.json", "new.obi.json"], 1);
    assert!(!stdout(&out).contains("not in"), "{}", stdout(&out));
    let mut ops = serde_json::Map::new();
    for i in 0..23 {
        ops.insert(format!("op{i:02}"), json!({}));
    }
    ops.insert("kept".into(), json!({"aliases": ["shared"]}));
    f.two(doc(Value::Object(ops)), doc(json!({"shared": {}})));
    let out = f.run(&["compat", "a", "b"], 0);
    let listed: Vec<String> = (0..20).map(|i| format!("op{i:02}")).collect();
    assert!(
        stdout(&out).contains(&format!("\nnot in b: {} and 3 more\n", listed.join(", "))),
        "{}",
        stdout(&out)
    );
    let r = report(&f.run(&["compat", "a", "b", "-F", "json"], 0));
    assert_eq!(r["additionalOperations"].as_array().unwrap().len(), 23);
    f.two(
        doc(json!({"kept": {"aliases": ["shared"]}})),
        doc(json!({"shared": {}})),
    );
    let r = report(&f.run(&["compat", "a", "b", "-F", "json"], 0));
    assert_eq!(r["additionalOperations"], json!([]));
}

/// In a document with bindings, an operation with none is one it does not
/// serve: the row says so with the operation as its subject, and the hints
/// name the two ways to bind it, a pull, which binds what a source offers
/// under one of its names, then the editor, each once whatever the number
/// of rows (choice 74). Verdict and exit status stay; JSON keeps unbound.
#[test]
fn an_unbound_operation_of_a_bound_document_is_noted_with_one_hint() {
    let f = Files::notes();
    let cmd = ["compat", "svc.obi.json", "old.obi.json"];
    let out = f.run(&cmd, 0);
    assert!(
        stdout(&out).contains(
            "revoke           revoke      key             realized, consumed   compatible\n  \
             revoke has no binding in svc.obi.json\n"
        ),
        "{}",
        stdout(&out)
    );
    assert!(!stdout(&out).contains("getNote has no binding"));
    assert_eq!(
        stderr(&out),
        "hint: ob source pull svc.obi.json binds it when a source offers it under one of its names\n\
         hint: or write a binding for revoke in your editor; ob help obi shows the smallest binding\n"
    );
    let r = report(&f.run(&[&cmd[..], &["-F", "json"]].concat(), 0));
    assert_eq!(r["operations"][1]["unbound"], true);
    assert!(f.run(&[&cmd[..], &["-q"]].concat(), 0).stderr.is_empty());
    // A document on standard input is pulled as its placeholder (STYLE S6).
    let out = f.stdin(&["compat", "-", "old.obi.json"], NOTES_SVC, 0);
    assert!(
        stderr(&out).starts_with(
            "hint: ob source pull '<obi>' binds it when a source offers it under one of its names\n"
        ),
        "{}",
        stderr(&out)
    );
    // Two unbound rows, one hint each.
    let mut a = doc(json!({"x":{},"y":{},"z":{}}));
    a["sources"] = json!({"s":{"kind":"k"}});
    a["bindings"] = json!({"x.s":{"operation":"x","source":"s"}});
    f.two(a, doc(json!({"x":{},"y":{},"z":{}})));
    let out = f.run(&["compat", "a", "b"], 0);
    assert_eq!(stdout(&out).matches(" has no binding in a\n").count(), 2);
    assert_eq!(
        stderr(&out),
        "hint: ob source pull a binds each operation that has none when a source offers it under one of its names\n\
         hint: or write a binding in your editor for each operation that has none; ob help obi shows the smallest binding\n"
    );
    // A document with no bindings serves nothing yet: no note, no hint.
    let out = f.run(&["compat", "new.obi.json", "old.obi.json"], 0);
    assert!(!stdout(&out).contains("has no binding"));
    assert!(out.stderr.is_empty());
}

/// In a document with bindings, the verdict line counts the identified
/// operations that have none, each once, after the profile's counts, which
/// with the exit status stay the profile's (choice 74). A document with no
/// bindings at all, such as a contract beside its next version, prints no
/// count, and with --dependency the answer line replaces the verdict line.
#[test]
fn the_verdict_line_counts_the_operations_with_no_binding() {
    let f = Files::sample();
    let merge = [
        "merge",
        "tasks.obi.json",
        "acme-tasks.obi.json",
        "--operation",
        DELETE,
        "--no-bindings",
    ];
    f.run(&merge, 0);
    let out = f.run(&["compat", "tasks.obi.json", "acme-tasks.obi.json"], 1);
    assert!(
        stdout(&out).ends_with(
            "\nverdict: incompatible (2 compatible, 1 incompatible; 1 has no binding)\n"
        ),
        "{}",
        stdout(&out)
    );
    // x carries the names of p and q, so two rows note it and it counts once.
    let mut a = doc(json!({"x":{"aliases":["p","q"]},"y":{},"z":{},"w":{}}));
    a["sources"] = json!({"s":{"kind":"k"}});
    a["bindings"] = json!({"w.s":{"operation":"w","source":"s"}});
    f.two(a, doc(json!({"p":{},"q":{},"y":{},"z":{}})));
    let out = f.run(&["compat", "a", "b"], 0);
    assert_eq!(stdout(&out).matches("  x has no binding in a\n").count(), 2);
    assert!(
        stdout(&out).ends_with("\nverdict: compatible (4 compatible; 3 have no binding)\n"),
        "{}",
        stdout(&out)
    );
    // A document with no bindings at all is counted too, though its rows
    // and hints say nothing of binding (choice 79).
    f.two(doc(json!({"p":{},"q":{}})), doc(json!({"p":{},"q":{}})));
    let out = f.run(&["compat", "a", "b"], 0);
    assert!(
        stdout(&out).ends_with("\nverdict: compatible (2 compatible; 2 have no binding)\n"),
        "{}",
        stdout(&out)
    );
    assert!(!stdout(&out).contains("has no binding in") && stderr(&out).is_empty());
    let mut a = doc(json!({"x":{},"w":{}}));
    a["sources"] = json!({"s":{"kind":"k"}});
    a["bindings"] = json!({"w.s":{"operation":"w","source":"s"}});
    let mut b = doc(json!({"x":{}}));
    b["dependencies"] = json!({"d":{"operation":"x"}});
    f.two(a, b);
    let out = f.run(&["compat", "a", "b", "--dependency", "d"], 1);
    assert!(!stdout(&out).contains("verdict:"), "{}", stdout(&out));
    assert!(!stdout(&out).contains("have no binding"));
}

/// With --operation, the report is headed with how many of the shared
/// contract's operations it checked, so a partial run never reads as a
/// whole one (choice 79).
#[test]
fn a_partial_check_says_how_many_operations_it_checked() {
    let f = Files::new();
    f.two(
        doc(json!({"x":{},"y":{},"z":{}})),
        doc(json!({"x":{"aliases":["ex"]},"y":{},"z":{}})),
    );
    let head = |argv: &[&str]| stdout(&f.run(argv, 0)).lines().next().unwrap().to_owned();
    assert_eq!(
        head(&["compat", "a", "b", "--operation", "ex", "--operation", "y"]),
        "b: 2 of 3 operations, profile OB-2020-12 0.1"
    );
    assert_eq!(
        head(&["compat", "a", "b"]),
        "b: 3 operations, profile OB-2020-12 0.1"
    );
    f.json("a", doc(json!({"y":{}})));
    let selected = ["compat", "a", "b", "--operation", "ex"];
    let out = f.run(&selected, 1);
    assert!(stdout(&out).contains("no operation of a carries x or ex"));
    let r = report(&f.run(&[&selected[..], &["-F", "json"]].concat(), 1));
    let rows = r["operations"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["issues"][0]["issue"], "missing");
    assert_eq!(rows[0]["verdict"], "incompatible");
}

/// --dependency names a dependency of the second document. Where only the
/// first declares it, the arguments were given the other way round, and the
/// hint gives the command in the order the check needs. A missing operation
/// names every published name it was looked for by (choice 79).
#[test]
fn a_dependency_the_other_document_declares_hints_the_order() {
    let f = Files::new();
    let mut shop = doc(json!({"refund":{"aliases":["pay.refund"]}}));
    shop["dependencies"] = json!({"refunder":{"operation":"refund"}});
    f.json("shop file", shop);
    f.json("alder", doc(json!({"other":{}})));
    let out = f.run(
        &["compat", "shop file", "alder", "--dependency", "refunder"],
        2,
    );
    assert_eq!(
        stderr(&out),
        "error: no dependency named \"refunder\" in alder\nhint: shop file declares refunder; give it second: ob compat alder 'shop file' --dependency refunder\n"
    );
    let out = f.run(
        &["compat", "alder", "shop file", "--dependency", "refunder"],
        1,
    );
    let missing = "no operation of alder carries refund or pay.refund";
    assert!(
        stdout(&out).contains(&format!(
            "\n  {missing}. shop file consumes this operation without offering a binding\n"
        )),
        "{}",
        stdout(&out)
    );
    assert!(stdout(&out).contains(&format!("because {missing}\n")));
    let r = report(&f.run(
        &[
            "compat",
            "alder",
            "shop file",
            "--dependency",
            "refunder",
            "-F",
            "json",
        ],
        1,
    ));
    assert_eq!(r["operations"][0]["issues"][0]["detail"], missing);
}

/// The verdict line counts the slots only one document states, each once
/// for its operation whatever the sides checked, before the operations with
/// no binding (choice 76). The profile skips such a slot, so the verdict,
/// the exit status and -q stay, and JSON has notCompared already; nothing
/// is counted at zero.
#[test]
fn the_verdict_line_counts_the_slots_not_compared() {
    let f = Files::new();
    let ends = |out: &Output, line: &str| {
        assert!(
            stdout(out).ends_with(&format!("\n\n{line}\n")),
            "{}",
            stdout(out)
        );
    };
    let both = json!({"input":{"type":"string"},"output":{"type":"integer"}});
    f.two(doc(json!({"x":{}})), doc(json!({"x": both})));
    let cmd = ["compat", "a", "b"];
    let out = f.run(&cmd, 0);
    assert!(stdout(&out).contains("   realized, consumed   compatible\n"));
    ends(
        &out,
        "verdict: compatible (1 compatible; 2 slots not compared; 1 has no binding)",
    );
    let quiet = f.run(&["compat", "a", "b", "-q"], 0);
    assert!(quiet.stdout.is_empty() && quiet.stderr.is_empty());
    let r = report(&f.run(&["compat", "a", "b", "-F", "json"], 0));
    assert_eq!(r["verdict"], "compatible");
    assert_eq!(
        r["operations"][0]["notCompared"],
        json!([{"slot": "input", "document": "a"}, {"slot": "output", "document": "a"}])
    );
    // One slot, whichever document states it; before the operations with no
    // binding; none where both state the slots or neither does.
    let mut a = doc(json!({"x":{"input":{"type":"string"}},"w":{}}));
    f.two(a.clone(), doc(json!({"x":{},"w":{}})));
    ends(
        &f.run(&cmd, 0),
        "verdict: compatible (2 compatible; 1 slot not compared; 2 have no binding)",
    );
    a["sources"] = json!({"s":{"kind":"k"}});
    a["bindings"] = json!({"w.s":{"operation":"w","source":"s"}});
    f.json("a", a.clone());
    ends(
        &f.run(&cmd, 0),
        "verdict: compatible (2 compatible; 1 slot not compared; 1 has no binding)",
    );
    f.json("b", doc(json!({"x":{"input":{"type":"string"}},"w":{}})));
    ends(
        &f.run(&cmd, 0),
        "verdict: compatible (2 compatible; 1 has no binding)",
    );
    // A verdict that is not compatible counts them too.
    f.two(
        doc(json!({"x":{"input":{"type":"string"}},"y":{}})),
        doc(json!({"x":{"input":{"type":"number"}},"y":{"output":{"type":"string"}}})),
    );
    ends(
        &f.run(&cmd, 1),
        "verdict: incompatible (1 compatible, 1 incompatible; 1 slot not compared; 2 have no binding)",
    );
}

/// A candidate serves when its comparison is compatible, which a slot that
/// was not compared does not show: the answer names each (choice 76).
#[test]
fn an_answer_that_serves_names_the_slots_not_compared() {
    let f = Files::new();
    let mut a = doc(json!({"op":{}}));
    a["sources"] = json!({"s":{"kind":"k"}});
    a["bindings"] = json!({"op.s":{"operation":"op","source":"s"}});
    f.json("a", a.clone());
    let string = json!({"type":"string"});
    for (stated, said) in [
        (json!({}), ""),
        (json!({"input": string}), " (input not compared)"),
        (json!({"output": string}), " (output not compared)"),
        (
            json!({"input": string, "output": string}),
            " (input and output not compared)",
        ),
    ] {
        let mut b = doc(json!({"op": stated}));
        b["dependencies"] = json!({"d":{"operation":"op"}});
        f.json("b", b);
        let cmd = ["compat", "a", "b", "--dependency", "d"];
        let out = f.run(&cmd, 0);
        assert!(
            stdout(&out).ends_with(&format!("\n\nanswer: op serves d, through op.s{said}\n")),
            "{}",
            stdout(&out)
        );
        assert!(!stdout(&out).contains("verdict:"));
        let r = report(&f.run(&[&cmd[..], &["-F", "json"]].concat(), 0));
        assert_eq!(r["dependency"]["answer"], "serves");
    }
    // An answer that does not serve says why it does not, and nothing else.
    let mut b = doc(json!({"op":{"input": string}}));
    b["dependencies"] = json!({"d":{"operation":"op","kinds":["other"]}});
    f.json("b", b);
    let out = f.run(&["compat", "a", "b", "--dependency", "d"], 1);
    assert!(
        stdout(&out).ends_with(
            "answer: no operation can serve d, because no binding of op meets the kinds\n"
        ),
        "{}",
        stdout(&out)
    );
}

/// JSON unbound is true when the operation has no bindings, whether or not
/// a dependency consumes it, as the interfaces use the word (choices 5, 74).
/// The row note, the verdict line's count and the hints to bind cover only
/// an operation with no binding that no dependency consumes: a consumed one
/// is checked as the document's own call, where a binding plays no part.
/// --check-as keeps the same test, so its hint is never offered for a
/// consumed one either.
#[test]
fn unbound_means_no_bindings_whether_or_not_a_dependency_consumes_it() {
    let f = Files::new();
    let mut a = doc(json!({"x":{"input":{"type":"string"}},"w":{}}));
    a["sources"] = json!({"s":{"kind":"k"}});
    a["bindings"] = json!({"w.s":{"operation":"w","source":"s"}});
    a["dependencies"] = json!({"d":{"operation":"x"}});
    f.two(a, doc(json!({"x":{"input":{"type":"number"}}})));
    let out = f.run(&["compat", "a", "b"], 1);
    assert!(
        stdout(&out).contains(
            "x                x           key             consumed     incompatible\n  \
             this breaks callers of a served by b (checked as consumed):\n"
        ),
        "{}",
        stdout(&out)
    );
    assert!(!stdout(&out).contains("has no binding"), "{}", stdout(&out));
    assert!(
        stdout(&out).ends_with("\nverdict: incompatible (1 incompatible)\n"),
        "{}",
        stdout(&out)
    );
    assert!(out.stderr.is_empty(), "{}", stderr(&out));
    let r = report(&f.run(&["compat", "a", "b", "-F", "json"], 1));
    assert_eq!(r["operations"][0]["checkedAs"], json!(["consumed"]));
    assert_eq!(r["operations"][0]["unbound"], true);
}

#[test]
fn merge_transitive_schema_closure_ignores_opaque_data_and_unused_maps() {
    let f = Files::new();
    f.write("a"," \n{\r\n  \"openbindings\" : \"0.2.0\",\r\n  \"x-raw\": [1e5, 1.000, \"\\u0031\"],\r\n  \"operations\": {}\r\n}\t\n");
    let mut b = doc(json!({"x":{"input":{"$ref":"#/schemas/A"}},"unused":{}}));
    b["schemas"] = json!({"A":{"$ref":"schema:b#thing"},"B":{"$id":"schema:b","$anchor":"thing","type":"string","x-data":{"$ref":"#/schemas/Unused"}},"Unused":{"type":"null"}});
    b["sources"] =
        json!({"s":{"kind":"k","data":{"$ref":"#/schemas/Unused"}},"other":{"kind":"q"}});
    b["bindings"] = json!({"x.b":{"operation":"x","source":"s","data":{"$ref":"#/schemas/Unused"}},"unused.b":{"operation":"unused","source":"other"}});
    b["dependencies"] = json!({"d":{"operation":"x"}});
    f.json("b", b);
    let original = f.read("a");
    let cmd = ["merge", "a", "b", "--operation", "x", "-F", "json"];
    let preview = report(&f.run(&[&cmd[..], &["--dry-run"]].concat(), 0));
    assert_eq!(f.read("a"), original);
    assert_eq!(preview["applied"], false);
    let r = report(&f.run(&cmd, 0));
    assert_eq!(r["applied"], true);
    assert_eq!(r["patch"], preview["patch"]);
    let written = f.read("a");
    assert!(written.contains(r#""x-raw": [1e5, 1.000, "\u0031"]"#));
    assert!(written.starts_with(" \n{\r\n"));
    assert!(written.ends_with("}\t\n"));
    let got: Value = serde_json::from_str(&written).unwrap();
    assert!(got["operations"].get("unused").is_none());
    assert!(got.get("dependencies").is_none());
    assert_eq!(got["schemas"].as_object().unwrap().len(), 2);
    assert!(got["schemas"].get("Unused").is_none());
    assert_eq!(got["sources"].as_object().unwrap().len(), 1);
    assert_eq!(
        got["bindings"]["x.b"]["data"],
        json!({"$ref":"#/schemas/Unused"})
    );
    for location in r["added"].as_array().unwrap() {
        let pointer = location["pointer"].as_str().unwrap();
        let offset = location["offset"].as_u64().unwrap() as usize;
        assert!(got.pointer(pointer).is_some());
        assert!(written[offset..].starts_with('{'));
    }
    let original = doc(json!({})).to_string();
    let out = f.stdin(
        &["merge", "-", "b", "--operation", "x", "--no-bindings"],
        &original,
        0,
    );
    let filtered = report(&out);
    assert!(filtered.get("sources").is_none() && filtered.get("bindings").is_none());
    let no = f.run(&cmd, 0);
    let r = report(&no);
    assert_eq!(r["change"], "no-change");
    assert_eq!(r["patch"], json!([]));
    assert!(stderr(&no).contains("no change"));
}
#[test]
fn merge_protects_copied_references_and_transitive_local_users() {
    let f = Files::new();
    let mut a = doc(json!({"reader":{"input":{"$ref":"#/schemas/Wrapper"}}}));
    a["schemas"] = json!({"Wrapper":{"$ref":"#/schemas/Id"},"Id":{"type":"number"}});
    let mut b = doc(json!({"new":{"input":{"$ref":"#/schemas/Id"}}}));
    b["schemas"] = json!({"Id":{"type":"string"}});
    f.two(a.clone(), b.clone());
    let before = f.read("a");
    let cmd = ["merge", "a", "b", "--operation", "new"];
    for (args, required) in [
        (&[][..], "conflicts"),
        (&["--ours"][..], "#/schemas/Id"),
        (&["--theirs"][..], "reader"),
    ] {
        let out = f.run(&[&cmd[..], args].concat(), 3);
        assert!(stderr(&out).contains(required));
        assert!(stderr(&out).contains("in your editor, with the references to it"));
        assert_eq!(f.read("a"), before);
    }
    a["operations"] = json!({});
    f.json("a", a);
    let r = report(&f.run(&[&cmd[..], &["--theirs", "-F", "json"]].concat(), 0));
    assert_eq!(r["replaced"][0]["pointer"], "/schemas/Id");
    // Identical by SDK normalization, even with different stored content.
    b["schemas"]["Id"] = json!({"type":["string"],"description":"updated annotation"});
    f.json("b", b);
    f.run(&[&cmd[..], &["--ours"]].concat(), 0);
}
#[test]
fn merge_checks_reference_targets_across_operations_and_embedded_ids() {
    let f = Files::new();
    let mut b = doc(
        json!({"copy":{"input":{"$ref":"#/operations/carrier/output"}},"carrier":{"output":{"type":"string","$id":"schema:id"}}}),
    );
    f.two(
        doc(json!({"carrier":{"output":{"type":"number"}}})),
        b.clone(),
    );
    let cmd = ["merge", "a", "b", "--operation", "copy"];
    let out = f.run(&cmd, 3);
    assert!(stderr(&out).contains("#/operations/carrier/output"));
    assert!(stderr(&out).contains("--operation carrier"));
    let out = f.run(
        &[&cmd[..], &["--operation", "carrier", "--ours"]].concat(),
        3,
    );
    assert!(stderr(&out).contains("#/operations/carrier/output"));
    f.run(
        &[&cmd[..], &["--operation", "carrier", "--theirs"]].concat(),
        0,
    );
    b["operations"]["copy"]["input"] = json!({"$ref":"schema:id"});
    f.two(
        doc(json!({"moved":{"input":{"$id":"schema:id","type":"string"}}})),
        b.clone(),
    );
    f.run(&cmd, 0);
    f.two(
        doc(json!({"moved":{"input":{"$id":"schema:id","type":"number"}}})),
        b,
    );
    let out = f.run(&cmd, 3);
    assert!(stderr(&out).contains("schema:id"));
}
#[test]
fn merge_checks_recursive_targets_across_operations() {
    let f = Files::new();
    let mut incoming = comment_document("Comment");
    incoming["operations"]["copy"] = json!({"input":{"$ref":"#/operations/postComment/input"}});
    let ours = comment_document("Reply");
    f.two(ours.clone(), incoming.clone());
    let cmd = ["merge", "a", "b", "--operation", "copy"];
    f.run(&cmd, 0);
    let merged: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert_eq!(merged["operations"]["copy"], incoming["operations"]["copy"]);
    assert_eq!(
        merged["operations"]["postComment"],
        ours["operations"]["postComment"]
    );

    let mut changed = ours;
    changed["schemas"]["Reply"]["properties"]["text"]["type"] = json!("integer");
    f.two(changed, incoming);
    assert!(stderr(&f.run(&cmd, 3)).contains("#/operations/postComment/input"));
}
#[test]
fn merge_preserves_external_targets_and_detects_local_capture() {
    let f = Files::new();
    let b = doc(json!({"copy":{"input":{"$ref":"https://not-fetched.invalid/schema"}}}));
    f.two(doc(json!({})), b.clone());
    f.run(&["merge", "a", "b"], 0);
    f.two(doc(json!({"existing":{"input":{"$id":"https://not-fetched.invalid/schema","type":"string"}}})),b);
    let out = f.run(&["merge", "a", "b"], 3);
    assert!(stderr(&out).contains("cannot keep an identical target"));
}
#[test]
fn merge_alias_union_retargets_bindings_and_keeps_dependency_keys() {
    let f = Files::new();
    let mut a = doc(json!({"keep":{"aliases":["old","published"],"input":{"type":"string"}}}));
    a["dependencies"] = json!({"need":{"operation":"keep"}});
    let mut b = doc(json!({"published":{"aliases":["public","keep"],"input":{"type":"integer"}}}));
    b["sources"] = json!({"s":{"kind":"k"}});
    b["bindings"] =
        json!({"binding":{"operation":"published","source":"s","data":{"operation":"published"}}});
    f.two(a, b);
    let r = report(&f.run(
        &[
            "merge", "a", "b", "--theirs", "--attach", "binding", "-F", "json",
        ],
        0,
    ));
    let result: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert_eq!(
        result["operations"]["keep"]["aliases"],
        json!(["old", "published", "public"])
    );
    assert_eq!(
        result["bindings"]["binding"],
        json!({"operation":"keep","source":"s","data":{"operation":"published"}})
    );
    assert_eq!(result["dependencies"]["need"]["operation"], "keep");
    assert_eq!(
        r["aliasesAdded"][0]["pointer"],
        "/operations/keep/aliases/2"
    );
}
#[test]
fn merge_checks_both_directions_before_bringing_bindings() {
    let f = Files::new();
    // local is realized, so it is skipped as compatible checked as realized;
    // only the check both ways decides whether b's binding comes with it.
    let mut a = doc(json!({"local":{"input":{"type":"number"},"aliases":["public"]}}));
    a["sources"] = json!({"t":{"kind":"k"}});
    a["bindings"] = json!({"l":{"operation":"local","source":"t"}});
    let mut b = doc(json!({"public":{"input":{"type":"integer"}}}));
    b["sources"] = json!({"s":{"kind":"k"}});
    b["bindings"] = json!({"b":{"operation":"public","source":"s"}});
    f.two(a.clone(), b.clone());
    let cmd = ["merge", "a", "b", "--attach", "b", "-F", "json"];
    let out = f.run(&cmd, 0);
    let r = report(&out);
    assert_eq!(r["skipped"], json!(["local"]));
    assert_eq!(r["bindingsSkipped"][0]["pointer"], "/bindings/b");
    assert!(
        stderr(&out).contains(
            "hint: take the incoming schemas with --theirs, or write the binding in your editor\n"
        ),
        "{}",
        stderr(&out)
    );
    assert_eq!(r["patch"], json!([]));
    let r = report(&f.run(&[&cmd[..], &["--theirs"]].concat(), 0));
    assert!(r["bindingsSkipped"].as_array().unwrap().is_empty());
    let result: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert_eq!(
        result["operations"]["local"]["input"],
        json!({"type":"integer"})
    );
    assert_eq!(result["bindings"]["b"]["operation"], "local");
    b["operations"]["public"]["input"] = json!({"type":"number"});
    f.two(a, b);
    let r = report(&f.run(&cmd, 0));
    assert_eq!(r["skipped"], json!(["local"]));
    assert_eq!(r["added"].as_array().unwrap().len(), 2);
}
/// An operation is skipped as compatible only where it states each schema
/// the incoming one states: a schema only <from> states was compared with
/// nothing, so it is a conflict, in compat's words (choice 76). A schema
/// only <obi> states loses nothing to a skip.
#[test]
fn a_schema_only_from_states_is_a_conflict() {
    let f = Files::new();
    let both = json!({"input":{"type":"string"},"output":{"type":"integer"}});
    f.two(doc(json!({"op":{}})), doc(json!({"op": both})));
    let cmd = ["merge", "a", "b"];
    let out = f.run(&cmd, 3);
    assert!(stdout(&out).is_empty());
    assert_eq!(
        stderr(&out),
        "error: op in b conflicts with op in a; nothing was written
  input not compared: a states no input schema
  output not compared: a states no output schema
hint: keep what a has with --ours, or take what b has with --theirs
"
    );
    let written = f.read("a");
    let out = f.run(&[&cmd[..], &["--no-bindings", "--dry-run"]].concat(), 3);
    assert!(
        stderr(&out).contains("  input not compared: a states no input schema\n"),
        "{}",
        stderr(&out)
    );
    let out = f.run(&[&cmd[..], &["--ours"]].concat(), 0);
    assert_eq!(stderr(&out), "no change; kept operation op in a conflict\n");
    assert_eq!(f.read("a"), written);
    let out = f.run(&[&cmd[..], &["--theirs"]].concat(), 0);
    assert_eq!(stderr(&out), "replaced op with op from b\n");
    let result: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert_eq!(result["operations"]["op"], both);

    // A slot that was compared and differs, beside one only b states: both
    // are why. One only a states is not, and does not stand in the way.
    f.two(
        doc(json!({"op":{"input":{"type":"integer"}}})),
        doc(json!({"op": both})),
    );
    let out = f.run(&cmd, 3);
    assert!(
        stderr(&out).starts_with(
            "error: op in b conflicts with op in a; nothing was written
  output not compared: a states no output schema
  this breaks callers of b served by a (checked as realized):
    input: a does not allow the type \"string\", which b allows, at /
"
        ),
        "{}",
        stderr(&out)
    );
    f.two(
        doc(json!({"op":{"input":{"type":"integer"},"output":{}}})),
        doc(json!({"op":{"input":{"type":"string"}}})),
    );
    let out = f.run(&cmd, 3);
    assert!(!stderr(&out).contains("not compared"), "{}", stderr(&out));
    f.two(doc(json!({"op": both})), doc(json!({"op":{}})));
    let out = f.run(&cmd, 0);
    assert_eq!(
        stderr(&out),
        "no change; skipped operation op as already compatible\n"
    );
}

/// A kept operation brings <from>'s bindings only where the two operations
/// are compatible both ways, which a slot only one of them states does not
/// show (choices 40, 76): the binding is skipped, with the reason. --theirs
/// would drop the schema only <obi> states, so the hint names the editor.
#[test]
fn a_slot_only_one_document_states_brings_no_binding() {
    let f = Files::new();
    let a = doc(json!({"op":{"input":{"type":"string"},"output":{"type":"integer"}}}));
    let mut b = doc(json!({"op":{"input":{"type":"string"}}}));
    b["sources"] = json!({"s":{"kind":"k"},"t":{"kind":"k"}});
    b["bindings"] =
        json!({"op.s":{"operation":"op","source":"s"},"op.t":{"operation":"op","source":"t"}});
    f.two(a.clone(), b.clone());
    let cmd = ["merge", "a", "b"];
    let hint = "hint: write the binding in your editor\n";
    let written = f.read("a");
    for choice in [&[][..], &["--ours"]] {
        let out = f.run(&[&cmd[..], choice].concat(), 0);
        assert_eq!(
            stderr(&out),
            format!(
                "no change; skipped 2 bindings (a slot not compared): op.s, op.t; skipped operation op as already compatible\n{hint}"
            )
        );
    }
    let out = f.run(&[&cmd[..], &["-F", "json", "--dry-run"]].concat(), 0);
    let r = report(&out);
    assert_eq!(r["skipped"], json!(["op"]));
    assert_eq!(r["added"], json!([]));
    assert_eq!(r["bindingsSkipped"][0]["pointer"], "/bindings/op.s");
    assert_eq!(r["bindingsSkipped"][1]["pointer"], "/bindings/op.t");
    assert!(
        stderr(&out).starts_with("no change; would skip 2 bindings (a slot not compared): "),
        "{}",
        stderr(&out)
    );
    assert_eq!(f.read("a"), written);
    // Without bindings there is nothing to withhold.
    let out = f.run(&[&cmd[..], &["--no-bindings"]].concat(), 0);
    assert_eq!(
        stderr(&out),
        "no change; skipped operation op as already compatible\n"
    );
    // A side choice cannot supply the missing authorization.
    let chosen = ["--attach", "op.s", "--attach", "op.t"];
    f.run(&[&cmd[..], &["--theirs"]].concat(), 3);
    f.run(&[&cmd[..], &["--theirs"], &chosen].concat(), 0);
    let result: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert_eq!(result["operations"]["op"], b["operations"]["op"]);
    assert_eq!(result["bindings"], b["bindings"]);
    // A slot both state, or neither, was compared or says nothing.
    b["operations"]["op"] = a["operations"]["op"].clone();
    f.two(a, b);
    let out = f.run(&[&cmd[..], &chosen].concat(), 0);
    assert!(
        stderr(&out).contains("added 2 bindings: op.s, op.t") && !stderr(&out).contains("hint:"),
        "{}",
        stderr(&out)
    );
    // Compatible one way only says so in the same place.
    let mut a = doc(json!({"op":{"input":{"type":"number"}}}));
    a["sources"] = json!({"t":{"kind":"k"}});
    a["bindings"] = json!({"mine":{"operation":"op","source":"t"}});
    let mut b = doc(json!({"op":{"input":{"type":"integer"}}}));
    b["sources"] = json!({"s":{"kind":"k"}});
    b["bindings"] = json!({"op.s":{"operation":"op","source":"s"}});
    f.two(a, b);
    assert_eq!(
        stderr(&f.run(&[&cmd[..], &["--attach", "op.s"]].concat(), 0)),
        "no change; skipped binding op.s (compatible one way only); skipped operation op as already compatible\nhint: take the incoming schemas with --theirs, or write the binding in your editor\n"
    );
}

#[test]
fn merge_lists_independent_conflicts_and_never_swaps_a_sources_data() {
    let f = Files::new();
    f.two(
        doc(json!({"x":{"input":{"type":"number"}},"y":{"output":{"type":"null"}}})),
        doc(json!({"x":{"input":{"type":"string"}},"y":{"output":{"type":"boolean"}}})),
    );
    // Several conflicts are reported once, under one summary line (STYLE
    // S2), each naming both documents, with one hint for the way through.
    let out = f.run(&["merge", "a", "b"], 3);
    assert_eq!(
        stderr(&out),
        "error: 2 conflicts between a and b, so nothing was written
  x in b conflicts with x in a
    this breaks callers of b served by a (checked as realized):
      input: a does not allow the type \"string\", which b allows, at /
    this breaks callers of a served by b (checked as consumed):
      input: b does not allow the type \"number\", which a allows, at /
  y in b conflicts with y in a
    this breaks callers of b served by a (checked as realized):
      output: a may produce the type \"null\", which b does not allow, at /
    this breaks callers of a served by b (checked as consumed):
      output: b may produce the type \"boolean\", which a does not allow, at /
hint: keep what a has with --ours, or take what b has with --theirs
"
    );
    let mut a = doc(json!({}));
    a["sources"] = json!({"s":{"kind":"k"}});
    let mut b = doc(json!({"y":{}}));
    b["sources"] = json!({"s":{"kind":"k","data":null}});
    b["bindings"] = json!({"b":{"operation":"y","source":"s"}});
    for src in [json!({"kind":"k","data":null}), json!({"kind":"other"})] {
        b["sources"]["s"] = src;
        f.two(a.clone(), b.clone());
        let original = f.read("a");
        for extra in [&[][..], &["--ours"], &["--theirs"]] {
            let refused = f.run(&[&["merge", "a", "b"][..], extra].concat(), 3);
            assert!(
                stderr(&refused).contains(
                    "hint: work on a copy of the incoming file. In that copy, rename the source and update the bindings that name it. Preview the merge with --dry-run\n"
                ),
                "{}",
                stderr(&refused)
            );
            assert_eq!(f.read("a"), original);
        }
        f.run(&["merge", "a", "b", "--no-bindings"], 0);
    }
}
/// A separate source edit is possible, but must not be offered as a safe
/// retry. A refused merge cannot undo an earlier replacement.
#[test]
fn a_source_clash_keeps_the_replacement_a_separate_edit() {
    let f = Files::new();
    let api = |version: &str| {
        json!({"kind":"local.openapi-3.1.r4",
            "data":{"document":{"openapi":"3.1.0","info":{"title":"T","version":version},"paths":{}}}})
    };
    let mut a = doc(json!({"ship":{}}));
    a["sources"] = json!({"api": api("1")});
    a["bindings"] = json!({"ship.api":{"operation":"ship","source":"api"}});
    let mut b = doc(json!({"ship":{},"track":{}}));
    b["sources"] = json!({"api": api("2")});
    b["bindings"] = json!({
        "ship.api":{"operation":"ship","source":"api"},
        "track.api":{"operation":"track","source":"api"}});
    f.json("a", a.clone());
    f.json("the b", b.clone());
    const ROUTE: &str = "hint: work on a copy of the incoming file. In that copy, rename the source and update the bindings that name it. Preview the merge with --dry-run\nhint: replacing a source can redirect or break existing bindings even if the next merge fails\n";
    let original = f.read("a");
    // No server is named, so ob cannot tell that both are of one service.
    let out = f.run(&["merge", "a", "the b"], 3);
    let theirs = "hint: take what the b has with --theirs --attach ship.api\n";
    assert!(
        stderr(&out).ends_with(&format!("{theirs}{ROUTE}")),
        "{}",
        stderr(&out)
    );
    assert!(!stderr(&out).contains("--replace"));
    assert_eq!(f.read("a"), original);
    let out = f.run(&["merge", "a", "the b", "--theirs"], 3);
    let command =
        "hint: if you want that, ob merge a 'the b' --theirs --attach ship.api takes it\n";
    assert!(stderr(&out).contains(command), "{}", stderr(&out));
    assert_eq!(f.read("a"), original);
    let piped = f.stdin(&["merge", "a", "-"], &b.to_string(), 3);
    assert!(
        stderr(&piped).contains("save the donor to a file of its own")
            && stderr(&piped).contains("In that copy, rename the source and update the bindings that name it. Preview the merge with --dry-run")
            && stderr(&piped).contains("replacing a source can redirect or break existing bindings even if the next merge fails")
            && !stderr(&piped).contains("--replace"),
        "{}",
        stderr(&piped)
    );
    assert_eq!(f.read("a"), original);
    // Deliberately replace the source here, independently of the advice.
    f.run(
        &[
            "source",
            "add",
            "a",
            "api",
            "--from",
            "the b#/sources/api",
            "--replace",
        ],
        0,
    );
    let out = f.run(&["merge", "a", "the b"], 0);
    assert_eq!(
        stderr(&out),
        // serde_json sorts the keys, and the summary follows the result.
        "added binding track.api; added operation track\n"
    );
    // Another kind cannot take that data.
    b["sources"]["api"]["kind"] = json!("other");
    f.two(a, b);
    let out = f.run(&["merge", "a", "b"], 3);
    assert!(!stderr(&out).contains("to take"), "{}", stderr(&out));
}
/// A source shared with an unselected local binding can change that
/// binding's destination while its declaration remains byte-for-byte equal.
#[test]
fn merge_does_not_recommend_changing_a_shared_source_before_retrying() {
    let f = Files::new();
    let mut a = doc(json!({"list":{}, "mine":{}}));
    a["sources"] = json!({"api":{"kind":"k","data":{"host":"one.invalid"}}});
    a["bindings"] = json!({
        "list.api":{"operation":"list","source":"api"},
        "mine.api":{"operation":"mine","source":"api"}
    });
    a["x-local"] = json!([9_007_199_254_740_993_u64, "keep"]);
    let mut b = doc(json!({"list":{}}));
    b["sources"] = json!({"api":{"kind":"k","data":{"host":"two.invalid"}}});
    b["bindings"] = json!({"list.api":a["bindings"]["list.api"]});
    f.two(a, b);
    let original = f.read("a");
    let donor = f.read("b");
    let args = ["merge", "a", "b", "--operation", "list", "-F", "json"];
    // Nothing that <obi> calls changes with its own side.
    let ours = report(&f.run(&[&args[..], &["--ours"]].concat(), 0));
    assert_eq!(pointers(&ours["kept"]), ["/sources/api"]);
    assert_eq!(f.read("a"), original);
    for extra in [&[][..], &["--theirs"], &["--theirs", "--dry-run"]] {
        let out = f.run(&[&args[..], extra].concat(), 3);
        let summary = report(&out);
        assert_eq!(summary["applied"], false);
        let conflicts = summary["conflicts"].as_array().unwrap();
        assert_eq!(conflicts.len(), 1);
        let conflict = &conflicts[0];
        assert_eq!(conflict["part"], "source");
        assert_eq!(conflict["key"], "api");
        assert_eq!(conflict["reason"], "rebinds");
        let locations = conflict["locations"].as_array().unwrap();
        assert_eq!(locations.len(), 2);
        for (location, name) in locations.iter().zip(["b", "a"]) {
            assert_eq!(location["document"], name);
            assert_eq!(location["pointer"], "/sources/api");
        }
        assert!(stderr(&out).contains("mine of a uses it too"));
        assert!(stderr(&out).contains("work on a copy of the incoming file"));
        assert!(stderr(&out).contains("replacing a source can redirect or break existing bindings even if the next merge fails"));
        assert!(!stderr(&out).contains("--replace"));
        assert!(!stderr(&out).contains("merge again"));
        assert_eq!(f.read("a"), original);
        assert_eq!(f.read("b"), donor);
    }
}
/// An OBI of a task service at `server`, whose description has this title.
fn service(server: &str, title: &str) -> Value {
    let done = json!({"responses":{"204":{"description":"Done"}}});
    let api = json!({
        "openapi":"3.1.0",
        "info":{"title":title,"version":"1"},
        "servers":[{"url":server}],
        "paths":{"/tasks":{"get":done,"post":done},"/tasks/new":{"put":done},"/closed":{"get":done}}
    });
    let mut service = doc(json!({"list":{},"add":{}}));
    service["sources"] = json!({"api":{"kind":"local.openapi-3.1.r4","data":{"document":api}}});
    service["bindings"] = json!({
        "list.api":{"operation":"list","source":"api","data":{"path":"/tasks","method":"get"}},
        "add.api":{"operation":"add","source":"api","data":{"path":"/tasks","method":"post"}}
    });
    service
}
const SERVICE: &str = "https://tasks.invalid/v1";

/// A publisher's newer version changes the source and what a call sends, adds one
/// operation, and lacks two that the author has, one of them with the same source.
#[test]
fn merge_takes_a_publishers_newer_version_and_keeps_what_only_the_author_has() {
    let f = Files::new();
    let mut mine = service(SERVICE, "Tasks");
    mine["x-local"] = json!("kept");
    mine["operations"]["mine"] = json!({"description":"My own"});
    mine["operations"]["closed"] = json!({});
    mine["bindings"]["closed.api"] =
        json!({"operation":"closed","source":"api","data":{"path":"/closed","method":"get"}});
    let mut newer = service(SERVICE, "Tasks, renamed");
    newer["operations"]["count"] = json!({});
    newer["bindings"]["count.api"] =
        json!({"operation":"count","source":"api","data":{"path":"/closed","method":"get"}});
    let put = json!({"path":"/tasks/new","method":"put"});
    newer["bindings"]["add.api"]["data"] = put.clone();
    f.two(mine.clone(), newer.clone());
    let before = f.read("a");

    // The preview writes nothing, with a side or without.
    let merge = ["merge", "a", "b"];
    let asked = f.run(&[&merge[..], &["--dry-run"]].concat(), 3);
    let tried = f.run(&[&merge[..], &["--dry-run", "--theirs"]].concat(), 0);
    for (out, when) in [(&asked, "with --theirs"), (&tried, "after the merge")] {
        let said = stderr(out);
        for part in [
            &format!("{when}, a compares so with what it is now:"),
            "\n  keeps \"closed\" and \"mine\", which b does not have\n",
            "POST /tasks becomes PUT /tasks/new",
            "count",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
        assert!(!said.contains("calls an address it did not"), "{said}");
    }
    assert!(
        stderr(&asked).ends_with("hint: take what b has with --theirs\n"),
        "{}",
        stderr(&asked)
    );
    // Without --dry-run a refusal stays short.
    let refused = f.run(&merge, 3);
    assert!(
        !stderr(&refused).contains("compares so"),
        "{}",
        stderr(&refused)
    );
    assert_eq!(f.read("a"), before);

    f.run(&[&merge[..], &["--theirs"]].concat(), 0);
    let result = f.value("a");
    let mut expected = mine;
    expected["sources"] = newer["sources"].clone();
    expected["bindings"]["add.api"]["data"] = put;
    expected["operations"]["count"] = json!({});
    expected["bindings"]["count.api"] = newer["bindings"]["count.api"].clone();
    assert_eq!(result, expected);
}

/// Two publishers can both use the names list, list.api and api. So a source that
/// leads elsewhere, or may, is taken only by the binding's name, and the refusal has
/// the command for a service that did move.
#[test]
fn merge_takes_no_other_service_for_a_newer_version() {
    let f = Files::new();
    let mine = service(SERVICE, "Tasks");
    let mut other_kind = service(SERVICE, "Tasks");
    other_kind["sources"]["api"] = json!({"kind":"example.queue","data":{"at":SERVICE}});
    let command = "hint: if you want that, ob merge a b --theirs --attach add.api --attach list.api takes it\n";
    for (from, change) in [
        (
            service("https://other.invalid/v1", "Tasks"),
            "calls an address it did not: \"https://other.invalid/v1\"",
        ),
        // Relative to where the description was, which nothing says.
        (service("/v1", "Tasks"), ""),
        (other_kind, "example.queue"),
    ] {
        f.two(mine.clone(), from.clone());
        let before = f.read("a");
        for extra in [&["--theirs"][..], &["--theirs", "--dry-run"]] {
            let out = f.run(&[&["merge", "a", "b"][..], extra].concat(), 3);
            let said = stderr(&out);
            for part in [
                "ob cannot tell that its calls still go to the same servers or program",
                "with --theirs --attach add.api --attach list.api, a compares so",
                change,
                command,
            ] {
                assert!(said.contains(part), "{part}: {said}");
            }
            assert_eq!(f.read("a"), before);
        }
        // One of the two is not enough, since they share the source.
        f.run(&["merge", "a", "b", "--theirs", "--attach", "add.api"], 3);
        assert_eq!(f.read("a"), before);
        let both = ["--attach", "add.api", "--attach", "list.api"];
        f.run(&[&["merge", "a", "b", "--theirs"][..], &both].concat(), 0);
        assert_eq!(f.value("a")["sources"], from["sources"]);
    }
    // The control: the same server at another path is the same service.
    f.two(mine, service("https://tasks.invalid/v2", "Tasks"));
    f.run(&["merge", "a", "b", "--theirs"], 0);
}

/// Your binding stays out of the merge, since its new source needs a yes, while
/// another one brings in the source that yours still uses.
#[test]
fn merge_leaves_no_binding_behind_on_a_source_that_leads_elsewhere() {
    let f = Files::new();
    let mine = service(SERVICE, "Tasks");
    let mut newer = service("https://other.invalid/v1", "Tasks");
    newer["sources"]["new"] = mine["sources"]["api"].clone();
    newer["bindings"]["list.api"]["source"] = json!("new");
    let one = ["merge", "a", "b", "--theirs", "--attach", "add.api"];
    f.two(mine.clone(), newer.clone());
    let before = f.read("a");
    let refused = f.run(&one, 3);
    let said = stderr(&refused);
    for part in [
        "binding list.api of a stays as it is and would call source api of b, which comes with add.api",
        "ob merge a b --theirs --attach add.api --attach list.api takes it",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert_eq!(f.read("a"), before);
    f.run(&[&one[..], &["--attach", "list.api"]].concat(), 0);
    assert_eq!(f.value("a")["bindings"], newer["bindings"]);

    // Where the source goes on to the same servers, nothing leads elsewhere.
    let mut same = newer;
    same["sources"]["api"] = service(SERVICE, "Tasks, renamed")["sources"]["api"].clone();
    f.two(mine.clone(), same);
    f.run(&one, 0);
    assert_eq!(
        f.value("a")["bindings"]["list.api"],
        mine["bindings"]["list.api"]
    );
}

/// One operation of a newer version cannot change what the others call.
#[test]
fn merge_of_one_operation_leaves_the_source_of_the_others() {
    let f = Files::new();
    f.two(
        service(SERVICE, "Tasks"),
        service(SERVICE, "Tasks, renamed"),
    );
    let before = f.read("a");
    let one = ["merge", "a", "b", "--theirs", "--operation", "list"];
    let out = f.run(&one, 3);
    let said = stderr(&out);
    assert!(said.contains("add of a uses it too"), "{said}");
    assert!(said.contains("or also name --operation add"), "{said}");
    assert_eq!(f.read("a"), before);
    f.run(&[&one[..], &["--operation", "add"]].concat(), 0);
}

/// A call that names no binding takes the operation's only one, so a merge
/// that gives an operation with one binding a second warns that a call must
/// then choose, naming both, and in a dry run says it would (choice 79). An
/// operation that had none, or already had several, is not warned of.
#[test]
fn merge_warns_of_an_operation_that_gains_a_second_binding() {
    let f = Files::new();
    let mut a = doc(json!({"ship":{},"track":{},"quote":{}}));
    a["sources"] = json!({"mine":{"kind":"k"}});
    a["bindings"] = json!({
        "ship.mine":{"operation":"ship","source":"mine"},
        "quote.mine":{"operation":"quote","source":"mine"},
        "quote.old":{"operation":"quote","source":"mine"}});
    let mut b = doc(json!({"ship":{},"track":{},"quote":{}}));
    b["sources"] = json!({"api2":{"kind":"k","data":{"v":2}}});
    b["bindings"] = json!({
        "ship.api2":{"operation":"ship","source":"api2"},
        "track.api2":{"operation":"track","source":"api2"},
        "track.api3":{"operation":"track","source":"api2"},
        "quote.api2":{"operation":"quote","source":"api2"}});
    f.two(a, b);
    const WARNING: &str =
        "ship now has 2 bindings, ship.mine and ship.api2; a call must choose one with --binding";
    let cmd = [
        "merge",
        "a",
        "b",
        "--attach",
        "quote.api2",
        "--attach",
        "ship.api2",
        "--attach",
        "track.api2",
        "--attach",
        "track.api3",
    ];
    let dry = f.run(&[&cmd[..], &["--dry-run"]].concat(), 0);
    assert!(
        stderr(&dry).ends_with(&format!(
            "\nwarning: {}\n",
            WARNING.replace("now has", "would have")
        )),
        "{}",
        stderr(&dry)
    );
    let out = f.run(&[&cmd[..], &["-F", "json"]].concat(), 0);
    let messages: Vec<_> = report(&out)["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["message"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(messages, [WARNING]);
    assert_eq!(
        stderr(&out),
        // serde_json sorts the keys, and the summary follows the result.
        format!(
            "added 4 bindings: quote.api2, ship.api2, track.api2, track.api3; added source api2\nwarning: {WARNING}\n"
        )
    );
}
/// --theirs settles a conflict that lies only in a schema an operation
/// reaches: the summary names the schema it replaced, and says nothing of
/// replacing the operation, whose entry is unchanged, as the JSON replaced
/// array says (e2e3-contracts C2).
#[test]
fn merge_theirs_reports_only_what_it_replaced() {
    let f = Files::new();
    let ours = |t: Value| {
        let mut d = doc(json!({"get":{"output":{"$ref":"#/schemas/T"}}}));
        d["schemas"] = json!({"T": t});
        d
    };
    f.two(
        ours(json!({"type":"string"})),
        ours(json!({"type":"number"})),
    );
    let out = f.run(&["merge", "a", "b", "--theirs", "-F", "json"], 0);
    assert_eq!(stderr(&out), "replaced schema T, which get reaches\n");
    let r = report(&out);
    let replaced: Vec<_> = r["replaced"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["pointer"].clone())
        .collect();
    assert_eq!(replaced, vec![json!("/schemas/T")]);
}
/// An operation whose schemas --theirs changes, through a schema it replaces,
/// is not skipped as already compatible: the clause of the schema names the
/// operations that reach it (e2e9-steward 1). One whose schemas the merge
/// leaves as they are still is, although it reaches another part of what the
/// merge replaced.
#[test]
fn merge_theirs_names_the_operations_a_replaced_schema_changes() {
    let f = Files::new();
    // serde_json would sort the keys; the lists follow the document's order.
    let with = |description: &str, new: &str, p: &str| {
        format!(
            r##"{{"openbindings":"0.2.0","operations":{{
            "put":{{"description":"{description}","input":{{"$ref":"#/schemas/P/properties/id"}}}},
            "list":{{"description":"{description}","output":{{"type":"array","items":{{"$ref":"#/schemas/P"}}}}}},
            "get":{{"output":{{"$ref":"#/schemas/P"}}}}{new},
            "other":{{"description":"{description}","output":{{"type":"string"}}}}}},
            "schemas":{{"P":{{"type":"object",{p}}}}},
            "dependencies":{{"d":{{"operation":"list"}}}}}}"##
        )
    };
    f.write(
        "a",
        &with(
            "ours",
            "",
            r#""properties":{"id":{"type":"string"}},"required":["id"]"#,
        ),
    );
    f.write(
        "b",
        &with(
            "theirs",
            r##","new":{"output":{"$ref":"#/schemas/P"}}"##,
            r#""properties":{"id":{"type":"string"},"n":{"type":"string"}},"required":["id","n"]"#,
        ),
    );
    const CONSUMER: &str = "warning: dependency d consumes list, whose output --theirs changed; ob compat '<candidate>' a --dependency d checks a candidate\n";
    let dry = f.run(&["merge", "a", "b", "--theirs", "--dry-run"], 0);
    assert_eq!(
        stderr(&dry),
        format!(
            "would add operation new; would replace schema P, which put, list and get reach; would skip 2 operations as already compatible: put, other\n{CONSUMER}"
        )
    );
    let out = f.run(&["merge", "a", "b", "--theirs", "-F", "json"], 0);
    assert_eq!(
        stderr(&out),
        format!(
            "added operation new; replaced schema P, which put, list and get reach; skipped 2 operations as already compatible: put, other\n{CONSUMER}"
        )
    );
    let r = report(&out);
    assert_eq!(r["skipped"], json!(["put", "other"]));
    assert_eq!(r["replaced"][0]["pointer"], "/schemas/P");
    // Two schemas the same operation reaches share a clause.
    let two = |t: &str| {
        let mut d = doc(json!({
            "get":{"input":{"$ref":"#/schemas/A"},"output":{"$ref":"#/schemas/B"}}}));
        d["schemas"] = json!({"A":{"type":t},"B":{"type":t}});
        d
    };
    f.two(two("string"), two("number"));
    let out = f.run(&["merge", "a", "b", "--theirs"], 0);
    assert_eq!(
        stderr(&out),
        "replaced 2 schemas, which get reaches: A, B\n"
    );
}
/// An operation --theirs changes through a schema it replaces, in one slot,
/// and leaves as it was in another, where <from> states it differently, is
/// neither side's: the summary names it with the slot it still differs in,
/// and JSON differs carries it as source pull's does (choices 77 item 27,
/// 79). One the replacement makes identical to <from>'s is not named.
#[test]
fn merge_theirs_names_an_operation_it_leaves_half_taken() {
    let f = Files::new();
    let with = |input: &str, status: Value| {
        let mut d = doc(json!({
            "pay":{"input":{"type":"object","properties":{"to":{"type":input}}},
                "output":{"$ref":"#/schemas/Status"}},
            "get":{"output":{"$ref":"#/schemas/Status"}},
            "list":{"input":{"type":"object","properties":{"to":{"type":input}}},
                "output":{"$ref":"#/schemas/Status"}}}));
        d["schemas"] = json!({"Status":{"type":"string","enum":status}});
        d
    };
    // a realizes pay, taking more and returning less, so it is compatible
    // with b's; list's input is the same.
    let mut a = with("string", json!(["paid"]));
    a["operations"]["pay"]["input"]["properties"]["to"] = json!({});
    a["sources"] = json!({"s":{"kind":"k"}});
    a["bindings"] = json!({"pay.s":{"operation":"pay","source":"s"}});
    f.two(a, with("string", json!(["paid", "settled"])));
    const DRIFT: &str = "warning: binding pay.s may no longer match source s, because --theirs changed pay's output; ob source pull a s --check shows whether it does\n";
    let dry = f.run(&["merge", "a", "b", "--theirs", "--dry-run"], 0);
    assert_eq!(
        stderr(&dry),
        format!(
            "would replace schema Status, which get, list and pay reach; pay would still differ from b in its input\n{DRIFT}"
        )
    );
    let out = f.run(&["merge", "a", "b", "--theirs", "-F", "json"], 0);
    assert_eq!(
        stderr(&out),
        format!(
            "replaced schema Status, which get, list and pay reach; pay still differs from b in its input\n{DRIFT}"
        )
    );
    assert_eq!(
        report(&out)["differs"],
        json!([{"entry":"operations/pay","slots":["input"]}])
    );
    // Nothing is left to take, so nothing differs.
    let again = f.run(&["merge", "a", "b", "--theirs", "-F", "json"], 0);
    assert_eq!(report(&again)["differs"], json!([]));
}
/// The bindings <from> has for an operation --ours keeps in a conflict are
/// left out, and said to be (e2e9-steward 3), but not one <obi> already has,
/// and none with --no-bindings.
#[test]
fn merge_ours_names_the_bindings_of_an_operation_kept_in_a_conflict() {
    let f = Files::new();
    f.write(
        "a",
        r#"{"openbindings":"0.2.0","operations":{
        "mine":{"aliases":["pub"],"output":{"type":"string"}},"list":{}},
        "sources":{"s":{"kind":"k"}},
        "bindings":{"same.s":{"operation":"mine","source":"s"}}}"#,
    );
    f.write(
        "b",
        r#"{"openbindings":"0.2.0","operations":{
        "pub":{"output":{"type":"number"}},"list":{"description":"Theirs."}},
        "sources":{"s":{"kind":"k"}},
        "bindings":{"z.s":{"operation":"pub","source":"s"},
        "same.s":{"operation":"pub","source":"s"},
        "a.s":{"operation":"pub","source":"s"},
        "list.s":{"operation":"list","source":"s"}}}"#,
    );
    let cmd = [
        "merge", "a", "b", "--ours", "--attach", "list.s", "--attach", "z.s", "--attach", "a.s",
    ];
    let dry = f.run(&[&cmd[..], &["--dry-run"]].concat(), 0);
    assert!(
        stderr(&dry).starts_with("would add binding list.s; would skip 2 bindings (kept in a conflict): z.s, a.s; would keep operation mine in a conflict; would skip operation list as already compatible\n"),
        "{}",
        stderr(&dry)
    );
    let out = f.run(&[&cmd[..], &["-F", "json"]].concat(), 0);
    assert_eq!(
        stderr(&out),
        "added binding list.s; skipped 2 bindings (kept in a conflict): z.s, a.s; kept operation mine in a conflict; skipped operation list as already compatible\nhint: take the incoming schemas with --theirs, or write the binding in your editor\n"
    );
    let left: Vec<_> = report(&out)["bindingsSkipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["pointer"].clone())
        .collect();
    assert_eq!(left, ["/bindings/z.s", "/bindings/a.s"]);
    // Nothing else to bring in is still no change, and still said.
    let again = f.run(&["merge", "a", "b", "--ours"], 0);
    assert!(
        stderr(&again)
            .starts_with("no change; skipped 2 bindings (kept in a conflict): z.s, a.s; "),
        "{}",
        stderr(&again)
    );
    let none = f.run(&["merge", "a", "b", "--ours", "--no-bindings"], 0);
    assert_eq!(
        stderr(&none),
        "no change; kept operation mine in a conflict; skipped operation list as already compatible\n"
    );
}
fn pointers(list: &Value) -> Vec<&str> {
    let pointers = list.as_array().unwrap().iter();
    pointers.map(|l| l["pointer"].as_str().unwrap()).collect()
}
/// --ours says each entry it kept in a conflict, in <obi>'s order, and none
/// it would have kept without one (choice 77).
#[test]
fn merge_ours_reports_every_entry_it_kept_in_a_conflict() {
    let f = Files::new();
    f.write(
        "a",
        r#"{"openbindings":"0.2.0","operations":{
        "z":{"aliases":["pub"],"output":{"type":"string"}},"get":{"input":{"type":"string"}},
        "list":{"description":"Ours."},"same":{}},
        "sources":{"s":{"kind":"k","description":"Ours."}},
        "bindings":{"list.s":{"operation":"list","source":"s"},
        "same.s":{"operation":"same","source":"s"}}}"#,
    );
    f.write(
        "b",
        r#"{"openbindings":"0.2.0","operations":{
        "get":{"input":{"type":"number"}},"pub":{"output":{"type":"number"}},
        "list":{},"same":{},"new":{}},
        "sources":{"s":{"kind":"k"}},
        "bindings":{"list.s":{"operation":"list","source":"s","preference":1},
        "same.s":{"operation":"same","source":"s"}}}"#,
    );
    let args = ["merge", "a", "b", "--ours"];
    let dry = f.run(&[&args[..], &["--dry-run"]].concat(), 0);
    assert_eq!(
        stderr(&dry),
        "would add operation new; would keep 2 operations in a conflict: z, get; would keep source s in a conflict; would keep binding list.s in a conflict; would skip operation list as already compatible\n"
    );
    let out = f.run(&[&args[..], &["-F", "json"]].concat(), 0);
    let r = report(&out);
    assert_eq!(
        pointers(&r["kept"]),
        [
            "/operations/z",
            "/operations/get",
            "/sources/s",
            "/bindings/list.s"
        ]
    );
    assert_eq!(r["skipped"], json!(["list"]));
    assert!(
        stderr(&out).contains("; kept 2 operations in a conflict: z, get; kept source s in a"),
        "{}",
        stderr(&out)
    );
    // Nothing conflicts, so nothing was kept.
    f.two(doc(json!({"op":{}})), doc(json!({"op":{}, "new":{}})));
    let out = f.run(&["merge", "a", "b", "--ours", "-F", "json"], 0);
    assert_eq!(report(&out)["kept"], json!([]));
    assert_eq!(stderr(&out), "added operation new\n");
}
/// A dependency relies on the operation it consumes as it was: --theirs
/// warns of each whose operation's schemas it changed, directly or through a
/// schema it replaced, and of no other (choice 77).
#[test]
fn merge_theirs_warns_of_each_dependency_whose_operation_it_changed() {
    let f = Files::new();
    let with = |input: &str, p: &str| {
        let mut d = doc(json!({
            "send":{"input":{"type":input},"output":{"$ref":"#/schemas/P"}},
            "list":{"output":{"$ref":"#/schemas/P"}},
            "other":{"output":{"type":"string"}}}));
        d["schemas"] = json!({"P":{"type":p}});
        d
    };
    let mut ours = with("string", "string");
    ours["dependencies"] = json!({
        "a.one":{"operation":"send"},"b":{"operation":"list"},"c":{"operation":"other"}});
    f.two(ours.clone(), with("number", "number"));
    let out = f.run(&["merge", "a", "b", "--theirs", "-F", "json"], 0);
    let expected = [
        "dependency a.one consumes send, whose input and output --theirs changed; ob compat '<candidate>' a --dependency a.one checks a candidate",
        "dependency b consumes list, whose output --theirs changed; ob compat '<candidate>' a --dependency b checks a candidate",
    ];
    let messages: Vec<_> = report(&out)["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["message"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(messages, expected);
    // The file that now holds the result has nothing left to take.
    let out = f.run(&["merge", "a", "b", "--theirs"], 0);
    assert!(!stderr(&out).contains("warning:"), "{}", stderr(&out));
    f.json("a", ours);
    let out = f.run(&["merge", "a", "b", "--ours"], 0);
    assert!(!stderr(&out).contains("warning:"), "{}", stderr(&out));
}
/// --theirs adds <from>'s identifiers to an operation it leaves as identical
/// or skips as already compatible, and nothing else of it; plain merge and
/// --ours do not (choice 77).
#[test]
fn merge_theirs_adds_identifiers_to_an_operation_it_leaves() {
    let f = Files::new();
    let ours = "{
  \"openbindings\": \"0.2.0\",
  \"operations\": {
    \"getQuote\": {
      \"input\": { \"type\": \"string\" },
      \"description\": \"Ours.\"
    },
    \"same\": { \"aliases\": [\"\\u0078.same\"] }
  }
}
";
    f.write("a", ours);
    f.write(
        "b",
        r#"{"openbindings":"0.2.0","operations":{
        "x.same":{"aliases":["same2"]},
        "nw.getQuote":{"description":"Theirs.","deprecated":true,
        "aliases":["getQuote","nw.startQuote"],"input":{"type":"string"}}}}"#,
    );
    for side in [&["merge", "a", "b"][..], &["merge", "a", "b", "--ours"]] {
        let out = f.run(side, 0);
        assert_eq!(
            stderr(&out),
            "no change; skipped 2 operations as already compatible: getQuote, same\n"
        );
        assert_eq!(f.read("a"), ours);
    }
    let args = ["merge", "a", "b", "--theirs"];
    let dry = f.run(&[&args[..], &["--dry-run"]].concat(), 0);
    assert_eq!(
        stderr(&dry),
        "would skip 2 operations as already compatible: getQuote, same; would add aliases nw.getQuote, nw.startQuote to getQuote; would add alias same2 to same\n"
    );
    let out = f.run(&[&args[..], &["-F", "json"]].concat(), 0);
    let r = report(&out);
    assert_eq!(
        pointers(&r["aliasesAdded"]),
        [
            "/operations/getQuote/aliases/0",
            "/operations/getQuote/aliases/1",
            "/operations/same/aliases/1"
        ]
    );
    assert_eq!(r["skipped"], json!(["getQuote", "same"]));
    assert_eq!(r["replaced"], json!([]));
    assert_eq!(
        f.read("a"),
        ours.replace(
            "\"Ours.\"\n",
            "\"Ours.\",\n      \"aliases\": [\"nw.getQuote\", \"nw.startQuote\"]\n"
        )
        .replace("same\"]", "same\", \"same2\"]")
    );
    // Now it carries every name, so nothing is left to take.
    let out = f.run(&["compat", "a", "b", "-F", "json"], 0);
    for operation in report(&out)["operations"].as_array().unwrap() {
        assert_eq!(operation["namesNotCarried"], json!([]));
    }
    let out = f.run(&args, 0);
    assert_eq!(
        stderr(&out),
        "no change; skipped 2 operations as already compatible: getQuote, same\n"
    );
    // Two incoming operations may give one operation names; a name that
    // identifies another operation of <obi> is refused as before.
    f.two(
        doc(json!({"op":{"aliases":["p","q"]}})),
        doc(json!({"p":{"aliases":["p2"]},"q":{"aliases":["q2"]}})),
    );
    let out = f.run(&args, 0);
    assert!(
        stderr(&out).ends_with("; added aliases p2, q2 to op\n"),
        "{}",
        stderr(&out)
    );
    let result: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert_eq!(
        result["operations"]["op"]["aliases"],
        json!(["p", "q", "p2", "q2"])
    );
    f.two(
        doc(json!({"op":{},"other":{"aliases":["name"]}})),
        doc(json!({"op":{"aliases":["name"]}})),
    );
    let out = f.run(&args, 3);
    assert_eq!(
        stderr(&out),
        "error: op in b identifies more than one operation of a: op, other; nothing was written\n"
    );
}
/// The --check-as realized hint names a run, so it prints only where that
/// whole run would be compatible; otherwise each undecided row is judged by
/// hand (STYLE S6, choice 77).
#[test]
fn check_as_realized_is_hinted_only_where_the_whole_run_would_be_compatible() {
    let f = Files::new();
    const HINT: &str =
        "hint: ob compat a b --check-as realized checks only whether a serves the callers of b\n";
    let narrow = json!({"output":{"enum":["x"]}});
    let wide = json!({"output":{"enum":["x","y"]}});
    let same = json!({"output":{"type":"string"}});
    let other = json!({"output":{"type":"number"}});
    let cmd = ["compat", "a", "b"];
    // op returns less than b's allows: it fails only as consumed.
    let hints = |a: Value, b: Value| {
        f.two(doc(a), doc(b));
        let out = f.run(&cmd, 1);
        // The run it names is compatible exactly where it is hinted.
        let hinted = stderr(&out).contains(HINT);
        let status = if hinted { 0 } else { 1 };
        f.run(
            &[&cmd[..], &["--check-as", "realized", "-q"]].concat(),
            status,
        );
        hinted
    };
    assert!(hints(
        json!({"op":narrow,"same":same}),
        json!({"op":wide,"same":same})
    ));
    // Another operation fails as realized too, or is missing.
    assert!(!hints(
        json!({"op":narrow,"same":same}),
        json!({"op":wide,"same":other})
    ));
    assert!(!hints(
        json!({"op":narrow}),
        json!({"op":wide,"missing":same})
    ));
    // One that a dependency consumes is checked as consumed whatever
    // --check-as says.
    let mut consumer = doc(json!({"op":narrow,"used":narrow}));
    consumer["dependencies"] = json!({"d":{"operation":"used"}});
    f.two(consumer, doc(json!({"op":wide,"used":wide})));
    let out = f.run(&cmd, 1);
    assert!(!stderr(&out).contains("--check-as"), "{}", stderr(&out));
    f.run(&[&cmd[..], &["--check-as", "realized", "-q"]].concat(), 1);
    // An undecided row is still judged by hand beside one that fails.
    f.two(
        doc(json!({"op":{"output":{"type":"string"}},"same":same})),
        doc(json!({"op":{"output":{"type":"string","pattern":"^x$"}},"same":other})),
    );
    let out = f.run(&cmd, 1);
    assert!(
        stderr(&out).contains("hint: to judge by hand, compare the two operations:"),
        "{}",
        stderr(&out)
    );
}
/// The --check-as realized hint is the run just made with one thing chosen,
/// so it keeps each --operation given, as typed: without them it would
/// check, and fail on, operations the user left out (panel g16, Sol 6).
#[test]
fn the_check_as_hint_keeps_the_operations_selected() {
    let f = Files::new();
    f.two(
        doc(
            json!({"queue":{"aliases":["enqueue"],"input":{"type":"string"}},
            "status":{"output":{"type":"integer"}},
            "my-job":{"input":{"type":"string"}}}),
        ),
        doc(
            json!({"queue":{"aliases":["enqueue"],"input":{"type":"string","minLength":1}},
            "status":{"output":{"type":"string"}},
            "my-job":{"input":{"type":"string","minLength":1}}}),
        ),
    );
    let argv = [
        "compat",
        "a",
        "b",
        "--operation",
        "enqueue",
        "--operation",
        "my-job",
    ];
    let out = f.run(&argv, 1);
    let hint = "hint: ob compat a b --operation enqueue --operation my-job --check-as realized checks only whether a serves the callers of b\n";
    assert!(stderr(&out).ends_with(hint), "{}", stderr(&out));
    // The run it names is compatible; without the selection it is not.
    f.run(&[&argv[..], &["--check-as", "realized", "-q"]].concat(), 0);
    f.run(&["compat", "a", "b", "--check-as", "realized", "-q"], 1);
}
/// A small document that names a schema twice at each of 40 levels compares
/// like any other: the two are met along many paths and compared once.
#[test]
fn a_schema_named_twice_at_each_level_still_compares() {
    let f = Files::new();
    let twice = |leaf: Value| {
        let mut schemas = serde_json::Map::from_iter([("S0".to_owned(), json!({"type": leaf}))]);
        for level in 1..=40 {
            let below = json!({"$ref": format!("#/schemas/S{}", level - 1)});
            schemas.insert(format!("S{level}"), json!({"anyOf": [below, below]}));
        }
        let mut d = doc(json!({"big": {"output": {"$ref": "#/schemas/S40"}}}));
        d["schemas"] = Value::Object(schemas);
        d
    };
    f.two(twice(json!("string")), twice(json!(["null", "string"])));
    f.run(&["compat", "a", "b", "--check-as", "realized", "-q"], 0);
}
/// A comparison that reaches ob's fixed work limit gives no verdict, never a
/// no, and leaves what was found before it: the operation's verdict is error
/// in STYLE's words, and a merge refuses for it (choice 77). The variants
/// differ only at their ends and stand in opposite orders, so finding each
/// one's match reads most of the others.
#[test]
fn a_comparison_past_obs_work_limit_gives_no_verdict() {
    let f = Files::new();
    let past = |backward: bool| {
        let shared = "x".repeat(1_000);
        let mut variants: Vec<_> = (0..2_000)
            .map(|n| json!({"const": format!("{shared}{n}")}))
            .collect();
        if backward {
            variants.reverse();
        }
        doc(json!({
            "a": {"output": {"type": "string"}},
            "big": {"output": {"anyOf": variants}}}))
    };
    f.two(past(false), past(true));
    let cmd = ["compat", "a", "b"];
    let out = f.run(&cmd, 4);
    assert_eq!(
        stdout(&out),
        "b: 2 operations, profile OB-2020-12 0.1

PUBLISHED NAME   OPERATION   IDENTIFIED BY   CHECKED AS           VERDICT
a                a           key             realized, consumed   compatible
big              big         key             realized, consumed   error
  the comparison gives no verdict for callers of b served by a (checked as realized):
    output: the comparison of big reached ob's fixed work limit of 1,000,000,000 work units, so it gives no verdict
  the comparison gives no verdict for callers of a served by b (checked as consumed):
    output: the comparison of big reached ob's fixed work limit of 1,000,000,000 work units, so it gives no verdict

verdict: indeterminate (1 compatible, 1 error; 2 have no binding)
"
    );
    let out = f.run(&[&cmd[..], &["-F", "json"]].concat(), 4);
    let r = report(&out);
    assert_eq!(r["verdict"], "indeterminate");
    assert_eq!(r["operations"][0]["verdict"], "compatible");
    assert_eq!(r["operations"][1]["verdict"], "error");
    assert_eq!(r["operations"][1]["issues"][0]["issue"], "comparison-error");
    // An incompatible row found before it stays, and decides.
    let mut other = past(true);
    other["operations"]["a"]["output"] = json!({"type": "number"});
    f.json("b", other);
    let out = f.run(&[&cmd[..], &["-F", "json"]].concat(), 1);
    assert_eq!(report(&out)["operations"][0]["verdict"], "incompatible");
    assert_eq!(report(&out)["operations"][1]["verdict"], "error");
    // A merge refuses, and writes nothing.
    let before = f.read("a");
    let args = ["merge", "a", "b", "--operation", "big", "-F", "json"];
    let out = f.run(&args, 3);
    assert!(
        stderr(&out).contains("the comparison of big reached ob's fixed work limit"),
        "{}",
        stderr(&out)
    );
    assert_eq!(report(&out)["conflicts"][0]["key"], "big");
    assert_eq!(f.read("a"), before);
}
/// With -F json, a merge refused for its conflicts prints each as the text
/// says it, with what a program needs to choose between a side and a rename
/// (section 5, choice 77); no other failure prints anything.
#[test]
fn merge_refused_for_its_conflicts_prints_them() {
    let f = Files::new();
    let schema: Value =
        serde_json::from_str(include_str!("../schemas/reports/1/merge.json")).unwrap();
    f.json("schema", report_schema(schema));
    // Each conflict as `part key reason`, with its locations.
    let conflicts = |args: &[&str]| {
        let text = f.run(args, 3);
        let out = f.run(&[args, &["-F", "json"]].concat(), 3);
        assert_eq!(stderr(&out), stderr(&text), "the text stays");
        f.write("result", stdout(&out));
        let check = [
            "validate",
            "schema",
            "--operation",
            "check",
            "--input",
            "@result",
        ];
        f.run(&check, 0);
        let r = report(&out);
        let first: Vec<_> = r.as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            first.iter().collect::<std::collections::BTreeSet<_>>(),
            [
                "applied",
                "conflicts",
                "document",
                "formatVersion",
                "from",
                "warnings"
            ]
            .map(str::to_owned)
            .iter()
            .collect()
        );
        assert_eq!(
            (&r["document"], &r["from"], &r["applied"]),
            (&json!("a"), &json!("b"), &json!(false))
        );
        let conflicts = r["conflicts"].as_array().unwrap().clone();
        for conflict in &conflicts {
            let message = conflict["message"].as_str().unwrap();
            assert!(stderr(&text).contains(message), "{message}");
        }
        conflicts
    };
    let named = |conflict: &Value| {
        let word = |name: &str| conflict[name].as_str().unwrap().to_owned();
        let locations = conflict["locations"].as_array().unwrap();
        let locations: Vec<_> = locations
            .iter()
            .map(|l| {
                format!(
                    "{}{}",
                    l["document"].as_str().unwrap(),
                    l["pointer"].as_str().unwrap()
                )
            })
            .collect();
        format!(
            "{} {} {}: {}",
            word("part"),
            word("key"),
            word("reason"),
            locations.join(" ")
        )
    };
    // An operation both hold differently, a binding and two sources.
    f.two(
        json!({"openbindings":"0.2.0",
            "operations":{"mine":{"aliases":["pub"],"input":{"type":"string"}},"list":{},"put":{}},
            "sources":{"s":{"kind":"k","data":1},"t":{"kind":"k","description":"Ours."}},
            "bindings":{"list.s":{"operation":"list","source":"s"},"put.t":{"operation":"put","source":"t"}}}),
        json!({"openbindings":"0.2.0",
            "operations":{"pub":{"input":{"type":"number"},"output":{"type":"string"}},"list":{},"put":{}},
            "sources":{"s":{"kind":"k","data":2},"t":{"kind":"k"}},
            "bindings":{"list.s":{"operation":"list","source":"s"},
                "put.t":{"operation":"put","source":"t","preference":1}}}),
    );
    let found = conflicts(&["merge", "a", "b"]);
    assert_eq!(
        found.iter().map(named).collect::<Vec<_>>(),
        [
            "source s rebinds: b/sources/s a/sources/s",
            "operation pub differs: b/operations/pub a/operations/mine",
            "binding put.t differs: b/bindings/put.t a/bindings/put.t",
            "source t differs: b/sources/t a/sources/t",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect::<Vec<_>>()
        .as_slice(),
    );
    assert_eq!(found[1]["issues"][0]["issue"], "input-incompatible");
    assert_eq!(
        found[1]["notCompared"],
        json!([{"slot":"output","document":"a"}])
    );
    assert!(found[0].get("issues").is_none() && found[0].get("notCompared").is_none());
    // No incoming binding here would be redirected by keeping our source.
    let before = f.read("a");
    let kept = report(&f.run(&["merge", "a", "b", "--ours", "-F", "json"], 0));
    let mut entries = pointers(&kept["kept"]);
    entries.sort_unstable();
    assert_eq!(
        entries,
        ["/bindings/put.t", "/operations/mine", "/sources/s"]
    );
    assert_eq!(f.read("a"), before);
    // An additional incoming binding would be redirected. It still must fail.
    let mut incoming = f.value("b");
    incoming["operations"]["extra"] = json!({});
    incoming["bindings"]["extra.s"] = json!({"operation":"extra","source":"s"});
    f.json("b", incoming);
    let found = conflicts(&["merge", "a", "b", "--ours"]);
    assert!(
        found
            .iter()
            .map(named)
            .any(|issue| issue == "source s rebinds: b/sources/s a/sources/s"),
        "{found:?}"
    );
    assert_eq!(f.read("a"), before);
    // A named schema a copied operation reaches.
    let reach = json!({"$ref":"#/schemas/T"});
    let mut a = doc(json!({"login":{"input":reach}}));
    a["schemas"] = json!({"T":{"type":"string"}});
    let mut b = doc(json!({"get":{"input":reach}}));
    b["schemas"] = json!({"T":{"type":"number"}});
    f.two(a, b);
    for (side, expected) in [
        (None, "schema T differs: b/schemas/T a/schemas/T"),
        (Some("--ours"), "schema T rebinds: b/schemas/T a/schemas/T"),
        (
            Some("--theirs"),
            "schema T used-outside: b/schemas/T a/schemas/T a/operations/login",
        ),
    ] {
        let args: Vec<_> = ["merge", "a", "b"].into_iter().chain(side).collect();
        assert_eq!(
            conflicts(&args).iter().map(named).collect::<Vec<_>>(),
            [expected]
        );
    }
    // An operation's input --theirs would replace, which another reaches,
    // by <from>'s key, as a conflict over the two operations is.
    f.two(
        doc(json!({"mine":{"aliases":["get"],"input":{"type":"string"}},
            "login":{"input":{"$ref":"#/operations/mine/input"}}})),
        doc(json!({"get":{"input":{"type":"number"}}})),
    );
    let found = conflicts(&["merge", "a", "b", "--theirs"]);
    assert_eq!(
        found.iter().map(named).collect::<Vec<_>>(),
        ["operation get used-outside: b/operations/get a/operations/mine a/operations/login"]
    );
    assert_eq!(found[0]["issues"][0]["issue"], "input-incompatible");
    // A reference the result would read against another schema.
    f.two(
        doc(json!({"list":{"output":{"type":"string"}}})),
        doc(json!({"list":{"output":{"type":"number"}},
            "get":{"output":{"$ref":"#/operations/list/output"}}})),
    );
    let found = conflicts(&["merge", "a", "b", "--operation", "get"]);
    assert_eq!(
        found.iter().map(named).collect::<Vec<_>>(),
        [
            "operation list rebinds: b/operations/get/output/$ref b/operations/list a/operations/list"
        ]
    );
    assert_eq!(found[0]["issues"], json!([]));
    // One operation that identifies several, either way.
    f.two(
        doc(json!({"x":{"input":{"type":"string"}},"y":{}})),
        doc(json!({"x":{"aliases":["y"],"input":{"type":"string"}}})),
    );
    let found = conflicts(&["merge", "a", "b"]);
    assert_eq!(
        found.iter().map(named).collect::<Vec<_>>(),
        ["operation x several: b/operations/x a/operations/x a/operations/y"]
    );
    f.two(
        doc(json!({"op":{"aliases":["p","q"],"input":{"type":"string"}}})),
        doc(json!({"p":{"input":{"type":"number"}},"q":{"input":{"type":"string"}}})),
    );
    let found = conflicts(&["merge", "a", "b", "--theirs"]);
    assert_eq!(
        found.iter().map(named).collect::<Vec<_>>(),
        ["operation op several: b/operations/p b/operations/q a/operations/op"]
    );
    assert_eq!(found[0]["issues"][0]["issue"], "input-incompatible");
    // Another failure prints nothing: a result that breaks a rule, a name.
    let out = f.run(&["merge", "a", "b", "--operation", "none", "-F", "json"], 2);
    assert!(out.stdout.is_empty());
}
/// A named-schema conflict with no side chosen hints --theirs only where
/// --theirs would not refuse: when an operation outside the merge reaches
/// the schema, the hint renames, or names that operation too where <from>
/// has it (choice 32; e2e6-contracts F1).
#[test]
fn merge_conflict_offers_theirs_only_where_it_would_succeed() {
    let f = Files::new();
    let with = |ops: Value, t: Value| {
        let mut d = doc(ops);
        d["schemas"] = json!({"T": t});
        d
    };
    let rename =
        "rename one of the two schemas in your editor, with the references to it, to make room";
    let conflict =
        "error: schema T of a conflicts with b's, which #/schemas/T reaches; nothing was written";
    // No operation of a reaches T: --theirs settles it.
    let get = json!({"get":{"output":{"$ref":"#/schemas/T"}}});
    f.two(
        with(json!({"other":{}}), json!({"type":"string"})),
        with(get.clone(), json!({"type":"number"})),
    );
    let out = f.run(&["merge", "a", "b"], 3);
    assert_eq!(
        stderr(&out),
        format!("{conflict}\nhint: {rename}, or choose --theirs\n")
    );
    f.run(&["merge", "a", "b", "--theirs"], 0);
    // login, outside the merge, reaches T, and b has no login: --theirs
    // would refuse, so only the rename is offered.
    let login = json!({"login":{"output":{"$ref":"#/schemas/T"}}});
    f.two(
        with(login.clone(), json!({"type":"string"})),
        with(get, json!({"type":"number"})),
    );
    let out = f.run(&["merge", "a", "b"], 3);
    assert_eq!(stderr(&out), format!("{conflict}\nhint: {rename}\n"));
    f.run(&["merge", "a", "b", "--theirs"], 3);
    // b has login too: naming it with --theirs is the other way on.
    f.two(
        with(login, json!({"type":"string"})),
        with(
            json!({
                "get":{"output":{"$ref":"#/schemas/T"}},
                "login":{"output":{"$ref":"#/schemas/T"}}}),
            json!({"type":"number"}),
        ),
    );
    let out = f.run(&["merge", "a", "b", "--operation", "get"], 3);
    assert_eq!(
        stderr(&out),
        format!("{conflict}\nhint: {rename}, or choose --theirs and also name --operation login\n")
    );
    f.run(
        &[
            "merge",
            "a",
            "b",
            "--operation",
            "get",
            "--operation",
            "login",
            "--theirs",
        ],
        0,
    );
}
/// Also naming an operation can need its binding with it.
#[test]
fn merge_names_the_binding_of_an_operation_that_the_hint_also_names() {
    let f = Files::new();
    let with = |ops: Value, t: &str| {
        let mut d = doc(ops);
        d["schemas"] = json!({"T": {"type": t}});
        d
    };
    let t = json!({"output": {"$ref": "#/schemas/T"}});
    // A key that begins with a hyphen would read as an option.
    for (login, option) in [
        ("login", "--operation login"),
        ("-login", "--operation=-login"),
    ] {
        let mut from = with(json!({"get": t, login: t}), "number");
        from["sources"] = json!({"s": {"kind": "k"}});
        from["bindings"] = json!({"login.s": {"operation": login, "source": "s"}});
        f.two(with(json!({ login: t }), "string"), from);
        let get = ["merge", "a", "b", "--operation", "get"];
        let out = f.run(&get, 3);
        let hint = format!("or choose --theirs and also name {option} --attach login.s\n");
        assert!(stderr(&out).ends_with(&hint), "{}", stderr(&out));
        let named = format!("--operation={login}");
        let theirs = ["--theirs", &named];
        f.run(&[&get[..], &theirs].concat(), 3);
        f.run(&[&get[..], &theirs, &["--attach", "login.s"]].concat(), 0);
    }
}
/// Whatever conflicts, a refused merge offers a side only where the same
/// merge with it would not be refused, one command once, and what refuses
/// either side first (STYLE S6; e2e10-integrator 8, e2e10-steward 11).
#[test]
fn merge_offers_a_side_only_where_the_whole_merge_would_take_it() {
    let f = Files::new();
    let s = json!({"output":{"$ref":"#/schemas/S"}});
    let with = |ops: Value, t: &str| {
        let mut d = doc(ops);
        d["schemas"] = json!({"S":{"type":t}});
        d
    };
    let source = |ops: Value, data: u8| {
        let mut d = doc(ops);
        d["sources"] = json!({"s":{"kind":"k","data":data}});
        d["bindings"] = json!({"new.s":{"operation":"new","source":"s"}});
        d
    };
    let (string, integer) = (
        json!({"output":{"type":"string"}}),
        json!({"output":{"type":"integer"}}),
    );
    let ours = "keep what a has with --ours";
    let theirs = "take what b has with --theirs";
    let schema =
        "rename one of the two schemas in your editor, with the references to it, to make room";
    let named = "work on a copy of the incoming file. In that copy, rename the source and update the bindings that name it. Preview the merge with --dry-run";
    let route =
        "replacing a source can redirect or break existing bindings even if the next merge fails";
    let mut held = source(json!({"op": string, "new":{}}), 1);
    held["bindings"] =
        json!({"new.s":{"operation":"new","source":"s"},"o":{"operation":"op","source":"s"}});
    let mut only_op = held.clone();
    only_op["operations"].as_object_mut().unwrap().remove("new");
    only_op["bindings"].as_object_mut().unwrap().remove("new.s");
    for (a, b, hints, works) in [
        // --theirs would replace S, which y uses.
        (
            with(json!({"op": s, "y": s}), "string"),
            with(json!({"op": s}), "integer"),
            vec![ours],
            [true, false],
        ),
        // --ours would leave new with another S than b's.
        (
            with(json!({"op": string}), "string"),
            with(json!({"op": integer, "new": s}), "integer"),
            vec![theirs, schema],
            [false, true],
        ),
        // Both, so neither.
        (
            with(json!({"op": s, "y": s}), "string"),
            with(json!({"op": s, "new": s}), "integer"),
            vec![schema],
            [false, false],
        ),
        // The binding of op would call another source under --theirs.
        (
            held,
            source(json!({"op": integer, "new":{}}), 2),
            vec![ours, named, route],
            [true, false],
        ),
        // A new operation would call the older source under --ours.
        (
            only_op,
            source(json!({"op": integer, "new":{}}), 2),
            vec![named, route],
            [false, false],
        ),
    ] {
        f.two(a, b);
        let out = f.run(&["merge", "a", "b"], 3);
        let printed: Vec<&str> = stderr(&out)
            .lines()
            .filter_map(|line| line.strip_prefix("hint: "))
            .collect();
        assert_eq!(printed, hints, "{}", stderr(&out));
        for (side, works) in ["--ours", "--theirs"].into_iter().zip(works) {
            let code = if works { 0 } else { 3 };
            f.run(&["merge", "a", "b", "--dry-run", side], code);
        }
    }
    // --theirs brings the bindings of an operation left as compatible, but
    // not where it would replace a schema another operation uses.
    let bound = |ops: Value, t: &str, binding: &str| {
        let mut d = with(ops, t);
        d["sources"] = json!({binding:{"kind":"k"}});
        d["bindings"] = json!({binding:{"operation":"op","source":binding}});
        d
    };
    let editor = "write the binding in your editor";
    for (ops, hint, code) in [
        (
            json!({"op": s}),
            format!("take the incoming schemas with --theirs, or {editor}"),
            0,
        ),
        (json!({"op": s, "y": s}), editor.to_owned(), 3),
    ] {
        f.two(
            bound(ops, "integer", "m"),
            bound(json!({"op": s}), "number", "n"),
        );
        let out = f.run(&["merge", "a", "b", "--attach", "n", "--dry-run"], 0);
        assert!(
            stderr(&out).ends_with(&format!("\nhint: {hint}\n")),
            "{}",
            stderr(&out)
        );
        f.run(
            &["merge", "a", "b", "--attach", "n", "--theirs", "--dry-run"],
            code,
        );
    }
}
/// The operations an incoming operation's names identify are in the merge,
/// whatever stops it, so --theirs never calls them outside it, and no
/// `--operation` is hinted that would leave the refusal as it is: one whose
/// names identify two operations, or one of several outside operations that
/// <from> lacks another of (e2e9-steward 14).
#[test]
fn merge_hints_operation_only_where_it_brings_every_outside_operation_in() {
    let f = Files::new();
    let with = |ops: Value, t: &str| {
        let mut d = doc(ops);
        d["schemas"] = json!({"S":{"type":t}});
        d
    };
    let s = json!({"$ref":"#/schemas/S"});
    f.two(
        with(
            json!({"n.create":{"input":s},"begin":{"aliases":["n.start"],"input":s},"n.get":{"input":s}}),
            "string",
        ),
        with(
            json!({"n.create":{"aliases":["n.start"],"input":s},"n.get":{"input":s}}),
            "integer",
        ),
    );
    let out = f.run(&["merge", "a", "b", "--theirs"], 3);
    assert_eq!(
        stderr(&out),
        "error: n.create in b identifies more than one operation of a: begin, n.create; nothing was written\n"
    );
    let rename = "rename one side's schema first in your editor, with the references to it";
    let out = f.run(&["merge", "a", "b", "--theirs", "--operation", "n.get"], 3);
    assert_eq!(
        stderr(&out),
        format!(
            "error: replacing schema S of a would change operations outside the merge: begin, n.create; nothing was written\nhint: {rename}\n"
        )
    );
    // <from> has x, but not y: naming x would leave y outside.
    f.two(
        with(
            json!({"x":{"input":s},"y":{"input":s},"z":{"input":s}}),
            "string",
        ),
        with(json!({"x":{"input":s},"z":{"input":s}}), "integer"),
    );
    let out = f.run(&["merge", "a", "b", "--theirs", "--operation", "z"], 3);
    assert_eq!(
        stderr(&out),
        format!(
            "error: replacing schema S of a would change operations outside the merge: x, y; nothing was written\nhint: {rename}\n"
        )
    );
    // It has both, one under the name a carries as an alias: naming them
    // brings them in.
    f.two(
        with(
            json!({"x":{"input":s},"mine":{"aliases":["y"],"input":s},"z":{"input":s}}),
            "string",
        ),
        with(
            json!({"x":{"input":s},"y":{"input":s},"z":{"input":s}}),
            "integer",
        ),
    );
    let out = f.run(&["merge", "a", "b", "--theirs", "--operation", "z"], 3);
    assert_eq!(
        stderr(&out),
        format!(
            "error: replacing schema S of a would change operations outside the merge: mine, x; nothing was written\nhint: {rename}, or also name --operation y --operation x\n"
        )
    );
    let all = ["--operation", "z", "--operation", "y", "--operation", "x"];
    f.run(&[&["merge", "a", "b", "--theirs"][..], &all].concat(), 0);
    // Two schemas, each used by another operation outside: the names that
    // bring in both are one hint, and the one that brings in too little none.
    let two = |ops: Value, t: &str| {
        let mut d = doc(ops);
        d["schemas"] = json!({"S":{"type":t},"T":{"type":t}});
        d
    };
    let t = json!({"$ref":"#/schemas/T"});
    let ops = json!({"x":{"input":s},"y":{"input":t},"z":{"input":s,"output":t}});
    f.two(two(ops.clone(), "string"), two(ops, "integer"));
    let out = f.run(&["merge", "a", "b", "--theirs", "--operation", "z"], 3);
    let hints: Vec<&str> = stderr(&out)
        .lines()
        .filter(|line| line.starts_with("hint: "))
        .collect();
    assert_eq!(
        hints,
        [format!(
            "hint: {rename}, or also name --operation x --operation y"
        )]
    );
    let all = ["--operation", "z", "--operation", "y", "--operation", "x"];
    f.run(&[&["merge", "a", "b", "--theirs"][..], &all].concat(), 0);
}
#[test]
fn merge_refuses_to_capture_an_outside_operations_external_reference() {
    let f = Files::new();
    let id = "https://not-fetched.invalid/amount";
    let audit = json!({"input":{"$ref":id}});
    let local = doc(json!({"audit":audit}));
    let incoming = doc(json!({"n":{"input":{"$id":id,"type":"string"}}}));
    f.two(local.clone(), incoming.clone());
    let before = f.read("a");
    for options in [
        &[][..],
        &["--dry-run"],
        &["--ours", "--no-bindings"],
        &["--theirs", "--operation", "n"],
    ] {
        let args = [&["merge", "a", "b"][..], options].concat();
        let out = f.run(&args, 3);
        assert_eq!(
            stderr(&out),
            "error: bringing an $id under operations/n into a would change operations outside the merge: audit; nothing was written\n  external reference at /operations/audit/input/$ref would resolve in the merged document\nhint: change the incoming $id and the references to it in your editor\n"
        );
        assert!(out.stdout.is_empty());
        assert_eq!(f.read("a"), before);
    }
    let out = f.run(&["merge", "a", "b", "--dry-run", "-F", "json"], 3);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["applied"], false);
    assert!(report.get("patch").is_none());
    let conflict = &report["conflicts"][0];
    assert_eq!(conflict["reason"], "used-outside");
    assert_eq!(conflict["part"], "operation");
    assert_eq!(conflict["key"], "n");
    assert_eq!(conflict["locations"][0]["pointer"], "/operations/n");
    assert_eq!(
        conflict["locations"][1]["pointer"],
        "/operations/audit/input/$ref"
    );
    assert_eq!(f.read("a"), before);

    // A different identifier does not change audit's reference.
    let mut renamed = incoming.clone();
    renamed["operations"]["n"]["input"]["$id"] = json!("https://not-fetched.invalid/other");
    f.two(local.clone(), renamed);
    f.run(&["merge", "a", "b"], 0);
    f.run(
        &["validate", "a", "--operation", "audit", "--input", "7"],
        4,
    );

    // An identifier in copied kind data is not a schema declaration.
    let mut opaque = doc(json!({"n":{}}));
    opaque["sources"] = json!({"s":{"kind":"k@1","data":{"$id":id}}});
    opaque["bindings"] = json!({"n.s":{"operation":"n","source":"s","data":{"$id":id}}});
    f.two(local.clone(), opaque);
    f.run(&["merge", "a", "b"], 0);
    f.run(
        &["validate", "a", "--operation", "audit", "--input", "7"],
        4,
    );

    // Selection can include audit where it is also part of the incoming
    // contract. The hint gives this option only where it resolves the conflict.
    let mut both = incoming;
    both["operations"]["audit"] = audit;
    f.two(local, both);
    let args = ["merge", "a", "b", "--theirs", "--operation", "n"];
    let out = f.run(&args, 3);
    assert!(stderr(&out).ends_with("or also name --operation audit\n"));
    f.run(&[&args[..], &["--operation", "audit"]].concat(), 0);
}

#[test]
fn merge_checks_external_references_through_shared_and_replaced_schemas() {
    let f = Files::new();
    let id = "https://not-fetched.invalid/amount";
    let mut local = doc(json!({
        "audit": {"input":{"$ref":"#/schemas/External"}},
        "report": {"output":{"$ref":"#/operations/audit/input"}}
    }));
    local["schemas"] = json!({
        "External": {"$id":"https://not-fetched.invalid/context",
            "$dynamicRef":"amount#root"}
    });
    let mut incoming = doc(json!({"n":{"output":{"$ref":"#/schemas/Amount"}}}));
    let amount = json!({"$defs":{"nested":{"$id":id,"$dynamicAnchor":"root","type":"string"}}});
    incoming["schemas"] = json!({"Amount":amount});
    for old in [None, Some(json!({"type":"boolean"}))] {
        let mut dest = local.clone();
        if let Some(old) = &old {
            dest["schemas"]["Amount"] = old.clone();
        }
        f.two(dest, incoming.clone());
        let before = f.read("a");
        let flags: &[&str] = if old.is_some() {
            &["--theirs"]
        } else {
            &["--ours"]
        };
        let args = [&["merge", "a", "b", "--no-bindings"][..], flags].concat();
        let out = f.run(&args, 3);
        assert!(
            stderr(&out).contains("bringing an $id under schemas/Amount into a would change operations outside the merge: audit, report; nothing was written"),
            "{}",
            stderr(&out)
        );
        assert!(stderr(&out).contains("/schemas/External/$dynamicRef"));
        assert_eq!(f.read("a"), before);
    }
    // The incoming operation's key differs when --theirs replaces by alias.
    local["operations"]["own"] = json!({"aliases":["n"],"output":{"type":"boolean"}});
    f.two(local, doc(json!({"n":{"output":amount}})));
    let before = f.read("a");
    let out = f.run(&["merge", "a", "b", "--theirs", "-F", "json"], 3);
    assert!(stderr(&out).contains("an $id under operations/own into a"));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["conflicts"][0]["key"], "n");
    assert_eq!(f.read("a"), before);
    f.run(&["merge", "a", "b", "--ours"], 0);
}

/// An operation's input or output is a schema other operations can reach,
/// by pointer, nested or through a named schema, or by an `$id` declared
/// there: --theirs refuses to replace one that operations outside the merge
/// reach, as it refuses a named schema they use, naming them (panel g16,
/// Astra 1). A slot the replacement leaves identical changes no one.
#[test]
fn merge_theirs_protects_operations_that_reach_a_replaced_slot() {
    let f = Files::new();
    let acc = doc(json!({"allocate":{"input":{"type":"integer"}},
        "audit":{"input":{"$ref":"#/operations/allocate/input"}}}));
    f.two(
        acc.clone(),
        doc(json!({"allocate":{"input":{"type":"string"}}})),
    );
    let before = f.read("a");
    let refusal = "error: replacing allocate's input in a would change operations outside the merge: audit; nothing was written\n";
    let first =
        "make allocate's input a named schema first in your editor, with the references to it";
    for extra in [&[][..], &["--no-bindings"], &["--operation", "allocate"]] {
        let argv = [&["merge", "a", "b", "--theirs"][..], extra].concat();
        let out = f.run(&argv, 3);
        assert_eq!(stderr(&out), format!("{refusal}hint: {first}\n"));
        assert_eq!(f.read("a"), before);
    }
    // With no side chosen, only --ours is offered.
    let out = f.run(&["merge", "a", "b"], 3);
    assert!(stderr(&out).ends_with("\nhint: keep what a has with --ours\n"));
    // The way the hint gives: a named schema of its own keeps audit's.
    f.json(
        "a",
        json!({"openbindings":"0.2.0","schemas":{"Amount":{"type":"integer"}},
            "operations":{"allocate":{"input":{"$ref":"#/schemas/Amount"}},
            "audit":{"input":{"$ref":"#/schemas/Amount"}}}}),
    );
    f.run(&["merge", "a", "b", "--theirs"], 0);
    f.run(
        &["validate", "a", "--operation", "audit", "--input", "7"],
        0,
    );
    // Or bring audit in, where <from> has it.
    f.two(
        acc,
        doc(json!({"allocate":{"input":{"type":"string"}},
            "audit":{"input":{"$ref":"#/operations/allocate/input"}}})),
    );
    let argv = ["merge", "a", "b", "--theirs", "--operation", "allocate"];
    let out = f.run(&argv, 3);
    assert_eq!(
        stderr(&out),
        format!("{refusal}hint: {first}, or also name --operation audit\n")
    );
    f.run(&[&argv[..], &["--operation", "audit"]].concat(), 0);
    // A nested pointer through a named schema, and an output: each slot
    // the replacement changes names the operations that reach it.
    let mut a = doc(json!({
        "allocate":{"input":{"type":"object","properties":{"n":{"type":"integer"}}},
            "output":{"type":"string"}},
        "audit":{"input":{"$ref":"#/schemas/Via"}},
        "report":{"output":{"$ref":"#/operations/allocate/output"}}}));
    a["schemas"] = json!({"Via":{"$ref":"#/operations/allocate/input/properties/n"}});
    let incoming = |n: &str, out: &str| {
        doc(json!({"allocate":{
            "input":{"type":"object","properties":{"n":{"type":n}}},
            "output":{"type":out}}}))
    };
    f.two(a.clone(), incoming("integer", "number"));
    let out = f.run(&["merge", "a", "b", "--theirs"], 3);
    assert_eq!(
        stderr(&out),
        "error: replacing allocate's output in a would change operations outside the merge: report; nothing was written\nhint: make allocate's output a named schema first in your editor, with the references to it\n"
    );
    f.two(a, incoming("string", "number"));
    let out = f.run(&["merge", "a", "b", "--theirs"], 3);
    assert_eq!(
        stderr(&out),
        "error: replacing allocate's input and output in a would change operations outside the merge: audit, report; nothing was written\nhint: make allocate's input and output named schemas first in your editor, with the references to them\n"
    );
    // An identical slot, spelt differently, changes no one, where --theirs
    // replaces the operation for its other slot, which only <from> states.
    f.two(
        doc(json!({"allocate":{"input":{"type":"integer"}},
            "audit":{"input":{"$ref":"#/operations/allocate/input"}}})),
        doc(json!({"allocate":{"input":{"type":["integer"]},"output":{"type":"string"}}})),
    );
    let out = f.run(&["merge", "a", "b", "--theirs"], 0);
    assert_eq!(stderr(&out), "replaced allocate with allocate from b\n");
    // An $id declared in the slot reaches it too.
    f.two(
        doc(
            json!({"allocate":{"input":{"$id":"schema:amount","type":"integer"}},
            "audit":{"input":{"$ref":"schema:amount"}}}),
        ),
        doc(json!({"allocate":{"input":{"$id":"schema:amount","type":"string"}}})),
    );
    let out = f.run(&["merge", "a", "b", "--theirs"], 3);
    assert!(stderr(&out).starts_with(
        "error: replacing allocate's input in a would change operations outside the merge: audit;"
    ));
}
/// A binding <obi> keeps was written for its operation as it was: where
/// --theirs changes what that operation takes or returns, by replacing it
/// or a schema it reaches, merge warns after the summary, once per source,
/// with the pull check (e2e4-contracts F4). A binding taken from <from>
/// with the operation, or one whose operation's contract is unchanged,
/// gets no warning.
#[test]
fn merge_theirs_warns_that_kept_bindings_may_no_longer_match() {
    let f = Files::new();
    let sources = json!({"api":{"kind":"example.test@1"},"mcp":{"kind":"example.other@1"}});
    let mut a = doc(json!({
        "x":{"aliases":["pub"],"output":{"type":"string"}},
        "y":{"output":{"$ref":"#/schemas/S"}},
        "z":{"output":{"type":"string"}}}));
    a["schemas"] = json!({"S":{"type":"string"}});
    a["sources"] = sources.clone();
    a["bindings"] = json!({
        "x.api":{"operation":"x","source":"api"},
        "x.mcp":{"operation":"x","source":"mcp"},
        "y.api":{"operation":"y","source":"api"},
        "z.api":{"operation":"z","source":"api"}});
    let mut b = doc(json!({
        "pub":{"output":{"type":"integer"}},
        "y":{"output":{"$ref":"#/schemas/S"}},
        "z":{"description":"Changed words only.","output":{"type":"string"}}}));
    b["schemas"] = json!({"S":{"type":"integer"}});
    b["sources"] = sources;
    b["bindings"] = json!({"x.mcp":{"operation":"pub","source":"mcp"}});
    f.two(a, b);
    let out = f.run(&["merge", "a", "b", "--theirs"], 0);
    let lines: Vec<_> = stderr(&out).lines().collect();
    assert!(
        lines[0].starts_with("replaced x with pub from b"),
        "{lines:?}"
    );
    assert_eq!(
        lines[1..],
        [
            "warning: bindings x.api, y.api may no longer match source api, because --theirs changed x's output, y's output; ob source pull a api --check shows whether they do"
        ]
    );
}
/// Choice 76: the merge's report, written before the lines, carries each
/// warning it prints: the examples it makes fail, then the bindings it keeps
/// that may no longer match (the harness checks the entries).
#[test]
fn merge_reports_every_warning_it_prints() {
    let f = Files::new();
    let mut a = doc(json!({"x":{"input":{"type":"number"},"examples":{"e":{"input":2}}}}));
    a["sources"] = json!({"api":{"kind":"k@1"}});
    a["bindings"] = json!({"x.api":{"operation":"x","source":"api"}});
    let b = doc(json!({"x":{"input":{"type":"string"},"examples":{"e":{"input":2}}}}));
    f.two(a, b);
    for dry in [&["--dry-run"][..], &[]] {
        let args = [&["merge", "a", "b", "--theirs", "-F", "json"], dry].concat();
        let out = f.run(&args, 0);
        assert_eq!(
            warnings::check(&out.stdout, &out.stderr),
            [
                "example e of x: the merge changed the schema for its input value, which now fails the input schema",
                "binding x.api may no longer match source api, because --theirs changed x's input; ob source pull a api --check shows whether it does",
            ]
        );
        let details = &report(&out)["warnings"][0]["details"];
        assert_eq!(details.as_array().unwrap().len(), 1, "{details}");
    }
}
#[test]
fn merge_preserves_retained_bytes_and_permissions() {
    let f = Files::new();
    let old = " {\n   \"openbindings\":\"0.2.0\",\n   \"operations\": {\n       \"old\": { \"description\":\"keep  me\",\n \n   \"x-spelling\" : \"\\u0031\",\t\"aliases\" : [ \"x\" ] }\n   }\n}  ";
    f.write("a", old);
    f.json("b", doc(json!({"new":{}})));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(f.path("a"), fs::Permissions::from_mode(0o640)).unwrap();
    }
    f.run(&["merge", "a", "b", "--operation", "new"], 0);
    assert_eq!(
        f.read("a"),
        old.replace(
            "[ \"x\" ] }\n   }",
            "[ \"x\" ] },\n       \"new\": {}\n   }"
        )
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(f.path("a")).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }
}
#[test]
fn merge_warns_when_previously_satisfying_example_now_fails() {
    let f = Files::new();
    let a = doc(json!({"x":{"input":{"type":"number"},"examples":{"e":{"input":2}}}}));
    let b = doc(json!({"x":{"input":{"type":"string"},"examples":{"e":{"input":2}}}}));
    f.two(a, b);
    let out = f.run(&["merge", "a", "b", "--theirs"], 0);
    // As every edit warns, its problem located as ob validate --examples
    // locates it (round five follow-up).
    // The document is on one line, and stays on it (choice 76).
    let problem = "a:1:95: type: 2 is not a string (at /)";
    assert!(
        stderr(&out).contains(&format!(
            "warning: example e of x: the merge changed the schema for its input value, which now fails the input schema\n  {problem}\n"
        )),
        "{}",
        stderr(&out)
    );
    let examples = f.run(&["validate", "a", "--examples"], 1);
    assert!(
        String::from_utf8_lossy(&examples.stdout)
            .lines()
            .any(|line| line.trim_start() == problem),
        "{:?}",
        examples
    );
}

/// An OBI whose operation check takes a report `schema` as its input.
/// Standalone report-schema fragments are relative to their schema resource:
/// each keeps that identity when embedded, the definitions they share too.
fn report_schema(mut schema: Value) -> Value {
    let mut common: Value =
        serde_json::from_str(include_str!("../schemas/reports/1/common.json")).unwrap();
    schema["$id"] = json!("https://reports.test/1/report.json");
    common["$id"] = json!("https://reports.test/1/common.json");
    let mut obi = doc(json!({"check":{"input":schema}}));
    obi["schemas"] = json!({"common": common});
    obi
}
#[test]
fn report_schemas_accept_real_reports() {
    let f = Files::sample();
    let mut claimed: Value = serde_json::from_str(TASKS).unwrap();
    claimed["operations"]["completeTask"]["aliases"] = json!([DELETE]);
    f.json("claimed.obi.json", claimed);
    // The notes choice 73 added: names not carried, a slot not compared,
    // additional operations.
    f.write("notes-old.obi.json", NOTES_OLD);
    f.write("notes-new.obi.json", NOTES_NEW);
    for (command, input, schema, status) in [
        (
            "compat",
            vec!["notes-new.obi.json", "notes-old.obi.json"],
            include_str!("../schemas/reports/1/compat.json"),
            0,
        ),
        (
            "compat",
            vec![
                "claimed.obi.json",
                "acme-tasks.obi.json",
                "--operation",
                DELETE,
            ],
            include_str!("../schemas/reports/1/compat.json"),
            4,
        ),
        (
            "compat",
            vec!["tasks.obi.json", "acme-tasks.obi.json"],
            include_str!("../schemas/reports/1/compat.json"),
            1,
        ),
        (
            "merge",
            vec![
                "tasks.obi.json",
                "acme-tasks.obi.json",
                "--operation",
                DELETE,
                "--dry-run",
            ],
            include_str!("../schemas/reports/1/merge.json"),
            0,
        ),
    ] {
        let args = [&[command][..], &input, &["-F", "json"]].concat();
        let out = f.run(&args, status);
        let schema = serde_json::from_str(schema).unwrap();
        f.json("schema", report_schema(schema));
        f.write("result", stdout(&out));
        f.run(
            &[
                "validate",
                "schema",
                "--operation",
                "check",
                "--input",
                "@result",
            ],
            0,
        );
        f.write("result", "{}");
        f.run(
            &[
                "validate",
                "schema",
                "--operation",
                "check",
                "--input",
                "@result",
            ],
            1,
        );
    }
    // The claim of J17's dry run leaves the union coverage unresolved: the
    // schema lists that issue value, and only the values compat emits.
    let out = f.run(
        &[
            "compat",
            "claimed.obi.json",
            "acme-tasks.obi.json",
            "--operation",
            DELETE,
            "-F",
            "json",
        ],
        4,
    );
    let mut r = report(&out);
    assert_eq!(r["operations"][0]["issues"][0]["issue"], "unresolved");
    assert!(r["operations"][0]["issues"][0].get("keyword").is_none());
    r["operations"][0]["issues"][0]["issue"] = json!("undecided");
    f.json("result", r);
    let schema = serde_json::from_str(include_str!("../schemas/reports/1/compat.json")).unwrap();
    f.json("schema", report_schema(schema));
    f.run(
        &[
            "validate",
            "schema",
            "--operation",
            "check",
            "--input",
            "@result",
        ],
        1,
    );
}
/// Each issue value a comparison can emit is in the report schemas, compat's
/// and a refused merge's (section 5).
#[test]
fn compat_schema_enumerates_issue_values() {
    let schema: Value =
        serde_json::from_str(include_str!("../schemas/reports/1/common.json")).unwrap();
    let values = &schema["$defs"]["issues"]["items"]["properties"]["issue"]["enum"];
    assert_eq!(
        values,
        &json!([
            "missing",
            "input-incompatible",
            "output-incompatible",
            "outside-profile",
            "reference-cycle",
            "unresolved",
            "comparison-error"
        ])
    );
}

#[test]
fn merge_guard_rejects_duplicate_resource_identity_and_stale_claims() {
    let f = Files::new();
    f.two(
        doc(json!({"existing":{"output":{"$id":"urn:example:shared"}}})),
        doc(json!({"incoming":{"input":{"$id":"urn:example:shared"}}})),
    );
    let before = f.read("a");
    // The guard's sentence (STYLE S4): what the merge breaks, no code.
    let out = f.run(&["merge", "a", "b"], 3);
    assert!(
        stderr(&out).starts_with(
            "error: the merge introduces a violation of OBI-13, so nothing was written\n  a:"
        ),
        "{}",
        stderr(&out)
    );
    assert_eq!(f.read("a"), before);
    f.two(
        doc(json!({"existing":{"aliases":["incoming"],"input":{"type":"string"}}})),
        doc(json!({"incoming":{"input":{"type":"number"}}})),
    );
    f.run(&["merge", "a", "b", "--operation", "incoming"], 3);
}

/// A merge whose result would pass the byte limit is declined in the words
/// ob help documents gives the limit, as fmt and every change declines it,
/// never the SDK's (e2e6-ci F6).
#[test]
fn merge_past_the_byte_limit_is_declined_in_the_limits_words() {
    let f = Files::new();
    let pad = "x".repeat(openbindings_cli::document_limits::BYTES - 200);
    let a = format!(r#"{{"openbindings":"0.2.0","operations":{{}},"x-pad":"{pad}"}}"#);
    f.write("a", &a);
    f.json("b", doc(json!({"get":{"description":"d".repeat(300)}})));
    let refusal = "error: the result would exceed the admission limit of 72 MiB (75,497,472 bytes); nothing was written\nhint: reduce the size of the document before applying the edit\n";
    for extra in [&[][..], &["--dry-run", "-F", "json"]] {
        let out = f.run(&[&["merge", "a", "b"][..], extra].concat(), 3);
        assert_eq!(stderr(&out), refusal, "{extra:?}");
        assert_eq!(stdout(&out), "");
    }
    assert_eq!(f.read("a"), a);
}

#[test]
fn merge_detects_competing_replacements_and_handles_exact_snapshots() {
    let f = Files::new();
    f.two(
        doc(json!({"local":{"aliases":["a","b"],"input":{"type":"boolean"}}})),
        doc(json!({"a":{"input":{"type":"boolean"}},"b":{"input":{"type":"integer"}}})),
    );
    let before = f.read("a");
    let out = f.run(&["merge", "a", "b", "--theirs"], 3);
    assert!(stderr(&out).contains("competing operations"));
    assert_eq!(f.read("a"), before);
    f.json(
        "b",
        doc(json!({"z":{"input":{"$ref":"https://example.invalid/schema"}}})),
    );
    let out = f.run(&["merge", "b", "b"], 0);
    assert_eq!(stderr(&out), "no change\n");
    f.run(&["compat", "b", "b"], 4);
}

#[test]
fn deep_extension_patch_keeps_exact_json_without_a_serde_recursion_limit() {
    let f = Files::new();
    let literal = "[".repeat(1800) + "1.00e999" + &"]".repeat(1800);
    f.write("a", r#"{"openbindings":"0.2.0","operations":{}}"#);
    f.write(
        "b",
        &format!(r#"{{"openbindings":"0.2.0","operations":{{"x":{{"x-data":{literal}}}}}}}"#),
    );
    let out = f.run(&["merge", "a", "b", "--dry-run", "-F", "json"], 0);
    // Laid out as every patch value is, every token as spelled.
    let tokens: String = stdout(&out).split_whitespace().collect();
    assert!(tokens.contains(&literal));
}
/// A patch has one layout, its values laid out as every edit report lays
/// them out, whatever indentation the documents use (e2e4-dogfood F14,
/// e2e4-contracts F9).
#[test]
fn merge_patch_lays_out_values_as_every_patch_does() {
    let f = Files::new();
    f.write(
        "a",
        "{\n    \"openbindings\": \"0.2.0\",\n    \"version\": \"1\",\n    \"operations\": {}\n}\n",
    );
    f.write(
        "b",
        "{\n    \"openbindings\": \"0.2.0\",\n    \"version\": \"2\",\n    \"operations\": {\n        \"x\": {\n            \"description\": \"An operation whose description is long enough to need a line of its own.\",\n            \"tags\": [\n                \"t\"\n            ]\n        }\n    }\n}\n",
    );
    let out = f.run(&["merge", "a", "b", "--dry-run", "-F", "json"], 0);
    assert!(
        stdout(&out).contains(
            "      \"value\": {\n        \"description\": \"An operation whose description is long enough to need a line of its own.\",\n        \"tags\": [\"t\"]\n      }\n"
        ),
        "{}",
        stdout(&out)
    );
}
#[test]
fn credential_bearing_urls_are_refused_before_io() {
    let f = Files::new();
    f.json("doc", doc(json!({})));
    for cmd in ["compat", "merge"] {
        let out = f.run(
            &[cmd, "doc", "https://example:synthetic@example.invalid/doc"],
            2,
        );
        assert!(!stderr(&out).contains("synthetic"));
        assert!(out.stdout.is_empty());
    }
}

/// A server that accepts and never answers fails the read (exit 2) when the
/// retrieval's 30-second deadline passes, read as a document URL or an origin.
#[test]
#[ignore = "requires a loopback listener and waits 30s; run with cargo test --test compare -- --ignored"]
fn a_stalled_server_times_out() {
    use std::{net::TcpListener, thread, time::Instant};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        let held: Vec<_> = listener.incoming().take(2).collect();
        thread::sleep(std::time::Duration::from_secs(120));
        drop(held);
    });
    let f = Files::sample();
    let start = Instant::now();
    let children: Vec<_> = [format!("{origin}/doc.json"), origin.clone()]
        .into_iter()
        .map(|url| {
            let child = f
                .cmd(&["compat", &url, "tasks.obi.json"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            (url, child)
        })
        .collect();
    for (url, child) in children {
        let out = checked(child.wait_with_output().unwrap(), 2, &[&url]);
        // STYLE S4's read failure, naming the deadline (e2e7 ci F12).
        let said = format!("cannot read {url}: it did not answer within 30 seconds");
        assert!(stderr(&out).contains(&said), "{}", stderr(&out));
    }
    assert!(start.elapsed() < std::time::Duration::from_secs(90));
}

#[test]
#[ignore = "requires a loopback listener; run with cargo test --test compare -- --ignored"]
fn http_origin_discovery_and_direct_document_urls() {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::thread;
    fn server(path: &'static str, status: u16, body: String) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = BufReader::new(&stream);
            let mut line = String::new();
            request.read_line(&mut line).unwrap();
            assert!(line.starts_with(&format!("GET {path} HTTP/")));
            loop {
                line.clear();
                if request.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                assert!(!line.to_ascii_lowercase().starts_with("authorization:"));
            }
            write!(stream,"HTTP/1.1 {status} Status\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        });
        (format!("http://{addr}"), handle)
    }
    let f = Files::sample();
    let (url, server_thread) = server(
        "/.well-known/openbindings",
        200,
        notification_service().to_string(),
    );
    let out = f.run(
        &[
            "compat",
            &url,
            "tasks.obi.json",
            "--dependency",
            "assigneeNotifier",
        ],
        0,
    );
    assert_eq!(stdout(&out), include_str!("fixtures/compare/j26.txt"));
    server_thread.join().unwrap();
    for (path, code, expected) in [
        ("/revision", 200, 0),
        ("/revision", 404, 2),
        ("/revision", 403, 2),
        ("/.well-known/openbindings", 404, 1),
    ] {
        let (url, server_thread) = server(path, code, ACME.into());
        let arg = if path == "/revision" { url + path } else { url };
        let out = f.run(&["compat", "acme-tasks.obi.json", &arg, "-q"], expected);
        if code == 403 {
            assert!(stderr(&out).contains("refused access (HTTP 403)"));
        }
        server_thread.join().unwrap();
    }
    // A pull cannot change a document read from a URL (R1), so an
    // operation with no binding is given the editor's hint alone.
    let (url, server_thread) = server("/svc", 200, NOTES_SVC.into());
    f.write("old.obi.json", NOTES_OLD);
    let out = f.run(&["compat", &format!("{url}/svc"), "old.obi.json"], 0);
    assert_eq!(
        stderr(&out),
        "hint: write a binding for revoke in your editor; ob help obi shows the smallest binding\n"
    );
    server_thread.join().unwrap();
}

#[test]
fn imported_bindings_are_checked_against_the_final_reference_target() {
    let f = Files::new();
    let a = doc(
        json!({"keep":{"input":{"$ref":"#/operations/bridge/input"}},"bridge":{"input":{"type":"string"}}}),
    );
    let mut b =
        doc(json!({"keep":{"input":{"type":"string"}},"bridge":{"input":{"type":"number"}}}));
    b["sources"] = json!({"s":{"kind":"k"}});
    b["bindings"] = json!({"wire":{"operation":"keep","source":"s"}});
    f.two(a, b);
    f.run(&["merge", "a", "b", "--theirs", "--attach", "wire"], 0);
    let actual: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert_eq!(
        actual["operations"]["keep"]["input"],
        json!({"type":"string"})
    );
    assert_eq!(actual["bindings"]["wire"]["operation"], "keep");
    assert_eq!(
        actual["operations"]["bridge"]["input"],
        json!({"type":"number"})
    );
}

/// A kept operation is checked both ways against the merged result: the
/// replaced bridge makes keep accept more than <from>'s, which is compatible
/// as realized and not as consumed, so keep is replaced before it takes the
/// binding. The string and number above differ both ways, so that test would
/// pass with either check alone.
#[test]
fn a_kept_operation_the_merge_widens_is_replaced_to_take_the_binding() {
    let f = Files::new();
    let a = doc(
        json!({"keep":{"input":{"$ref":"#/operations/bridge/input"}},"bridge":{"input":{"type":"integer"}}}),
    );
    let mut b =
        doc(json!({"keep":{"input":{"type":"integer"}},"bridge":{"input":{"type":"number"}}}));
    b["sources"] = json!({"s":{"kind":"k"}});
    b["bindings"] = json!({"wire":{"operation":"keep","source":"s"}});
    f.two(a, b);
    f.run(&["merge", "a", "b", "--theirs", "--attach", "wire"], 0);
    let actual: Value = serde_json::from_str(&f.read("a")).unwrap();
    // Replaced, not left as the reference that now reaches a number.
    assert_eq!(
        actual["operations"]["keep"]["input"],
        json!({"type":"integer"})
    );
    assert_eq!(
        actual["operations"]["bridge"]["input"],
        json!({"type":"number"})
    );
    assert_eq!(actual["bindings"]["wire"]["operation"], "keep");
}

#[test]
fn dependency_typo_and_explicit_unbound_roles() {
    let f = Files::new();
    let mut contract = doc(json!({"x":{"input":{"type":"integer"}}}));
    contract["dependencies"] = json!({"notify":{"operation":"x"}});
    f.two(doc(json!({"x":{"input":{"type":"number"}}})), contract);
    assert!(
        stderr(&f.run(&["compat", "a", "b", "--dependency", "notifz"], 2))
            .contains("did you mean notify?")
    );
    for (role, code) in [("realized", 0), ("consumed", 1), ("both", 1)] {
        f.run(&["compat", "a", "b", "--check-as", role, "-q"], code);
    }
}

#[test]
fn colliding_binding_keeps_its_original_source_or_brings_the_selected_replacement() {
    let f = Files::new();
    let mut a = doc(json!({"old":{}}));
    a["bindings"] = json!({"b":{"operation":"old","source":"s"}});
    a["sources"] = json!({"s":{"kind":"k"}});
    let mut b = doc(json!({"new":{}}));
    b["bindings"] = json!({"b":{"operation":"new","source":"t"}});
    b["sources"] = json!({"t":{"kind":"k"}});
    f.two(a.clone(), b.clone());
    f.run(&["merge", "a", "b"], 3);
    f.run(&["merge", "a", "b", "--ours"], 0);
    let kept: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert_eq!(kept["bindings"], a["bindings"]);
    assert_eq!(kept["sources"], a["sources"]);
    assert_eq!(kept["operations"]["new"], b["operations"]["new"]);
    f.two(a, b);
    let r = report(&f.run(&["merge", "a", "b", "--theirs", "-F", "json"], 0));
    assert_eq!(r["replaced"][0]["pointer"], "/bindings/b");
    let taken: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert_eq!(taken["bindings"]["b"]["source"], "t");
}

/// A refusal names what cannot be done and keeps its code last (STYLE S4,
/// INVENTORY S4-14); its hint names a placeholder for standard input, never
/// `-` (S6-1); and compat -q hides the report, never the error (S11-1).
#[test]
fn refusals_name_the_consequence_and_quiet_keeps_errors() {
    let f = Files::new();
    f.json("good", doc(json!({})));
    f.write(
        "draft",
        r#"{"openbindings":"0.2.0","operations":{"a":{"summary":"x"}}}"#,
    );
    let line = "draft is non-conformant (OBI-02)";
    for (argv, consequence) in [
        (&["compat", "draft", "good"][..], "so it cannot be compared"),
        (&["compat", "good", "draft"], "so it cannot be compared"),
        (
            &["merge", "draft", "good"],
            "so nothing can be merged into it",
        ),
        (
            &["merge", "good", "draft"],
            "so its operations cannot be merged",
        ),
    ] {
        let out = f.run(argv, 3);
        assert_eq!(
            stderr(&out),
            format!(
                "error: {line}, {consequence} (ERR_DOCUMENT_NON_CONFORMANT)\n  draft:1:44: OBI-02: \"summary\" is not a field OpenBindings defines for an operation (at /operations/a/summary)\nhint: ob validate draft lists the findings\n"
            ),
            "{argv:?}"
        );
    }
    let text = f.read("draft");
    for (argv, placeholder) in [
        (&["compat", "-", "good"][..], "'<obi>'"),
        (&["compat", "good", "-"], "'<shared-contract>'"),
        (&["merge", "good", "-"], "'<from>'"),
    ] {
        let out = f.stdin(argv, &text, 3);
        assert!(
            stderr(&out).ends_with(&format!(
                "hint: ob validate {placeholder} lists the findings\n"
            )),
            "{argv:?}: {}",
            stderr(&out)
        );
    }
    let out = f.run(&["compat", "draft", "good", "-q"], 3);
    assert!(stderr(&out).starts_with("error: draft is non-conformant"));
    // Its hint is advice, as a report's is, and -q prints none (STYLE S11).
    assert!(!stderr(&out).contains("hint:"), "{}", stderr(&out));
    assert!(out.stdout.is_empty());
    let out = f.run(&["compat", "absent", "good", "-q"], 2);
    assert!(stderr(&out).starts_with("error: "), "{}", stderr(&out));
    f.write(
        "deep",
        &format!(
            r#"{{"openbindings":"0.2.0","operations":{{"a":{{"input":{}{}}}}}}}"#,
            "[".repeat(10_001),
            "]".repeat(10_001)
        ),
    );
    let out = f.run(&["compat", "deep", "good"], 4);
    assert!(
        stderr(&out).starts_with("error: deep is undetermined (OBI-01")
            && stderr(&out).contains(", so it cannot be compared (ERR_DOCUMENT_UNDETERMINED)\n"),
        "{}",
        stderr(&out)
    );
}

/// The remedies for a shared contract read from standard input name its
/// placeholder as an argv element of its own (STYLE S6, INVENTORY S6-2).
#[test]
fn remedies_name_a_placeholder_for_a_shared_contract_on_standard_input() {
    let f = Files::sample();
    let out = f.stdin(&["compat", "tasks.obi.json", "-", "-F", "json"], ACME, 1);
    let r = report(&out);
    let remedies = &r["operations"][2]["remedies"];
    assert_eq!(remedies[1]["argv"][3], "<shared-contract>");
    assert_eq!(
        remedies[1]["command"],
        "ob merge tasks.obi.json '<shared-contract>' --operation acme.tasks.deleteTask --no-bindings"
    );
    assert_eq!(
        stderr(&out),
        "hint: claim it for an operation that already does the job: add acme.tasks.deleteTask to its aliases\n\
         hint: or copy in its declaration, then bind it: ob merge tasks.obi.json '<shared-contract>' --operation acme.tasks.deleteTask --no-bindings\n"
    );
}

/// Several missing operations share the two hints, so they do not grow
/// with their number (e2e4-newcomer C-n, e2e4-contracts F8): the first says
/// the claim, the same edit for each; then one command copies all their
/// declarations in, and it runs. Each JSON entry keeps its own two
/// remedies, the alias first (choices 19, 74).
#[test]
fn several_missing_operations_share_two_hints() {
    let f = Files::new();
    f.two(doc(json!({"mine":{}})), doc(json!({"x":{},"y":{},"z":{}})));
    let out = f.run(&["compat", "a", "b"], 1);
    assert_eq!(
        stderr(&out),
        "hint: claim each for an operation that already does the job: add its published name to that operation's aliases\n\
         hint: or copy in their declarations, then bind them:\n    ob merge a b --operation x --operation y --operation z --no-bindings\n"
    );
    let r = report(&f.run(&["compat", "a", "b", "-F", "json"], 1));
    for (i, name) in ["x", "y", "z"].iter().enumerate() {
        assert_eq!(
            r["operations"][i]["remedies"],
            json!([
                {"remedy": "alias", "alias": name},
                {
                    "remedy": "merge",
                    "command": format!("ob merge a b --operation {name} --no-bindings"),
                    "argv": ["ob", "merge", "a", "b", "--operation", name, "--no-bindings"]
                }
            ])
        );
    }
    let out = f.stdin(&["compat", "a", "-"], &f.read("b"), 1);
    assert!(
        stderr(&out).contains(
            "ob merge a '<shared-contract>' --operation x --operation y --operation z --no-bindings\n"
        ),
        "{}",
        stderr(&out)
    );
    f.run(
        &[
            "merge",
            "a",
            "b",
            "--operation",
            "x",
            "--operation",
            "y",
            "--operation",
            "z",
            "--no-bindings",
        ],
        0,
    );
    f.run(&["compat", "a", "b"], 0);
}

/// A side header says no more than the lines under it (e2e4-contracts F3):
/// where one side has a definite issue beside an undecided one, each class
/// gets its own header, "breaks" over the definite, "may break" over the
/// undecided, and merge's conflict prints the same lines.
#[test]
fn compat_side_headers_follow_their_lines_class() {
    let f = Files::new();
    f.two(
        doc(json!({"x":{
            "input":{"type":"object","properties":{},"additionalProperties":false},
            "output":{"type":"string"}}})),
        doc(json!({"x":{
            "input":{"type":"object","properties":{"a":{"type":"string"}},"required":["a"],
                "additionalProperties":false},
            "output":{"type":"integer"}}})),
    );
    let lines = "  this breaks callers of b served by a (checked as realized):\n    output: a may produce the type \"string\", which b does not allow, at /\n  this may break callers of b served by a (checked as realized):\n    input: b requires the property \"a\", which a forbids with additionalProperties: false; the profile does not decide this, at /properties/a\n";
    let out = f.run(&["compat", "a", "b", "--check-as", "realized"], 1);
    assert!(stdout(&out).contains(lines), "{}", stdout(&out));
    // merge checks x, which neither document binds, both ways, compat's
    // default (choice 5): the realized lines are compat's.
    let out = f.run(&["merge", "a", "b"], 3);
    assert!(stderr(&out).contains(lines), "{}", stderr(&out));
}
/// Where a slot only references a named schema, the position an undecided
/// row names lies inside that schema, so the judge-by-hand hint shows it,
/// `ob show <doc> schemas/<key>`, in place of the operation, whose view
/// shows only the reference (choice 74, e2e7-contracts F3). A reference
/// with annotations beside it stands for its target too, as the issue's
/// locations read it; slots that reference different schemas, or none,
/// name the operation.
#[test]
fn judging_by_hand_shows_the_named_schema_a_slot_only_references() {
    let f = Files::new();
    let token = |pattern: bool| {
        let mut t = json!({"type":"string"});
        if pattern {
            t["pattern"] = json!("^t_");
        }
        json!({"type":"object","properties":{"accessToken":t}})
    };
    let side = |pattern: bool, output: Value| {
        json!({"openbindings":"0.2.0","schemas":{"Token":token(pattern)},
            "operations":{"mint":{"output":output}}})
    };
    let reference = json!({"$ref":"#/schemas/Token"});
    // Two operations that reference the same schemas share one hint.
    let mut a = side(true, reference.clone());
    a["operations"]["refresh"] = json!({"output": reference});
    let mut b = side(false, reference.clone());
    b["operations"]["refresh"] = json!({"output": reference});
    f.two(a, b);
    let out = f.run(&["compat", "a", "b", "--check-as", "realized"], 4);
    assert_eq!(
        stdout(&out)
            .matches("    output: pattern is outside the profile, at /properties/accessToken\n")
            .count(),
        2,
        "{}",
        stdout(&out)
    );
    assert_eq!(
        stderr(&out),
        "hint: to judge by hand, compare the two schemas:\n    ob show a schemas/Token\n    ob show b schemas/Token\n"
    );
    // The shared contract states the schema in the operation.
    f.two(
        side(
            true,
            json!({"$ref":"#/schemas/Token","description":"A token."}),
        ),
        side(false, token(false)),
    );
    let out = f.run(&["compat", "a", "b"], 4);
    assert_eq!(
        stderr(&out),
        "hint: to judge by hand, compare the schema and the operation:\n    ob show a schemas/Token\n    ob show b mint\n"
    );
    // Two slots that reference two schemas.
    let both = |pattern: bool| {
        json!({"openbindings":"0.2.0","schemas":{"Token":token(pattern),"Request":token(pattern)},
            "operations":{"mint":{"input":{"$ref":"#/schemas/Request"},"output":reference}}})
    };
    f.two(both(true), both(false));
    let out = f.run(&["compat", "a", "b", "--check-as", "realized"], 4);
    assert_eq!(
        stderr(&out),
        "hint: to judge by hand, compare the two operations:\n    ob show a mint\n    ob show b mint\n"
    );
}
/// The output says the profile's reasons in plain words: documents in place
/// of "candidate" and "target", and no code name such as outside-profile as
/// prose, in the text and the JSON detail alike (e2e3-contracts C3). An
/// undecided comparison gets a next step: for a new version of an unbound
/// contract whose consumed side alone fails, the realized check, named by
/// the question it answers; otherwise the two operations side by side
/// (e2e3-contracts F2: ob diff compares by key and leads back to compat).
#[test]
fn compat_text_names_documents_and_gives_a_next_step_for_no_verdict() {
    let f = Files::new();
    let get = |properties: Value| json!({"input":{"type":"object","properties":properties,"required":["key"],"additionalProperties":false}});
    f.json(
        "v1",
        doc(json!({"get": get(json!({"key":{"type":"string"}}))})),
    );
    f.json(
        "v2",
        doc(json!({"get": get(json!({"key":{"type":"string"},"consistent":{"type":"boolean"}}))})),
    );
    let out = f.run(&["compat", "v2", "v1"], 4);
    assert!(
        stdout(&out).contains(
            "\n  this may break callers of v2 served by v1 (checked as consumed):\n    input: v2 allows the property \"consistent\", which v1 forbids with additionalProperties: false; the profile does not decide this, at /properties/consistent\n"
        ),
        "{}",
        stdout(&out)
    );
    assert_eq!(
        stderr(&out),
        "hint: ob compat v2 v1 --check-as realized checks only whether v2 serves the callers of v1\n"
    );
    f.run(&["compat", "v2", "v1", "--check-as", "realized"], 0);
    // An explicit --check-as is the user's choice: the other next step,
    // which also serves two versions, where neither can change to match.
    let out = f.run(&["compat", "v1", "v2", "--check-as", "realized"], 4);
    assert_eq!(
        stderr(&out),
        "hint: to judge by hand, compare the two operations:\n    ob show v1 get\n    ob show v2 get\n"
    );
    let r = report(&f.run(&["compat", "v2", "v1", "-F", "json"], 4));
    assert_eq!(r["operations"][0]["issues"][0]["issue"], "outside-profile");
    // Incompatibilities name the documents, in text and JSON.
    f.json("n", doc(json!({"get":{"input":{"type":"number"}}})));
    f.json(
        "s",
        doc(json!({"get":{"input":{"type":"string"},"output":{"type":"array"}}})),
    );
    f.json(
        "o",
        doc(json!({"get":{"input":{"type":"string"},"output":{"type":["array","object"]}}})),
    );
    let out = f.run(&["compat", "n", "s", "--check-as", "realized"], 1);
    assert!(
        stdout(&out)
            .contains("\n    input: n does not allow the type \"string\", which s allows, at /\n"),
        "{}",
        stdout(&out)
    );
    let out = f.run(&["compat", "o", "s", "--check-as", "realized"], 1);
    assert!(
        stdout(&out).contains(
            "\n    output: o may produce the type \"object\", which s does not allow, at /\n"
        ),
        "{}",
        stdout(&out)
    );
    let r = report(&f.run(
        &["compat", "o", "s", "--check-as", "realized", "-F", "json"],
        1,
    ));
    assert_eq!(
        r["operations"][0]["issues"][0]["detail"],
        "o may produce the type \"object\", which s does not allow, at /"
    );
    // Both documents have the same pointers: an error names the one it is in.
    f.json(
        "cycle",
        doc(json!({"get":{"input":{"$ref":"#/operations/get/input"}}})),
    );
    let out = f.run(&["compat", "cycle", "s", "--check-as", "realized"], 4);
    assert!(
        stdout(&out).contains("reference-cycle: a reference closes a cycle, at /\n"),
        "{}",
        stdout(&out)
    );
    for out in [
        f.run(&["compat", "v2", "v1"], 4),
        f.run(&["compat", "o", "s"], 1),
        f.run(&["compat", "n", "s"], 1),
    ] {
        for word in [
            "outside-profile",
            "unresolved:",
            "candidate",
            "target",
            "variant",
        ] {
            assert!(!stdout(&out).contains(word), "{word}: {}", stdout(&out));
        }
    }
}

/// A JSON issue says what the text line says, with its parts as members:
/// the side it was checked as, the slot, the position as a JSON Pointer
/// into the slot's schema, and where each document states that position
/// (e2e3-contracts F7, e2e3-dogfood F4). A keyword the profile repeats as
/// position and rule is named once.
#[test]
fn compat_json_issues_carry_the_pointer_and_each_documents_location() {
    let f = Files::new();
    f.json(
        "shared",
        doc(json!({"put":{
            "input":{"type":"object","properties":{"meta":{"type":"object"}}},
            "output":{"type":"object","properties":{"at":{"type":"string"}}}}})),
    );
    f.json(
        "mine",
        doc(json!({"put":{
            "input":{"type":"object","properties":{"meta":{"type":"object","additionalProperties":false}}},
            "output":{"type":"object"}}})),
    );
    let cmd = ["compat", "mine", "shared", "--check-as", "realized"];
    let out = f.run(&cmd, 1);
    assert!(
        stdout(&out).contains(
            "\n  this breaks callers of shared served by mine (checked as realized):\n    input: mine forbids additional properties, which shared allows, at /properties/meta\n    output: mine does not declare the property \"at\", so the profile reads it as allowing every type there; shared allows only strings, at /properties/at\n"
        ),
        "{}",
        stdout(&out)
    );
    let r = report(&f.run(&[&cmd[..], &["-F", "json"]].concat(), 1));
    assert_eq!(
        r["operations"][0]["issues"],
        json!([
            {"issue":"input-incompatible","checkedAs":"realized","slot":"input","pointer":"/properties/meta",
             "detail":"mine forbids additional properties, which shared allows, at /properties/meta",
             "locations":[
                {"document":"shared","pointer":"/operations/put/input/properties/meta","line":1,"column":76,"offset":75},
                {"document":"mine","pointer":"/operations/put/input/properties/meta","line":1,"column":76,"offset":75}]},
            {"issue":"output-incompatible","checkedAs":"realized","slot":"output","pointer":"/properties/at",
             "detail":"mine does not declare the property \"at\", so the profile reads it as allowing every type there; shared allows only strings, at /properties/at",
             "locations":[{"document":"shared","pointer":"/operations/put/output/properties/at","line":1,"column":141,"offset":140}]}
        ])
    );
    // A position the profile does not decide: the slot, then the pointer.
    f.json(
        "open",
        doc(json!({"put":{"input":{"type":"object","properties":{"meta":{"type":"object","propertyNames":{"maxLength":3}}}}}})),
    );
    let r = report(&f.run(
        &[
            "compat",
            "open",
            "shared",
            "--check-as",
            "realized",
            "-F",
            "json",
        ],
        4,
    ));
    assert_eq!(r["operations"][0]["issues"][0]["issue"], "outside-profile");
    assert_eq!(
        r["operations"][0]["issues"][0]["pointer"],
        "/properties/meta"
    );
    assert_eq!(
        r["operations"][0]["issues"][0]["detail"],
        "propertyNames is outside the profile, at /properties/meta"
    );
}

/// What about a property explains a difference there is named, also through
/// a reference the SDK locates: a property one version requires and the
/// other rules out with additionalProperties: false (e2e2-contracts, whose
/// reverse check said only that the profile does not decide), a property
/// one side leaves undeclared in an open object (e2e2-newcomer), and an
/// outside keyword behind a reference. Nothing is named through a schema
/// whose other keywords could change what holds there.
#[test]
fn compat_names_the_cause_of_a_difference_at_a_property() {
    let f = Files::new();
    let revoke = |properties: Value, required: Value| {
        json!({"input":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
            "output":{"$ref":"#/schemas/Info"}})
    };
    let info = |properties: Value| json!({"Info":{"type":"object","properties":properties}});
    let mut old =
        doc(json!({"revoke": revoke(json!({"token":{"type":"string"}}), json!(["token"]))}));
    old["schemas"] = info(json!({"token":{"type":"string"}}));
    let mut new = doc(json!({"revoke": revoke(
        json!({"token":{"type":"string"},"reason":{"type":"string"}}),
        json!(["token", "reason"])
    )}));
    new["schemas"] = info(json!({"token":{"type":"string"},"issuer":{"type":"string"}}));
    f.json("old", old.clone());
    f.json("new", new.clone());
    let cmd = ["compat", "old", "new", "--check-as", "realized"];
    let out = f.run(&cmd, 1);
    assert_eq!(
        stdout(&out),
        "new: 1 operation, profile OB-2020-12 0.1

PUBLISHED NAME   OPERATION   IDENTIFIED BY   CHECKED AS   VERDICT
revoke           revoke      key             realized     incompatible
  this breaks callers of new served by old (checked as realized):
    output: old does not declare the property \"issuer\", so the profile reads it as allowing every type there; new allows only strings, at /properties/issuer
  this may break callers of new served by old (checked as realized):
    input: new requires the property \"reason\", which old forbids with additionalProperties: false; the profile does not decide this, at /properties/reason

verdict: incompatible (1 incompatible; 1 has no binding)
"
    );
    let r = report(&f.run(&[&cmd[..], &["-F", "json"]].concat(), 1));
    assert_eq!(r["operations"][0]["issues"][0]["issue"], "outside-profile");
    assert_eq!(
        r["operations"][0]["issues"][0]["detail"],
        "new requires the property \"reason\", which old forbids with additionalProperties: false; the profile does not decide this, at /properties/reason"
    );
    // The undecided input alone, with the next step for two versions.
    old["schemas"] = new["schemas"].clone();
    f.json("old", old.clone());
    let out = f.run(&cmd, 4);
    assert_eq!(
        stderr(&out),
        "hint: to judge by hand, compare the two operations:\n    ob show old revoke\n    ob show new revoke\n"
    );
    // An outside keyword behind a reference is named as at a literal one.
    let mut pinned = old.clone();
    pinned["operations"]["revoke"]["input"]["properties"]["token"] =
        json!({"$ref":"#/schemas/Token"});
    pinned["schemas"]["Token"] = json!({"type":"string","pattern":"^t_"});
    f.json("pinned", pinned);
    let out = f.run(&["compat", "old", "pinned", "--check-as", "realized"], 4);
    assert!(
        stdout(&out)
            .contains("\n    input: pattern is outside the profile, at /properties/token\n"),
        "{}",
        stdout(&out)
    );
    // A reference beside another keyword could add to what holds: no cause
    // is claimed through it, though the profile still decides.
    old["schemas"] = json!({
        "Info":{"$ref":"#/schemas/Base","type":"object"},
        "Base":{"type":"object","properties":{"token":{"type":"string"}}}
    });
    f.json("old", old);
    let out = f.run(&cmd, 1);
    assert!(
        stdout(&out).contains("\n    output: old may produce the type \"array\", which new does not allow, at /properties/issuer\n"),
        "{}",
        stdout(&out)
    );
}

/// Where the sending side states no type, the profile reads it as allowing
/// every type, and the SDK's reason names the first that fails, one
/// arbitrary type (e2e4-contracts F7): the row says what each side allows
/// instead, in the draft's words (J8), at the slot's root and below it, for
/// an input and an output. A sending side with types keeps the SDK's type.
#[test]
fn compat_says_what_each_side_allows_where_one_states_no_type() {
    let f = Files::new();
    f.two(
        doc(json!({"get":{"input":{"type":"string"},
            "output":{"properties":{"a":{"type":"string"}}}}})),
        doc(json!({"get":{"input":{"description":"Anything."},
            "output":{"type":"object","properties":{"a":{"type":"string"},"x":{"type":["string","null"]}}}}})),
    );
    let cmd = ["compat", "a", "b", "--check-as", "realized"];
    let out = f.run(&cmd, 1);
    assert!(
        stdout(&out).contains(
            "\n    input: b's input states no type of its own, so the profile reads it as allowing every type; a allows only strings, at /\n    output: a's output states no type of its own, so the profile reads it as allowing every type; b allows only objects, at /\n"
        ),
        "{}",
        stdout(&out)
    );
    f.json(
        "a",
        doc(
            json!({"get":{"output":{"type":"object","properties":{"a":{"type":"string"},"x":{}}}}}),
        ),
    );
    let r = report(&f.run(&[&cmd[..], &["-F", "json"]].concat(), 1));
    assert_eq!(
        r["operations"][0]["issues"][0]["detail"],
        "a states no type of its own there, so the profile reads it as allowing every type; b allows only strings or null, at /properties/x"
    );
    // The profile reads true as {}, so a true reads alike, as a slot or in it.
    for (slot, at) in [
        (
            json!(true),
            "a's output states no type of its own, so the profile reads it as allowing every type; b allows only objects, at /",
        ),
        (
            json!({"type":"object","properties":{"a":{"type":"string"},"x":true}}),
            "a states no type of its own there, so the profile reads it as allowing every type; b allows only strings or null, at /properties/x",
        ),
    ] {
        f.json("a", doc(json!({"get":{"output":slot}})));
        let r = report(&f.run(&[&cmd[..], &["-F", "json"]].concat(), 1));
        assert_eq!(r["operations"][0]["issues"][0]["detail"], at);
    }
}
/// An outside-profile issue carries keyword, the keyword the profile left
/// undecided, where the words name it (choice 74, owner item 2): a sole
/// keyword outside the profile, a oneOf, or additionalProperties: false
/// against a property the other side declares, which the profile's Objects
/// rule leaves undecided. Where the words name none, nor does the JSON, and
/// an unresolved issue has none.
#[test]
fn outside_profile_issues_carry_the_keyword_left_undecided() {
    let f = Files::new();
    let issue = |a: Value, b: Value| {
        f.two(
            doc(json!({"get":{"input":a}})),
            doc(json!({"get":{"input":b}})),
        );
        let r = report(&f.run(
            &["compat", "a", "b", "--check-as", "realized", "-F", "json"],
            4,
        ));
        r["operations"][0]["issues"][0].clone()
    };
    let string = json!({"type":"string"});
    let i = issue(json!({"type":"string","pattern":"^t_"}), string.clone());
    assert_eq!(
        (&i["issue"], &i["keyword"]),
        (&json!("outside-profile"), &json!("pattern"))
    );
    let i = issue(
        json!({"type":"object","properties":{},"additionalProperties":false}),
        json!({"type":"object","properties":{"a":{"type":"string"}},"additionalProperties":false}),
    );
    assert_eq!(i["keyword"], "additionalProperties", "{i}");
    assert!(
        i["detail"]
            .as_str()
            .unwrap()
            .contains("forbids with additionalProperties: false"),
        "{i}"
    );
    let i = issue(
        json!({"oneOf":[string.clone(),{"type":"null"}]}),
        string.clone(),
    );
    assert_eq!(i["keyword"], "oneOf", "{i}");
    // Two keywords outside the profile at the position: the words name
    // neither, so neither does the JSON.
    let i = issue(
        json!({"type":"string","pattern":"^t_","not":{"const":"x"}}),
        string.clone(),
    );
    assert_eq!(i["issue"], "outside-profile");
    assert!(i.get("keyword").is_none(), "{i}");
    // keyword follows issue, as section 5 lists them.
    f.two(
        doc(json!({"get":{"input":{"type":"string","pattern":"^t_"}}})),
        doc(json!({"get":{"input":string}})),
    );
    let out = f.run(
        &["compat", "a", "b", "--check-as", "realized", "-F", "json"],
        4,
    );
    assert!(
        stdout(&out)
            .contains("\"issue\": \"outside-profile\",\n          \"keyword\": \"pattern\",\n"),
        "{}",
        stdout(&out)
    );
}
/// Every keyword the profile does not compare is named, whatever keywords it
/// does compare, annotations or extensions stand beside it, in the text and
/// in JSON (choice 74, J31); two such keywords, a root false, and a
/// reference or an allOf beside one, which normalization may merge, keep the
/// sentence that names none.
#[test]
fn compat_names_the_keyword_outside_the_profile() {
    let f = Files::new();
    let detail = |old: &Value, new: &Value| {
        f.two(
            doc(json!({"get":{"output":old}})),
            doc(json!({"get":{"output":new}})),
        );
        let cmd = ["compat", "a", "b", "--check-as", "consumed"];
        let r = report(&f.run(&[&cmd[..], &["-F", "json"]].concat(), 4));
        let issue = r["operations"][0]["issues"][0].clone();
        assert_eq!(issue["issue"], "outside-profile", "{old} {new}");
        let detail = issue["detail"].as_str().unwrap().to_owned();
        let out = f.run(&cmd, 4);
        assert!(stdout(&out).contains(&detail), "{detail}: {}", stdout(&out));
        (issue.get("keyword").cloned(), detail)
    };
    let base = json!({
        "type":["object","array","string","integer"],"title":"T","default":1,"format":"f",
        "examples":[1],"minLength":1,"minItems":1,"items":{"type":"string"},
        "minimum":0,"properties":{"a":{"enum":["x"]}},"additionalProperties":true,
        "x-mine":1});
    for (keyword, value) in [
        ("multipleOf", json!(5)),
        ("contains", json!({})),
        ("dependentRequired", json!({"a":["b"]})),
        ("unevaluatedProperties", json!(false)),
        ("propertyNames", json!({"maxLength":3})),
        ("minProperties", json!(1)),
        ("if", json!({"type":"string"})),
        ("patternProperties", json!({"^a":{}})),
        ("nullable", json!(true)),
        ("pattern", json!("^t_")),
        ("uniqueItems", json!(true)),
        ("not", json!({"const":1})),
        ("a\nb", json!(1)),
    ] {
        let mut with = base.clone();
        with[keyword] = value;
        let shown = keyword.replace('\n', "\\u000a");
        for (old, new) in [(&base, &with), (&with, &base)] {
            assert_eq!(
                detail(old, new),
                (
                    Some(json!(keyword)),
                    format!("{shown} is outside the profile, at /")
                )
            );
        }
    }
    let none = "the schemas differ in a way the profile does not decide, at /";
    for (old, new) in [
        (
            json!({"type":"string"}),
            json!({"type":"string","pattern":"a","not":{}}),
        ),
        (
            json!({"pattern":"a"}),
            json!({"pattern":"a","allOf":[{"minLength":1}]}),
        ),
        (json!({"type":"string"}), json!(false)),
    ] {
        assert_eq!(detail(&old, &new), (None, none.to_owned()));
    }
}
/// A oneOf stops the profile at a position where the schemas differ (rule
/// 0a): the row names it and the document that uses it, at the position the
/// comparison reports, where it said only that the profile does not decide
/// (e2e4-dogfood F2). An authored allOf, which normalization may merge
/// away, names no cause.
#[test]
fn compat_names_a_oneof_boundary() {
    let f = Files::new();
    let get = |output: Value| json!({"get":{"output":output}});
    let one = json!({"oneOf":[{"type":"object"},{"type":"null"}],"description":"Or null."});
    let any = json!({"anyOf":[{"type":"object"},{"type":"null"}]});
    f.two(doc(get(any.clone())), doc(get(one.clone())));
    let cmd = ["compat", "a", "b", "--check-as", "realized"];
    let line = |text: &str| format!("\n    output: {text}\n");
    let out = f.run(&cmd, 4);
    assert!(
        stdout(&out).contains(&line(
            "b uses oneOf, which the profile does not decide where the schemas differ, at /"
        )),
        "{}",
        stdout(&out)
    );
    let r = report(&f.run(&[&cmd[..], &["-F", "json"]].concat(), 4));
    assert_eq!(r["operations"][0]["issues"][0]["pointer"], "");
    let nested = |inner: Value| json!({"type":"object","properties":{"doc":inner}});
    f.two(
        doc(get(nested(
            json!({"oneOf":[{"type":"string"},{"type":"null"}]}),
        ))),
        doc(get(nested(one))),
    );
    assert!(stdout(&f.run(&cmd, 4)).contains(&line(
        "both use oneOf, which the profile does not decide where the schemas differ, at /properties/doc"
    )));
    f.two(
        doc(get(any)),
        doc(get(json!({"allOf":[
            {"type":"object","additionalProperties":false},
            {"properties":{"x":{}}}
        ]}))),
    );
    let out = f.run(&cmd, 4);
    assert!(
        stdout(&out).contains(&line(
            "the schemas differ in a way the profile does not decide, at /"
        )),
        "{}",
        stdout(&out)
    );
}
/// PUBLISHED NAME is the name that identified the operation, as IDENTIFIED
/// BY says how (e2e2-newcomer saw the shared contract's key beside "key"
/// when the match was its alias). Rows follow the shared contract's
/// document order (adopt, gone, zz as written), as every other list does
/// (e2e3-dogfood C6), not the published names' order.
#[test]
fn compat_shows_the_published_name_that_matched() {
    let f = Files::new();
    f.two(
        doc(json!({"x":{"aliases":["aa"]},"adoptPet":{}})),
        doc(json!({"adopt":{"aliases":["adoptPet"]},"zz":{"aliases":["aa"]},"gone":{}})),
    );
    let cmd = ["compat", "a", "b", "--check-as", "realized"];
    let out = f.run(&cmd, 1);
    assert_eq!(
        stdout(&out),
        "b: 3 operations, profile OB-2020-12 0.1

PUBLISHED NAME   OPERATION   IDENTIFIED BY   CHECKED AS   VERDICT
adoptPet         adoptPet    key             realized     compatible
  adoptPet does not carry adopt, which b publishes for it
gone             -           -               -            missing
  no operation of a carries gone, so this breaks callers of b served by a
aa               x           alias           realized     compatible
  x does not carry zz, which b publishes for it

verdict: incompatible (2 compatible, 1 missing; 2 have no binding)
"
    );
    let r = report(&f.run(&[&cmd[..], &["-F", "json"]].concat(), 1));
    let rows: Vec<_> = r["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| {
            (
                o["publishedName"].clone(),
                o["operation"].clone(),
                o["identifiedBy"].clone(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            (json!("adoptPet"), json!("adoptPet"), json!("key")),
            (json!("gone"), Value::Null, Value::Null),
            (json!("aa"), json!("x"), json!("alias")),
        ]
    );
}

/// --dependency never answers no beside a compatible verdict without saying
/// why (the newcomer user test), and shows an operation with no bindings.
/// Its answer is the one result line: no verdict line beside it disagrees
/// (e2e3-provider F10).
#[test]
fn dependency_answer_says_why_an_operation_cannot_serve() {
    let f = Files::sample();
    let mut remind = notification_service();
    remind["bindings"] = json!({});
    remind.as_object_mut().unwrap().remove("sources");
    f.json("remind", remind);
    let cmd = [
        "compat",
        "remind",
        "tasks.obi.json",
        "--dependency",
        "assigneeNotifier",
    ];
    let out = f.run(&cmd, 1);
    assert!(
        stdout(&out).ends_with(
            "  bindings   none\n\nanswer: no operation can serve assigneeNotifier, because send has no binding\n"
        ),
        "{}",
        stdout(&out)
    );
    let mut http = notification_service();
    http["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("send.grpc");
    f.json("http", http);
    let out = f.run(
        &[
            "compat",
            "http",
            "tasks.obi.json",
            "--dependency",
            "assigneeNotifier",
        ],
        1,
    );
    assert!(stdout(&out).ends_with(
        "answer: no operation can serve assigneeNotifier, because no binding of send meets the kinds\n"
    ));
    f.json("none", doc(json!({})));
    let out = f.run(
        &[
            "compat",
            "none",
            "tasks.obi.json",
            "--dependency",
            "assigneeNotifier",
        ],
        1,
    );
    assert!(stdout(&out).ends_with(
        "answer: no operation can serve assigneeNotifier, because no operation of none carries notifications.send\n"
    ));
}

/// What merge copies takes the document's layout through the writer every
/// edit shares, so a formatted document stays formatted (the CI user test
/// found fmt --check failing right after a merge).
#[test]
fn merge_writes_copied_entries_in_the_documents_layout() {
    let f = Files::new();
    let four = |value: &Value| {
        let mut out = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
        let mut ser = serde_json::Serializer::with_formatter(&mut out, formatter);
        serde::Serialize::serialize(value, &mut ser).unwrap();
        String::from_utf8(out).unwrap()
    };
    let mut from = doc(json!({
        "send": {"description": "Send a message to every subscriber of a channel, now.",
            "input": {"type": "object", "properties": {"channel": {"type": "string"}, "text": {"$ref": "#/schemas/Text"}}, "required": ["channel"]}},
        "count": {"output": {"type": "integer"}}
    }));
    from["sources"] = json!({"api": {"kind": "fixture.openapi@1"}});
    from["bindings"] = json!({"send.api": {"operation": "send", "source": "api"}});
    from["schemas"] = json!({"Text": {"type": "string", "maxLength": 500}});
    f.write("from", &four(&from));
    f.run(&["init", "a.obi.json", "--name", "A"], 0);
    f.run(&["merge", "a.obi.json", "from", "--operation", "send"], 0);
    let out = f.run(&["fmt", "--check", "a.obi.json"], 0);
    assert!(out.stdout.is_empty(), "{}", f.read("a.obi.json"));
    // Into maps that exist, and replacing an entry under --theirs.
    f.run(&["merge", "a.obi.json", "from"], 0);
    f.run(&["fmt", "--check", "a.obi.json"], 0);
    from["operations"]["count"]["output"] = json!({"type": "string", "description": "A count, spelled out in words for a person to read aloud."});
    f.write("from", &four(&from));
    f.run(&["merge", "a.obi.json", "from", "--theirs"], 0);
    f.run(&["fmt", "--check", "a.obi.json"], 0);
    let got: Value = serde_json::from_str(&f.read("a.obi.json")).unwrap();
    assert_eq!(got["operations"]["count"], from["operations"]["count"]);
    assert_eq!(got["schemas"], from["schemas"]);
}

/// The --theirs summary says only what happened (STYLE S7, e2e4-contracts
/// C6): the key kept where <from>'s differs, the aliases kept where there
/// were some, the aliases added where any were, never "added no alias".
#[test]
fn merge_theirs_summary_says_only_what_happened() {
    let f = Files::new();
    let cases = [
        (
            json!({"x":{"aliases":["n"]}}),
            json!({"x":{"input":{}}}),
            "replaced x with x from b, keeping its aliases\n",
        ),
        (
            json!({"x":{}}),
            json!({"x":{"input":{},"aliases":["n","m"]}}),
            "replaced x with x from b; added aliases n, m to x\n",
        ),
        (
            json!({"x":{"aliases":["pub"]}}),
            json!({"pub":{"input":{}}}),
            "replaced x with pub from b, keeping its key and its aliases\n",
        ),
        (
            json!({"x":{"aliases":["n"]}}),
            json!({"n":{"input":{},"aliases":["o"]}}),
            "replaced x with n from b, keeping its key and its aliases; added alias o to x\n",
        ),
    ];
    for (ours, theirs, summary) in cases {
        let mut ours = doc(ours);
        ours["operations"]["x"]["input"] = json!({"type":"string"});
        f.two(ours, doc(theirs));
        assert_eq!(stderr(&f.run(&["merge", "a", "b", "--theirs"], 0)), summary);
    }
    // Replaced or left as compatible, an operation is named with the aliases
    // it gains (e2e10-steward 12).
    f.two(
        doc(json!({"mine":{"aliases":["n"],"input":{}},"two":{"input":{}},"same":{}})),
        doc(json!({
            "n":{"aliases":["o"],"input":{"type":"string"}},
            "two":{"aliases":["p","q"],"input":{"type":"string"}},
            "same":{"aliases":["r"]}})),
    );
    let out = f.run(&["merge", "a", "b", "--theirs"], 0);
    assert_eq!(
        stderr(&out),
        "replaced mine with n from b, keeping its key and its aliases; added alias o to mine; replaced two with two from b; added aliases p, q to two; skipped operation same as already compatible; added alias r to same\n"
    );
}
/// --theirs takes <from>'s operation whole; the summary lists the fields of
/// the replaced one that the replacement does not have (the newcomer user
/// test lost a description, tags, an output and an example unawares).
#[test]
fn merge_theirs_lists_the_fields_it_drops() {
    let f = Files::new();
    // In the document's order.
    f.write(
        "a",
        r#"{"openbindings": "0.2.0", "operations": {"createTask": {"description": "Create a task.",
            "tags": ["write"], "input": {"type": "object", "properties": {"title": {"type": "string"}}},
            "output": {"type": "object"}, "examples": {"basic": {"input": {"title": "x"}}}}}}"#,
    );
    f.json(
        "b",
        doc(json!({"createTask": {"input": {"type": "object", "properties": {"title": {"type": "integer"}}}}})),
    );
    let out = f.run(&["merge", "a", "b", "--theirs"], 0);
    assert_eq!(
        stderr(&out),
        "replaced createTask with createTask from b; dropped 4 fields of createTask: description, tags, output, examples\n"
    );
    let mut a = doc(json!({"x": {}}));
    a["sources"] = json!({"s": {"kind": "k"}});
    a["bindings"] = json!({"x.s": {"operation": "x", "source": "s", "description": "Ours."}});
    let mut b = doc(json!({"x": {}}));
    b["sources"] = json!({"s": {"kind": "k"}});
    b["bindings"] = json!({"x.s": {"operation": "x", "source": "s", "idempotent": true}});
    f.two(a, b);
    let out = f.run(&["merge", "a", "b", "--theirs", "--attach", "x.s"], 0);
    assert!(
        stderr(&out).contains("replaced binding x.s; dropped 1 field of x.s: description"),
        "{}",
        stderr(&out)
    );
}

/// The summary gives each kind of change once, with its count and keys
/// (STYLE S7), not one clause per entry (the CI and newcomer user tests
/// read one line of twenty-two "added ..." clauses).
#[test]
fn merge_summary_counts_each_kind_of_change() {
    let f = Files::new();
    let mut b = doc(
        json!({"a": {"input": {"$ref": "#/schemas/A"}}, "b": {"output": {"$ref": "#/schemas/B"}}, "c": {}}),
    );
    b["schemas"] = json!({"A": {"type": "string"}, "B": {"type": "number"}});
    f.two(doc(json!({"c": {"description": "Ours."}})), b);
    let out = f.run(&["merge", "a", "b"], 0);
    assert_eq!(
        stderr(&out),
        "added 2 operations: a, b; added 2 schemas: A, B; skipped operation c as already compatible\n"
    );
}

/// The summary and the report list what the merge did in the order of the
/// document it wrote, where the entries copied keep <from>'s order (STYLE
/// S12), never sorted by key (e2e7-contracts C4).
#[test]
fn merge_lists_follow_the_documents_order() {
    let f = Files::new();
    f.write(
        "a",
        r#"{"openbindings": "0.2.0", "operations": {
  "late": {"description": "Ours."},
  "early": {"description": "Ours."}
}}"#,
    );
    f.write(
        "b",
        r##"{"openbindings": "0.2.0", "operations": {
  "zeta": {"input": {"$ref": "#/schemas/Zed"}},
  "alpha": {"output": {"$ref": "#/schemas/Able"}},
  "mid": {},
  "early": {},
  "late": {}
},
"sources": {"web": {"kind": "k"}, "api": {"kind": "k"}},
"bindings": {
  "zeta.web": {"operation": "zeta", "source": "web"},
  "alpha.api": {"operation": "alpha", "source": "api"}
},
"schemas": {"Zed": {"type": "string"}, "Able": {"type": "number"}}}"##,
    );
    let out = f.run(&["merge", "a", "b", "--dry-run", "-F", "json"], 0);
    let r = report(&out);
    let pointers: Vec<_> = r["added"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["pointer"].as_str().unwrap())
        .collect();
    assert_eq!(
        pointers,
        [
            "/operations/zeta",
            "/operations/alpha",
            "/operations/mid",
            "/sources/web",
            "/sources/api",
            "/bindings/zeta.web",
            "/bindings/alpha.api",
            "/schemas/Zed",
            "/schemas/Able"
        ]
    );
    assert_eq!(r["skipped"], json!(["late", "early"]));
    let out = f.run(&["merge", "a", "b"], 0);
    assert_eq!(
        stderr(&out),
        "added 3 operations: zeta, alpha, mid; added 2 sources: web, api; added 2 bindings: zeta.web, alpha.api; added 2 schemas: Zed, Able; skipped 2 operations as already compatible: late, early\n"
    );
    // The document written holds them in that order.
    let written = f.read("a");
    let at = |key: &str| written.find(&format!("\"{key}\":")).unwrap();
    let keys: Vec<_> = "late early zeta alpha mid web api zeta.web alpha.api Zed Able"
        .split(' ')
        .collect();
    assert!(keys.windows(2).all(|w| at(w[0]) < at(w[1])), "{written}");
    // --theirs replaces in place: its sentences and the report follow <obi>.
    f.write(
        "a",
        r#"{"openbindings": "0.2.0", "operations": {
  "late": {"input": {"type": "string"}},
  "early": {"input": {"type": "string"}}
}}"#,
    );
    f.write(
        "b",
        r#"{"openbindings": "0.2.0", "operations": {
  "early": {"input": {"type": "number"}},
  "late": {"input": {"type": "number"}}
}}"#,
    );
    let out = f.run(
        &["merge", "a", "b", "--theirs", "--dry-run", "-F", "json"],
        0,
    );
    let r = report(&out);
    let replaced: Vec<_> = r["replaced"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["pointer"].as_str().unwrap())
        .collect();
    assert_eq!(replaced, ["/operations/late", "/operations/early"]);
    let out = f.run(&["merge", "a", "b", "--theirs"], 0);
    assert_eq!(
        stderr(&out),
        "replaced late with late from b; replaced early with early from b\n"
    );
}

/// A command suggested for a document read from standard input names its
/// placeholder, never `-`, whose bytes cannot be read twice (STYLE S6).
#[test]
fn hints_for_standard_input_name_the_placeholder() {
    let f = Files::new();
    let external = doc(json!({"c":{"input":{"$ref":"https://example.com/s.json"}}}));
    f.json("obj", doc(json!({"c":{"input":{"type":"object"}}})));
    let out = f.stdin(&["compat", "obj", "-"], &external.to_string(), 4);
    assert_eq!(
        stderr(&out),
        "hint: ob bundle '<shared-contract>' embeds it\n"
    );
    // A conflict with a document read from standard input names it <stdin>.
    f.json("pi", doc(json!({"p":{"input":{"type":"integer"}}})));
    let ours = doc(json!({"x":{"input":{"type":"string"},"aliases":["p"]}})).to_string();
    let out = f.stdin(&["merge", "-", "pi", "--operation", "p"], &ours, 3);
    assert!(
        stderr(&out).contains(
            "\n  this breaks callers of pi served by <stdin> (checked as realized):\n    input: <stdin> does not allow the type \"integer\", which pi allows, at /\n"
        ),
        "{}",
        stderr(&out)
    );
}

/// Choice 74 (item 18; STYLE S10): a dry run prints, on standard error, the
/// summary the merge would print, every clause in the conditional, with
/// -F json as without; standard output keeps the diff or the report.
#[test]
fn a_merge_dry_run_says_what_it_would_do_in_every_clause() {
    let f = Files::sample();
    let merge = ["merge", "tasks.obi.json", "acme-tasks.obi.json", "--theirs"];
    let would = "would replace listTasks with acme.tasks.listTasks from acme-tasks.obi.json, \
                 keeping its key and its aliases; would add operation acme.tasks.deleteTask; \
                 would skip operation createTask as already compatible\n";
    let dry = f.run(&[&merge[..], &["--dry-run"]].concat(), 0);
    assert!(stdout(&dry).starts_with("--- tasks.obi.json\n"));
    assert!(String::from_utf8_lossy(&dry.stderr).starts_with(would));
    let json = f.run(&[&merge[..], &["--dry-run", "-F", "json"]].concat(), 0);
    assert!(stdout(&json).starts_with("{\n  \"formatVersion\": 1,"));
    assert!(String::from_utf8_lossy(&json.stderr).starts_with(would));
    let applied = f.run(&merge, 0);
    let done = would
        .replace("would replace", "replaced")
        .replace("would add", "added")
        .replace("would skip", "skipped");
    assert!(String::from_utf8_lossy(&applied.stderr).starts_with(&done));
}

fn cancel_documents() -> (Value, Value) {
    let ours = doc(json!({"cancel":{"description":"Cancel a draft invoice","input":true}}));
    let mut from = doc(json!({"cancel":{"description":"End a contract","input":true}}));
    from["sources"] = json!({"crm":{"kind":"k"}});
    from["bindings"] = json!({"cancel.crm":{"operation":"cancel","source":"crm"}});
    (ours, from)
}

#[test]
fn merge_never_attaches_by_name_shape_or_alias() {
    let f = Files::new();
    let (mut ours, from) = cancel_documents();
    for operation in [
        ours["operations"].clone(),
        from["operations"].clone(),
        json!({"draft":{"aliases":["cancel"],"input":true}}),
    ] {
        ours["operations"] = operation;
        f.two(ours.clone(), from.clone());
        let before = f.read("a");
        for extra in [
            &[][..],
            &["--operation", "cancel"],
            &["--dry-run"],
            &["--theirs"],
            &["--native", "--theirs"],
        ] {
            let out = f.run(&[&["merge", "a", "b", "-F", "json"][..], extra].concat(), 3);
            assert_eq!(f.read("a"), before);
            let r = report(&out);
            assert_eq!(r["applied"], false);
            assert_eq!(r["conflicts"][0]["part"], "binding");
            assert_eq!(r["conflicts"][0]["key"], "cancel.crm");
            assert_eq!(r["conflicts"][0]["attach"], json!(["cancel.crm"]));
            assert!(
                stderr(&out).contains("--attach cancel.crm"),
                "{}",
                stderr(&out)
            );
        }
    }
}

#[test]
fn merge_distinguishes_a_control_character_from_its_literal_escape() {
    let f = Files::new();
    let (ours, mut from) = cancel_documents();
    let binding = from["bindings"]["cancel.crm"].clone();
    let keys = ["a\nb", r"a\u000ab"];
    from["bindings"] = json!({});
    for key in keys {
        from["bindings"][key] = binding.clone();
    }
    f.two(ours.clone(), from.clone());
    let before = f.read("a");
    let out = f.run(&["merge", "a", "b", "-F", "json"], 3);
    assert_eq!(f.read("a"), before);
    let r = report(&out);
    let conflicts = r["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 2);
    for key in keys {
        let one = conflicts.iter().find(|it| it["key"] == key).unwrap();
        let pointer = format!("/bindings/{key}");
        assert_eq!(
            pointers(&one["locations"]),
            [pointer.as_str(), "/operations/cancel"]
        );
        let shown = serde_json::to_string(key).unwrap();
        assert!(stderr(&out).contains(&shown));
        assert!(one["message"].as_str().unwrap().contains(&shown));

        f.two(ours.clone(), from.clone());
        let chosen = f.run(&["merge", "a", "b", "--attach", key], 0);
        assert!(stderr(&chosen).contains(&format!("added binding {shown}")));
        let got: Value = serde_json::from_str(&f.read("a")).unwrap();
        assert_eq!(got["bindings"].as_object().unwrap().len(), 1);
        assert_eq!(got["bindings"][key], binding);
    }
}

#[test]
fn merge_attach_keeps_punctuation_case_and_repeated_keys_exact() {
    let f = Files::new();
    let (ours, mut from) = cancel_documents();
    let binding = from["bindings"]["cancel.crm"].clone();
    from["bindings"] = json!({});
    for key in ["-route", "Route,a", "route,a", "x\0y"] {
        from["bindings"][key] = binding.clone();
    }
    f.two(ours, from);
    let refused = f.run(&["merge", "a", "b"], 3);
    assert!(stderr(&refused).contains("--attach=-route"));
    assert!(stderr(&refused).contains("null character"));
    f.run(
        &[
            "merge",
            "a",
            "b",
            "--attach=-route",
            "--attach",
            "Route,a",
            "--attach",
            "Route,a",
        ],
        0,
    );
    let got: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert_eq!(got["bindings"], json!({"-route":binding,"Route,a":binding}));
}

#[test]
fn merge_ours_leaves_an_existing_operation_unbound() {
    let f = Files::new();
    let (ours, from) = cancel_documents();
    f.two(ours, from);
    let before = f.read("a");
    let out = f.run(&["merge", "a", "b", "--ours", "-F", "json"], 0);
    assert_eq!(f.read("a"), before);
    assert_eq!(
        pointers(&report(&out)["bindingsSkipped"]),
        ["/bindings/cancel.crm"]
    );
}

#[test]
fn merge_attaches_only_chosen_bindings_and_can_be_repeated() {
    let f = Files::new();
    let (ours, mut from) = cancel_documents();
    from["sources"]["other"] = json!({"kind":"k"});
    from["bindings"]["cancel.other"] = json!({"operation":"cancel","source":"other"});
    from["operations"]["new"] = json!({});
    from["bindings"]["new.crm"] = json!({"operation":"new","source":"crm"});
    f.two(ours, from);
    let before = f.read("a");
    let cmd = [
        "merge",
        "a",
        "b",
        "--attach",
        "cancel.crm",
        "--ours",
        "-F",
        "json",
    ];
    let preview = report(&f.run(&[&cmd[..], &["--dry-run"]].concat(), 0));
    assert_eq!(preview["applied"], false);
    assert_eq!(f.read("a"), before);
    let done = report(&f.run(&cmd, 0));
    assert_eq!(done["patch"], preview["patch"]);
    assert_eq!(
        pointers(&done["bindingsSkipped"]),
        ["/bindings/cancel.other"]
    );
    let written = f.read("a");
    let got: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(got["bindings"]["cancel.crm"]["operation"], "cancel");
    assert_eq!(got["bindings"]["new.crm"]["operation"], "new");
    assert!(got["sources"].get("other").is_none());
    assert!(got["bindings"].get("cancel.other").is_none());
    assert_eq!(report(&f.run(&cmd, 0))["patch"], json!([]));
    assert_eq!(f.read("a"), written);
    f.run(&["merge", "a", "b", "--attach", "cancel.other"], 0);
    let all = f.read("a");
    assert_eq!(
        report(&f.run(&["merge", "a", "b", "-F", "json"], 0))["patch"],
        json!([])
    );
    assert_eq!(f.read("a"), all);
}

#[test]
fn merge_binding_replacement_needs_both_the_choice_and_the_binding() {
    let f = Files::new();
    let (_, from) = cancel_documents();
    let mut ours = from.clone();
    ours["bindings"]["cancel.crm"]["data"] = json!({"action":"preview"});
    f.two(ours, from);
    let before = f.read("a");
    let out = f.run(&["merge", "a", "b", "-F", "json"], 3);
    let said = stderr(&out);
    assert!(
        said.ends_with(
            "\n  to replace your binding with this one, use --theirs --attach cancel.crm\nhint: keep what a has with --ours, or take what b has with --theirs --attach cancel.crm\n"
        ),
        "{said}"
    );
    let conflict = report(&out)["conflicts"][0].take();
    assert_eq!(conflict["reason"], "differs");
    assert_eq!(conflict["attach"], json!(["cancel.crm"]));
    f.run(&["merge", "a", "b", "--theirs"], 3);
    f.run(&["merge", "a", "b", "--attach", "cancel.crm"], 3);
    f.run(&["merge", "a", "b", "--attach", "cancel.crm", "--ours"], 0);
    assert_eq!(f.read("a"), before);
    f.run(
        &["merge", "a", "b", "--attach", "cancel.crm", "--theirs"],
        0,
    );
    let got: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert!(got["bindings"]["cancel.crm"].get("data").is_none());
}

/// Where the operation conflicts too, the incoming side needs the bindings with it. The
/// hint has the options as they work, and the report has the keys.
#[test]
fn merge_offers_the_incoming_side_of_an_operation_with_its_new_binding() {
    let f = Files::new();
    let (ours, mut from) = cancel_documents();
    from["operations"]["cancel"]["input"] = json!({"type": "string"});
    let binding = from["bindings"]["cancel.crm"].clone();
    for (key, option) in [
        ("cancel.crm", "--attach cancel.crm"),
        ("cancel crm", "--attach 'cancel crm'"),
        ("-route", "--attach=-route"),
    ] {
        from["bindings"] = json!({ key: binding });
        let mut ours = ours.clone();
        ours["operations"]["cancel"]["input"] = json!({"type": "number"});
        f.two(ours, from.clone());
        let out = f.run(&["merge", "a", "b", "-F", "json"], 3);
        let hint = format!(
            "\nhint: keep what a has with --ours, or take what b has with --theirs {option}\n"
        );
        assert!(stderr(&out).ends_with(&hint), "{}", stderr(&out));
        let conflicts = report(&out)["conflicts"].take();
        assert_eq!(conflicts.as_array().unwrap().len(), 1);
        assert_eq!(conflicts[0]["part"], "operation");
        assert_eq!(conflicts[0]["attach"], json!([key]));

        f.run(&["merge", "a", "b", "--ours", "--dry-run"], 0);
        f.run(&["merge", "a", "b", "--theirs"], 3);
        // Without bindings there is nothing to attach.
        let bare = f.run(&["merge", "a", "b", "--no-bindings", "-F", "json"], 3);
        assert!(!stderr(&bare).contains("--attach"), "{}", stderr(&bare));
        assert!(report(&bare)["conflicts"][0].get("attach").is_none());

        let attach = format!("--attach={key}");
        f.run(&["merge", "a", "b", "--theirs", &attach], 0);
        let got: Value = serde_json::from_str(&f.read("a")).unwrap();
        assert_eq!(got["operations"], from["operations"]);
        assert_eq!(got["bindings"], from["bindings"]);
    }
}

/// Who gives the options of the hint in place of those before must not lose a binding
/// that was chosen with them. Each side names those that it brings.
#[test]
fn merge_keeps_the_bindings_that_were_chosen_in_the_hint_for_a_side() {
    let f = Files::new();
    let (mut ours, mut from) = cancel_documents();
    ours["operations"]["cancel"]["input"] = json!({"type": "number"});
    from["operations"]["cancel"]["input"] = json!({"type": "string"});
    ours["operations"]["list"] = json!({"input": true});
    from["operations"]["list"] = json!({"input": true});
    from["bindings"]["list.crm"] = json!({"operation": "list", "source": "crm"});
    f.two(ours, from);
    let chosen = ["--attach", "cancel.crm", "--attach", "list.crm"];
    let out = f.run(&[&["merge", "a", "b"][..], &chosen].concat(), 3);
    let hint = "\nhint: keep what a has with --ours --attach list.crm, or take what b has with --theirs --attach cancel.crm --attach list.crm\n";
    assert!(stderr(&out).ends_with(hint), "{}", stderr(&out));
    let before = f.read("a");
    for (options, bindings) in [
        (&["--ours", "--attach", "list.crm"][..], &["list.crm"][..]),
        (
            &["--theirs", "--attach", "cancel.crm", "--attach", "list.crm"],
            &["cancel.crm", "list.crm"],
        ),
    ] {
        f.write("a", &before);
        f.run(&[&["merge", "a", "b"][..], options].concat(), 0);
        let got: Value = serde_json::from_str(&f.read("a")).unwrap();
        let keys: Vec<_> = got["bindings"].as_object().unwrap().keys().collect();
        assert_eq!(keys, bindings);
    }
}

/// The incoming binding can have the key of a binding for another operation.
#[test]
fn merge_names_an_operation_that_loses_its_last_binding() {
    let f = Files::new();
    let bound = |operation: &str| {
        let mut one = doc(json!({ operation: {} }));
        one["sources"] = json!({"crm": {"kind": "k"}});
        one["bindings"] = json!({"s": {"operation": operation, "source": "crm"}});
        one
    };
    f.two(bound("refund"), bound("pay"));
    let theirs = ["merge", "a", "b", "--theirs"];
    let would =
        "refund would have no binding, because --theirs would give binding s to pay".to_owned();
    let dry = f.run(&[&theirs[..], &["--dry-run", "-F", "json"]].concat(), 0);
    let warnings = report(&dry)["warnings"].take();
    let messages: Vec<_> = (warnings.as_array().unwrap().iter())
        .map(|warning| warning["message"].as_str().unwrap())
        .collect();
    assert_eq!(messages, [would]);
    f.run(&["merge", "a", "b", "--ours", "--dry-run"], 0);
    let done = f.run(&theirs, 0);
    let now = "warning: refund now has no binding, because --theirs gave binding s to pay\n";
    assert!(stderr(&done).contains(now), "{}", stderr(&done));

    // One that has another binding can still be called.
    let mut ours = bound("refund");
    ours["bindings"]["other"] = json!({"operation": "refund", "source": "crm"});
    f.two(ours, bound("pay"));
    let out = f.run(&theirs, 0);
    assert!(!stderr(&out).contains("no binding"), "{}", stderr(&out));
}

/// `b` has `checkout`, a graph of its `pay` and `notify`, and `a` has a `pay` of its own.
fn checkout_documents() -> (Value, Value) {
    let mut ours = doc(json!({"pay": {}}));
    ours["sources"] = json!({"till": {"kind": "k"}});
    ours["bindings"] = json!({"pay.till": {"operation": "pay", "source": "till"}});
    let mut from = doc(json!({"pay": {}, "notify": {}, "checkout": {}}));
    from["sources"] =
        json!({"shop": {"kind": "k"}, "graphs": {"kind": "local.operation-graph.r1"}});
    from["bindings"] = json!({
        "pay.shop": {"operation": "pay", "source": "shop"},
        "notify.shop": {"operation": "notify", "source": "shop"},
        "checkout.graph": {"operation": "checkout", "source": "graphs", "data": {
            "nodes": {"charge": {"operation": "pay"}, "tell": {"operation": "notify"}},
            "edges": [["$input", "charge"], ["charge", "tell"], ["tell", "$output"]]
        }}
    });
    (ours, from)
}

/// A graph names operations by their keys, so in another document a step can lead
/// nowhere, or to an operation that does another job. The merge says so of each step,
/// and changes neither the graph nor the operation.
#[test]
fn merge_names_the_steps_of_a_graph_that_lost_their_operation() {
    let f = Files::new();
    let (ours, from) = checkout_documents();
    let about = "binding checkout.graph for checkout is a graph, and not all of its steps";
    let own = "It may do another job than pay in b";
    let one = ["merge", "a", "b", "--operation", "checkout"];
    f.two(ours.clone(), from.clone());
    let dry = f.run(&[&one[..], &["--dry-run", "-F", "json"]].concat(), 0);
    assert_eq!(
        report(&dry)["warnings"],
        json!([{
            "message": format!("{about} would lead to an operation that came with it"),
            "details": [
                format!("step charge would call the operation pay that a already had. {own}"),
                "step tell names operation notify, which a would not have. --operation notify brings it from b"
            ]
        }])
    );
    let done = f.run(&one, 0);
    let said = format!(
        "warning: {about} lead to an operation that came with it\n  step charge calls the operation pay that a already had. {own}\n  step tell names operation notify, which a does not have. --operation notify brings it from b\n"
    );
    assert!(stderr(&done).contains(&said), "{}", stderr(&done));
    let got: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert_eq!(got["operations"]["pay"], ours["operations"]["pay"]);
    assert_eq!(got["bindings"]["pay.till"], ours["bindings"]["pay.till"]);
    assert_eq!(
        got["bindings"]["checkout.graph"],
        from["bindings"]["checkout.graph"]
    );
    // The graph is there already, and nothing changes.
    let again = f.run(&one, 0);
    assert!(!stderr(&again).contains("graph"), "{}", stderr(&again));

    // With all of b, only the step that has a's own operation remains.
    f.two(ours.clone(), from.clone());
    let all = f.run(&["merge", "a", "b", "--ours"], 0);
    assert!(
        stderr(&all).contains("step charge calls"),
        "{}",
        stderr(&all)
    );
    assert!(!stderr(&all).contains("step tell"), "{}", stderr(&all));

    // An alias is no key, and a graph finds an operation by its key alone.
    let mut alias = ours;
    alias["operations"] = json!({"buy": {"aliases": ["pay"]}});
    alias["bindings"]["pay.till"]["operation"] = json!("buy");
    f.two(alias, from);
    let out = f.run(&one, 0);
    let line = "\n  step charge names operation pay, which a does not have under that key. It is an alias of buy there\n";
    assert!(stderr(&out).contains(line), "{}", stderr(&out));
}

/// The merge matches operations by their aliases too, and a graph does not. So naming
/// the operation can change nothing, and then no option is offered.
#[test]
fn merge_offers_an_operation_for_a_step_only_where_that_brings_it() {
    let f = Files::new();
    let (mut ours, mut from) = checkout_documents();
    ours["operations"]["acme.notify"] = json!({});
    from["operations"]["notify"] = json!({"aliases": ["acme.notify"]});
    for options in [&["--ours"][..], &["--ours", "--operation", "checkout"]] {
        f.two(ours.clone(), from.clone());
        let out = f.run(&[&["merge", "a", "b"][..], options].concat(), 0);
        let line = "\n  step tell names operation notify, which a does not have\n";
        assert!(stderr(&out).contains(line), "{}", stderr(&out));
        // What the option would have done.
        let named = ["merge", "a", "b", "--ours", "--operation", "notify"];
        f.run(&named, 0);
        let got: Value = serde_json::from_str(&f.read("a")).unwrap();
        assert!(got["operations"].get("notify").is_none(), "{got}");
    }
}

#[test]
fn merge_says_that_it_cannot_read_a_graph() {
    let f = Files::new();
    let (ours, mut from) = checkout_documents();
    let data = &mut from["bindings"]["checkout.graph"]["data"];
    data["edge"] = data["edges"].take();
    data.as_object_mut().unwrap().remove("edges");
    f.two(ours, from.clone());
    let out = f.run(&["merge", "a", "b", "--operation", "checkout"], 0);
    let said = "warning: binding checkout.graph for checkout is a graph that ob cannot read, so its steps were not checked\n  a graph has nodes and edges, and no \"edge\"\n";
    assert!(stderr(&out).contains(said), "{}", stderr(&out));
    let got: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert_eq!(
        got["bindings"]["checkout.graph"],
        from["bindings"]["checkout.graph"]
    );
}

#[test]
fn merge_says_nothing_of_a_graph_whose_operations_are_the_same() {
    let f = Files::new();
    let (_, from) = checkout_documents();
    // Nothing there yet, and then the very same `pay`.
    let mut same = doc(json!({"pay": {}}));
    same["sources"] = json!({"shop": {"kind": "k"}});
    same["bindings"] = json!({"pay.shop": from["bindings"]["pay.shop"]});
    for ours in [doc(json!({})), same] {
        f.two(ours, from.clone());
        let out = f.run(&["merge", "a", "b"], 0);
        assert!(!stderr(&out).contains(" is a graph"), "{}", stderr(&out));
    }
    // The same key of a source that calls something else is another job. A merge of
    // `checkout` alone does not compare the two.
    let mut other = doc(json!({"pay": {}}));
    other["sources"] = json!({"shop": {"kind": "k", "data": 1}});
    other["bindings"] = json!({"pay.shop": from["bindings"]["pay.shop"]});
    f.two(other, from);
    let out = f.run(&["merge", "a", "b", "--operation", "checkout"], 0);
    assert!(
        stderr(&out).contains("step charge calls"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn merge_attachment_is_an_exact_key_in_the_selected_donor() {
    let f = Files::new();
    let (ours, mut from) = cancel_documents();
    from["operations"]["other"] = json!({});
    f.two(ours, from);
    let before = f.read("a");
    for extra in [
        &["--attach", "cancel"][..],
        &["--attach", "all"],
        &["--attach", "cancel.crm", "--no-bindings"],
        &["--attach", "cancel.crm", "--operation", "other"],
    ] {
        f.run(&[&["merge", "a", "b"][..], extra].concat(), 2);
        assert_eq!(f.read("a"), before);
    }
    f.run(&["merge", "a", "b", "--no-bindings"], 0);
    let got: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert!(got.get("sources").is_none());
    assert!(got.get("bindings").is_none());
}

#[test]
fn merge_attach_all_only_selects_a_binding_literally_named_all() {
    let f = Files::new();
    let (ours, mut from) = cancel_documents();
    from["bindings"]["all"] = json!({"operation":"cancel","source":"crm"});
    f.two(ours, from);
    let out = f.run(&["merge", "a", "b", "--attach=all", "-F", "json"], 0);
    assert_eq!(
        pointers(&report(&out)["bindingsSkipped"]),
        ["/bindings/cancel.crm"]
    );
    let got: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert_eq!(got["bindings"].as_object().unwrap().len(), 1);
    assert_eq!(got["bindings"]["all"]["operation"], "cancel");
}
