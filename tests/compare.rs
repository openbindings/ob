//! End-to-end contracts for the two-document commands. The two sample OBIs
//! are shared with validate. Derived versions contain just the session edits.
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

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
    assert!(out.stderr.is_empty());
}
#[test]
fn j10_diff_groups_pointer_changes_and_patch_replays() {
    let f = Files::sample();
    f.next();
    let cmd = ["diff", "tasks.obi.json", "tasks-next.obi.json"];
    let out = f.run(&cmd, 0);
    assert_eq!(stdout(&out), include_str!("fixtures/compare/j10.txt"));
    // An operation changed, so diff points to the check for callers (the
    // compare user test); the J10 transcript gains this line. compat takes
    // the new document first, the reverse of diff's order, so the hint says
    // which serves whom (e2e-ci read the order as a mistake).
    let hint = "hint: ob compat tasks-next.obi.json tasks.obi.json checks whether tasks-next.obi.json still serves the callers of tasks.obi.json\n";
    assert_eq!(stderr(&out), hint);
    assert_eq!(
        stderr(&f.run(&[&cmd[..], &["-F", "json"]].concat(), 0)),
        hint
    );
    let out = f.stdin(&["diff", "-", "tasks-next.obi.json"], TASKS, 0);
    assert_eq!(
        stderr(&out),
        "hint: ob compat tasks-next.obi.json <before> checks whether tasks-next.obi.json still serves the callers of <stdin>\n"
    );
    let mut relabelled: Value = serde_json::from_str(TASKS).unwrap();
    relabelled["version"] = json!("1.4.1");
    relabelled["operations"]["listTasks"]["tags"] = json!(["read"]);
    f.json("relabelled.obi.json", relabelled);
    let out = f.run(&["diff", "tasks.obi.json", "relabelled.obi.json"], 0);
    assert!(out.stderr.is_empty(), "{}", stderr(&out));
    let out = f.run(&[&cmd[..], &["--patch", "--exit-code"]].concat(), 1);
    let ops = report(&out);
    let mut replay: Value = serde_json::from_str(TASKS).unwrap();
    let rows: Vec<_> = ops
        .as_array()
        .unwrap()
        .iter()
        .map(|v| (v["op"].as_str().unwrap(), v["path"].as_str().unwrap()))
        .collect();
    // Draft issue D3: each replace first tests the value it replaces, so the
    // J10 transcript's jq listing gains the two test rows.
    assert_eq!(
        rows,
        vec![
            ("test", "/version"),
            ("replace", "/version"),
            ("add", "/operations/completeTask/input/properties/doneBy"),
            ("test", "/operations/completeTask/input/required"),
            ("replace", "/operations/completeTask/input/required"),
            ("add", "/operations/archiveTask"),
            ("add", "/bindings/archiveTask.http")
        ]
    );
    for op in ops.as_array().unwrap() {
        let path = op["path"].as_str().unwrap();
        if op["op"] == "test" {
            assert_eq!(replay.pointer(path), Some(&op["value"]));
            continue;
        }
        let (parent, key) = path.rsplit_once('/').unwrap();
        replay.pointer_mut(parent).unwrap()[key] = op["value"].clone();
    }
    assert_eq!(
        replay,
        serde_json::from_str::<Value>(&f.read("tasks-next.obi.json")).unwrap()
    );
}
/// For a change to an operation no binding or dependency names, diff's
/// compat hint carries --check-as realized, as compat's page says a new
/// version of an unbound contract is checked (e2e2-contracts found it only
/// there); bound operations are checked as their use says (J10 above).
/// diff's hint gives compat's default, which checks an unbound operation
/// both ways, so it hides no break: --check-as realized would miss a
/// narrowed output, which breaks only the callers of the new version served
/// by an implementation of the old (e2e3-dogfood F2).
#[test]
fn diff_hint_points_at_the_check_that_hides_no_break() {
    let f = Files::sample();
    f.acme_next();
    let out = f.run(
        &["diff", "acme-tasks.obi.json", "acme-tasks-next.obi.json"],
        0,
    );
    assert_eq!(
        stderr(&out),
        "hint: ob compat acme-tasks-next.obi.json acme-tasks.obi.json checks whether acme-tasks-next.obi.json still serves the callers of acme-tasks.obi.json, and an implementation of acme-tasks.obi.json the callers of acme-tasks-next.obi.json\n"
    );
    f.run(
        &["compat", "acme-tasks-next.obi.json", "acme-tasks.obi.json"],
        4,
    );
    // A narrowed output: compatible as realized, a break as consumed, and
    // the hint's command reports it.
    let v1 = doc(json!({"get":{"output":{"type":"object","properties":{"a":{"type":"string"}}}}}));
    let mut v2 = v1.clone();
    v2["operations"]["get"]["output"]["required"] = json!(["a"]);
    f.two(v1, v2);
    let hint = stderr(&f.run(&["diff", "a", "b"], 0)).to_owned();
    assert!(!hint.contains("--check-as"), "{hint}");
    f.run(&["compat", "b", "a", "--check-as", "realized"], 0);
    let out = f.run(&["compat", "b", "a"], 1);
    assert!(
        stdout(&out).contains(
            "\n  this breaks callers of b served by a (checked as consumed):\n    output: "
        ),
        "{}",
        stdout(&out)
    );
    // A named schema may serve any operation: one unbound operation is enough.
    let mut v1 = doc(json!({"get":{"output":{"$ref":"#/schemas/T"}},"put":{}}));
    v1["schemas"] = json!({"T":{"type":"string"}});
    v1["sources"] = json!({"s":{"kind":"k"}});
    v1["bindings"] = json!({"get.s":{"operation":"get","source":"s"}});
    let mut v2 = v1.clone();
    v2["schemas"]["T"] = json!({"type":"number"});
    f.two(v1.clone(), v2);
    assert!(
        stderr(&f.run(&["diff", "a", "b"], 0))
            .contains(" b a checks whether b still serves the callers of a, and an implementation of a the callers of b\n")
    );
    // Every operation bound: the hint is as before.
    v1["bindings"]["put.s"] = json!({"operation":"put","source":"s"});
    let mut v2 = v1.clone();
    v2["schemas"]["T"] = json!({"type":"number"});
    f.two(v1, v2);
    assert_eq!(
        stderr(&f.run(&["diff", "a", "b"], 0)),
        "hint: ob compat b a checks whether b still serves the callers of a\n"
    );
}

/// A carried patch applies to a copy that matches <before> where it
/// replaces or removes, and fails, writing nothing, on one that diverged.
#[test]
fn diff_patch_tests_what_it_replaces_or_removes() {
    let f = Files::sample();
    f.next();
    let out = f.run(
        &["diff", "tasks.obi.json", "tasks-next.obi.json", "--patch"],
        0,
    );
    f.write("changes.json", stdout(&out));
    f.write("copy.obi.json", TASKS);
    let out = f.run(&["patch", "copy.obi.json", "changes.json"], 0);
    assert_eq!(
        stderr(&out),
        "applied 5 changes: 3 add, 2 replace (2 tests held)\n"
    );
    let mut diverged: Value = serde_json::from_str(TASKS).unwrap();
    diverged["version"] = json!("1.4.1");
    f.json("eu.obi.json", diverged);
    let before = f.read("eu.obi.json");
    let out = f.run(&["patch", "eu.obi.json", "changes.json"], 1);
    assert!(
        stderr(&out).contains("test failed at /version: the document has \"1.4.1\", the patch expects \"1.4.0\"; nothing was written"),
        "{}",
        stderr(&out)
    );
    assert_eq!(f.read("eu.obi.json"), before);
    // The report of an edit records the change as applied, without tests.
    let r = report(&f.run(
        &[
            "merge",
            "tasks.obi.json",
            "acme-tasks.obi.json",
            "--operation",
            DELETE,
            "--no-bindings",
            "--dry-run",
            "-F",
            "json",
        ],
        0,
    ));
    assert!(
        r["patch"]
            .as_array()
            .unwrap()
            .iter()
            .all(|op| op["op"] != "test")
    );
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
/// 1 incompatible, and the --onto completeTask warning's cause is unresolved
/// union coverage, not maxProperties, which only the receiving side has.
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
    assert!(copy.stderr.is_empty());
    let claim = f.run(
        &[&cmd[..], &["--onto", "completeTask", "--dry-run"]].concat(),
        0,
    );
    assert_eq!(
        stdout(&claim),
        include_str!("fixtures/compare/j17-onto.diff")
    );
    assert_eq!(
        stderr(&claim),
        include_str!("fixtures/compare/j17-onto.stderr")
    );
    assert_eq!(f.read("tasks.obi.json"), TASKS);
    let out = f.run(&[&cmd[..], &["--no-bindings"]].concat(), 0);
    assert!(out.stdout.is_empty());
    assert_eq!(stderr(&out), "added operation acme.tasks.deleteTask\n");
    let out = f.run(&["compat", "tasks.obi.json", "acme-tasks.obi.json"], 1);
    assert_eq!(
        stdout(&out),
        include_str!("fixtures/compare/j17-checked.txt")
    );
    assert!(out.stderr.is_empty());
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
    f.json("tasks.obi.json", ours);
    let out = f.run(
        &[
            "merge",
            "tasks.obi.json",
            "acme-tasks.obi.json",
            "--operation",
            DELETE,
            "--onto",
            "deleteTask",
        ],
        0,
    );
    assert_eq!(
        stderr(&out),
        "added alias acme.tasks.deleteTask to deleteTask; compatible (checked as realized)\n"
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

/// A map added or removed whole is one patch operation, but the listing
/// names each entry by part and key, in text and JSON, as for any change.
#[test]
fn diff_names_entries_of_a_whole_map() {
    let f = Files::new();
    let before = json!({"openbindings":"0.2.0","name":"A","version":"1.0.0",
        "operations":{"a":{"input":{"$ref":"#/schemas/Thing"}}},
        "dependencies":{"d/x":{"operation":"a"}},
        "schemas":{"Thing":{"type":"string"}}});
    let mut after = before.clone();
    after["sources"] = json!({"api":{"kind":"example.openapi@1"}});
    after["bindings"] = json!({"a.api":{"operation":"a","source":"api"}});
    after.as_object_mut().unwrap().remove("dependencies");
    f.two(before, after);
    let out = f.run(&["diff", "a", "b"], 0);
    assert_eq!(
        stdout(&out),
        "source api\n  added     /sources/api\nbinding a.api\n  added     /bindings/a.api\ndependency d/x\n  removed   /dependencies/d~1x\n"
    );
    let r = report(&f.run(&["diff", "a", "b", "-F", "json"], 0));
    assert_eq!(
        r["changes"],
        json!([
            {"pointer":"/sources/api","change":"added","part":"source","key":"api",
                "newValue":{"kind":"example.openapi@1"}},
            {"pointer":"/bindings/a.api","change":"added","part":"binding","key":"a.api",
                "newValue":{"operation":"a","source":"api"}},
            {"pointer":"/dependencies/d~1x","change":"removed","part":"dependency","key":"d/x",
                "oldValue":{"operation":"a"}}
        ])
    );
    let ops = report(&f.run(&["diff", "a", "b", "--patch"], 0));
    let ops: Vec<_> = ops
        .as_array()
        .unwrap()
        .iter()
        .map(|o| (o["op"].as_str().unwrap(), o["path"].as_str().unwrap()))
        .collect();
    assert_eq!(
        ops,
        [
            ("add", "/sources"),
            ("add", "/bindings"),
            ("test", "/dependencies"),
            ("remove", "/dependencies")
        ]
    );
    f.json("empty", doc(json!({})));
    f.json(
        "with",
        json!({"openbindings":"0.2.0","operations":{},"sources":{}}),
    );
    let out = f.run(&["diff", "empty", "with"], 0);
    assert_eq!(stdout(&out), "source\n  added     /sources\n");
}
#[test]
fn diff_keeps_exact_tokens_null_and_json_pointer_escapes() {
    let f = Files::new();
    let left = r#"{"openbindings":"0.2.0","operations":{},"x/a~b":{"a":1e100000,"b":null,"c":"\u0031","d":1e999998}}"#;
    let right = r#"{"operations":{},"openbindings":"0.2.0","x/a~b":{"a":10e99999,"c":"1","d":1000000000000000128,"new":null}}"#;
    f.write("l", left);
    f.write("r", right);
    let out = f.run(&["diff", "l", "r", "--exit-code", "-F", "json"], 1);
    let raw = stdout(&out);
    assert!(raw.contains(r#""oldValue": 1e999998"#));
    assert!(raw.contains(r#""newValue": 1000000000000000128"#));
    assert!(raw.contains(r#""pointer": "/x~1a~0b/b""#));
    assert!(raw.contains(r#""oldValue": null"#));
    assert!(raw.contains(r#""newValue": null"#));
    assert!(!raw.contains("/a\"") && !raw.contains("/c\""));
    let out = f.stdin(&["diff", "-", "l", "--exit-code", "--patch"], left, 0);
    assert_eq!(stdout(&out), "[]\n");
}
#[test]
fn diff_only_ignores_order_for_specified_metadata_arrays() {
    let f = Files::new();
    let mut a = doc(
        json!({"x":{"tags":["a","b"],"aliases":["v","w"],"input":{"type":"array","x-ext":{"aliases":["a","b"]}}}}),
    );
    a["dependencies"] = json!({"d":{"operation":"x","kinds":["q","r"]}});
    let mut b = a.clone();
    b["operations"]["x"]["tags"] = json!(["b", "b", "a"]);
    b["operations"]["x"]["aliases"] = json!(["w", "v"]);
    b["dependencies"]["d"]["kinds"] = json!(["r", "q"]);
    f.two(a.clone(), b.clone());
    let out = f.run(&["diff", "a", "b", "--exit-code", "-F", "json"], 0);
    let changes = report(&out)["changes"].as_array().unwrap().clone();
    assert_eq!(changes.len(), 3);
    assert!(changes.iter().all(|c| c["change"] == "reordered"));
    let ops = report(&f.run(&["diff", "a", "b", "--patch", "--exit-code"], 0));
    let ops: Vec<_> = ops.as_array().unwrap().iter().map(|o| &o["op"]).collect();
    assert_eq!(
        ops,
        ["test", "replace", "test", "replace", "test", "replace"]
    );
    b["operations"]["x"]["input"]["x-ext"]["aliases"] = json!(["b", "a"]);
    f.json("b", b);
    let out = f.run(&["diff", "a", "b", "--exit-code", "-F", "json"], 1);
    assert!(
        report(&out)["changes"].as_array().unwrap().iter().any(
            |c| c["change"] == "changed" && c["pointer"] == "/operations/x/input/x-ext/aliases"
        )
    );
}
#[test]
fn conformance_gates_drafts_and_read_errors() {
    let f = Files::new();
    f.two(doc(json!({})), doc(json!({})));
    for bad in ["{", "[]", r#"{"a":1,"a":2}"#, r#"{"name":"\udc00"}"#] {
        let out = f.stdin(&["diff", "-", "a"], bad, 2);
        assert!(stderr(&out).contains("ob validate <before> lists the findings"));
        assert!(out.stdout.is_empty());
    }
    f.write("b", "{}");
    let out = f.run(&["diff", "b", "b", "-F", "json"], 0);
    assert_eq!(stderr(&out).matches("warning:").count(), 2);
    assert_eq!(report(&out)["changes"], json!([]));
    for cmd in ["compat", "merge"] {
        let out = f.run(&[cmd, "a", "b"], 3);
        assert!(
            stderr(&out).contains("ERR_DOCUMENT_NON_CONFORMANT") && stderr(&out).contains("OBI-02")
        );
    }
    f.write("b", r#"{"openbindings":"0.3.0"}"#);
    for cmd in ["diff", "compat", "merge"] {
        assert!(stderr(&f.run(&[cmd, "a", "b"], 3)).contains("ERR_UNSUPPORTED_VERSION"));
        f.run(&[cmd, "absent", "a"], 2);
        f.run(&[cmd, "-", "-"], 2);
    }
    let deep = "[".repeat(10001) + &"]".repeat(10001);
    for (cmd, status) in [("diff", 2), ("compat", 4), ("merge", 3)] {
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
    for cmd in ["diff", "compat", "merge"] {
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
    f.run(&["merge", "a", "b", "--onto", "x"], 2);
    f.run(
        &[
            "merge",
            "a",
            "b",
            "--onto",
            "x",
            "--operation",
            "alias",
            "--operation",
            "other",
        ],
        2,
    );
    f.run(&["merge", "https://foo.invalid", "b"], 2);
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
    let rem = &r["operations"][0]["remedies"][0];
    assert_eq!(rem["remedy"], "merge");
    assert_eq!(rem["argv"][2], local);
    assert_eq!(rem["argv"][6], "--no-bindings");
    assert!(
        rem["command"]
            .as_str()
            .unwrap()
            .contains("'my docs'\\'' copy'")
    );
    assert_eq!(
        r["operations"][0]["remedies"][1],
        json!({"remedy": "alias", "alias": "operation"})
    );
    let r = report(&f.stdin(
        &["compat", "-", "b", "-F", "json"],
        &doc(json!({})).to_string(),
        1,
    ));
    assert!(r["operations"][0].get("remedies").is_none());
}
/// The cut -h prints: usage, first paragraph, options, examples, exit status.
fn summary_cut(page: &str) -> String {
    let lines: Vec<_> = page.lines().collect();
    let first = 4 + lines[4..].iter().position(|l| l.is_empty()).unwrap();
    let mut cut = lines[..first].join("\n");
    for heading in ["Options:", "Examples:", "Exit status:"] {
        let start = lines.iter().position(|l| *l == heading).unwrap();
        let end = lines[start + 1..]
            .iter()
            .position(|l| l.ends_with(':') && !l.starts_with(' '))
            .map_or(lines.len(), |n| start + 1 + n);
        cut.push_str("\n\n");
        cut.push_str(lines[start..end].join("\n").trim_end());
    }
    // The summary's help row points to the full page (choice 42).
    cut.replace(
        "Print help (see a summary with '-h')",
        "Print help (see more with '--help')",
    ) + "\n"
}
/// The pages are the draft's (help/documents.md, PROVENANCE.json): compat
/// exits 1 when an incompatibility sits beside an indeterminate comparison
/// (choice 35), and merge describes the both-ways binding rule and
/// bindingsSkipped, in R12's words.
#[test]
fn help_prints_the_drafted_pages() {
    let f = Files::new();
    for (cmd, page) in [
        ("diff", include_str!("fixtures/compare/diff-page.txt")),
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
    assert!(include_str!("fixtures/compare/merge-page.txt").contains("bindingsSkipped"));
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
    assert_eq!(ops[2]["issues"][0]["issue"], "input_incompatible");
    assert_eq!(ops[2]["issues"][1]["issue"], "comparison-error");
    f.two(
        doc(json!({"x":{"input":{"$ref":"#/operations/x/input"}}})),
        doc(json!({"x":{"input":{"type":"string"}}})),
    );
    let r = report(&f.run(&["compat", "a", "b", "-F", "json"], 4));
    assert_eq!(r["operations"][0]["verdict"], "error");
    assert_eq!(r["verdict"], "indeterminate");
    assert!(
        r["operations"][0]["issues"][0]["detail"]
            .as_str()
            .unwrap()
            .contains("cycle")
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
            "\n  this may break callers of c.json served by i.json (checked as realized):\n    input: {cause}\n"
        )),
        "{}",
        stdout(&out)
    );
    assert_eq!(stderr(&out), "hint: ob schema bundle c.json embeds it\n");
    let r = report(&f.run(&["compat", "i.json", "c.json", "-F", "json"], 4));
    assert_eq!(r["operations"][0]["issues"][0]["issue"], "comparison-error");
    assert_eq!(r["operations"][0]["issues"][0]["detail"], cause);
    assert_eq!(
        r["operations"][0]["issues"][0]["locations"],
        json!([{"document":"c.json","pointer":"/operations/c/input/$ref","line":1,"column":71,"offset":70}])
    );
    let out = f.run(&["merge", "i.json", "c.json"], 3);
    assert!(stderr(&out).contains(&format!("\n    input: {cause}\n")));
    assert!(stderr(&out).contains("\nhint: ob schema bundle c.json embeds it\n"));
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
        assert!(stderr(&out).contains("ob schema rename"));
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
    let r = report(&f.run(&["merge", "a", "b", "--theirs", "-F", "json"], 0));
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
    let a = doc(json!({"local":{"input":{"type":"number"},"aliases":["public"]}}));
    let mut b = doc(json!({"public":{"input":{"type":"integer"}}}));
    b["sources"] = json!({"s":{"kind":"k"}});
    b["bindings"] = json!({"b":{"operation":"public","source":"s"}});
    f.two(a.clone(), b.clone());
    let cmd = ["merge", "a", "b", "--check-as", "realized", "-F", "json"];
    let out = f.run(&cmd, 0);
    let r = report(&out);
    assert_eq!(r["skipped"], json!(["local"]));
    assert_eq!(r["bindingsSkipped"][0]["pointer"], "/bindings/b");
    assert!(stderr(&out).contains("ob binding add"));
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
      input: a does not allow the type \"string\", which b allows
    this breaks callers of a served by b (checked as consumed):
      input: b does not allow the type \"number\", which a allows
  y in b conflicts with y in a
    this breaks callers of b served by a (checked as realized):
      output: a may produce the type \"null\", which b does not allow
    this breaks callers of a served by b (checked as consumed):
      output: b may produce the type \"boolean\", which a does not allow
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
            assert!(stderr(&refused).contains("ob source rename"));
            assert_eq!(f.read("a"), original);
        }
        f.run(&["merge", "a", "b", "--no-bindings"], 0);
    }
}
#[test]
fn merge_onto_rejects_incompatible_and_ambiguous_names() {
    let f = Files::new();
    f.two(
        doc(json!({"x":{"input":{"type":"string"}},"taken":{}})),
        doc(json!({"public":{"input":{"type":"integer"},"aliases":["taken"]}})),
    );
    let before = f.read("a");
    let out = f.run(
        &[
            "merge",
            "a",
            "b",
            "--operation",
            "public",
            "--onto",
            "x",
            "--theirs",
        ],
        3,
    );
    assert!(stderr(&out).contains(
        "ob patch a '[{\"op\":\"add\",\"path\":\"/operations/x/aliases\",\"value\":[\"public\"]}]'"
    ));
    assert_eq!(f.read("a"), before);
    f.run(
        &["merge", "a", "b", "--operation", "taken", "--onto", "x"],
        3,
    );
    f.two(
        doc(json!({"x":{"aliases":["public"]},"taken":{}})),
        doc(json!({"public":{"aliases":["taken"]}})),
    );
    let out = f.run(&["merge", "a", "b", "--theirs"], 3);
    assert!(stderr(&out).contains("taken, x"));
}
/// --onto with a name <obi> already gives another operation says what the
/// name is there, its key or an alias, never "x already identifies x"
/// (e2e3-newcomer #34).
#[test]
fn merge_onto_says_what_a_taken_name_already_is() {
    let f = Files::new();
    f.two(
        doc(json!({"x":{},"taken":{},"other":{"aliases":["nick"]}})),
        doc(json!({"taken":{},"nick":{}})),
    );
    let out = f.run(
        &["merge", "a", "b", "--operation", "taken", "--onto", "x"],
        3,
    );
    assert_eq!(
        stderr(&out),
        "error: taken is already the key of another operation in a; nothing was written\nhint: to claim it for x, remove that operation, then run this merge again: ob operation remove a taken\n"
    );
    let out = f.run(
        &["merge", "a", "b", "--operation", "nick", "--onto", "x"],
        3,
    );
    assert_eq!(
        stderr(&out),
        "error: nick is already an alias of other in a; nothing was written\nhint: to claim it for x, remove it from other's aliases in your editor or with ob patch, then run this merge again\n"
    );
}
/// The refusal gives the ways on as commands (e2e4-contracts F1): an
/// unbound copy of the contract's operation is removed, or bound where the
/// claim would have gone; an operation a binding names is renamed, so its
/// binding stays. Each command does what the hint says.
#[test]
fn merge_onto_gives_the_ways_past_a_taken_name() {
    let f = Files::new();
    f.json(
        "a",
        json!({"openbindings":"0.2.0",
            "operations":{"x":{},"taken":{},"bound":{},"other":{"aliases":["nick"]}},
            "sources":{"api":{"kind":"example.test@1"}},
            "bindings":{"x.api":{"operation":"x","source":"api"},
                "bound.api":{"operation":"bound","source":"api"}}}),
    );
    f.json("b", doc(json!({"taken":{},"bound":{},"nick":{}})));
    let claim = |name| ["merge", "a", "b", "--operation", name, "--onto", "x"];
    assert_eq!(
        stderr(&f.run(&claim("taken"), 3)),
        "error: taken is already the key of another operation in a; nothing was written\n\
         hint: to claim it for x, remove that operation, then run this merge again: ob operation remove a taken\n\
         hint: or bind taken instead: ob binding add a <binding-key> --operation taken --source api --data <data>\n"
    );
    assert_eq!(
        stderr(&f.run(&claim("bound"), 3)),
        "error: bound is already the key of another operation in a; nothing was written\n\
         hint: to claim it for x, give that operation another key, then run this merge again: ob operation rename a bound <new-key>\n"
    );
    assert_eq!(
        stderr(&f.run(&claim("nick"), 3)),
        "error: nick is already an alias of other in a; nothing was written\n\
         hint: to claim it for x, remove it from other's aliases in your editor or with ob patch, then run this merge again\n\
         hint: or bind other instead: ob binding add a <binding-key> --operation other --source api --data <data>\n"
    );
    f.run(&["operation", "remove", "a", "taken"], 0);
    f.run(&claim("taken"), 0);
    f.run(&["operation", "rename", "a", "bound", "served"], 0);
    let out = f.run(&claim("bound"), 0);
    assert!(stderr(&out).starts_with("added alias bound to x"));
    let a: Value = serde_json::from_str(&f.read("a")).unwrap();
    assert_eq!(a["operations"]["x"]["aliases"], json!(["taken", "bound"]));
    assert_eq!(a["bindings"]["bound.api"]["operation"], json!("served"));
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
    assert_eq!(stderr(&out), "replaced schema T\n");
    let r = report(&out);
    let replaced: Vec<_> = r["replaced"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["pointer"].clone())
        .collect();
    assert_eq!(replaced, vec![json!("/schemas/T")]);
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
    let out = f.run(
        &["merge", "a", "b", "--theirs", "--check-as", "realized"],
        0,
    );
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
    f.run(&["merge", "a", "b", "--operation", "new", "--onto", "x"], 0);
    assert_eq!(f.read("a"), old.replace("[ \"x\" ]", "[ \"x\", \"new\" ]"));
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
    let problem = "a:3:37: type: 2 is not a string (at /)";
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

#[test]
fn report_schemas_accept_real_reports() {
    let f = Files::sample();
    let mut claimed: Value = serde_json::from_str(TASKS).unwrap();
    claimed["operations"]["completeTask"]["aliases"] = json!([DELETE]);
    f.json("claimed.obi.json", claimed);
    for (command, input, schema, status) in [
        (
            "compat",
            vec![
                "claimed.obi.json",
                "acme-tasks.obi.json",
                "--operation",
                DELETE,
            ],
            include_str!("../schemas/reports/v1/compat.schema.json"),
            4,
        ),
        (
            "diff",
            vec!["tasks.obi.json", "acme-tasks.obi.json"],
            include_str!("../schemas/reports/v1/diff.schema.json"),
            0,
        ),
        (
            "compat",
            vec!["tasks.obi.json", "acme-tasks.obi.json"],
            include_str!("../schemas/reports/v1/compat.schema.json"),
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
            include_str!("../schemas/reports/v1/merge.schema.json"),
            0,
        ),
    ] {
        let args = [&[command][..], &input, &["-F", "json"]].concat();
        let out = f.run(&args, status);
        let mut schema: Value = serde_json::from_str(schema).unwrap();
        // Standalone report-schema fragments are relative to their schema
        // resource. Keep that resource identity when embedding it in an OBI.
        schema["$id"] = json!("urn:openbindings:test:report");
        f.json("schema", doc(json!({"check":{"input":schema}})));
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
    r["operations"][0]["issues"][0]["issue"] = json!("undecided");
    f.json("result", r);
    let mut schema: Value =
        serde_json::from_str(include_str!("../schemas/reports/v1/compat.schema.json")).unwrap();
    schema["$id"] = json!("urn:openbindings:test:report");
    f.json("schema", doc(json!({"check":{"input":schema}})));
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
/// Each issue value compat can emit is in the report schema (section 5).
#[test]
fn compat_schema_enumerates_issue_values() {
    let schema: Value =
        serde_json::from_str(include_str!("../schemas/reports/v1/compat.schema.json")).unwrap();
    let values = &schema["properties"]["operations"]["items"]["properties"]["issues"]["items"]["properties"]
        ["issue"]["enum"];
    assert_eq!(
        values,
        &json!([
            "missing",
            "input_incompatible",
            "output_incompatible",
            "outside-profile",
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
    f.run(
        &[
            "merge",
            "a",
            "b",
            "--operation",
            "incoming",
            "--onto",
            "existing",
        ],
        3,
    );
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
    let before = r#"{"openbindings":"0.2.0","operations":{},"x-data":null}"#;
    let literal = "[".repeat(1800) + "1.00e999" + &"]".repeat(1800);
    f.write("a", before);
    f.write("b", &before.replace("null", &literal));
    let out = f.run(&["diff", "a", "b", "--patch", "--exit-code"], 1);
    // Laid out as every patch value is, every token as spelled.
    let tokens: String = stdout(&out).split_whitespace().collect();
    assert!(tokens.contains(&literal));
    f.write("patch", stdout(&out));
    f.run(&["patch", "a", "patch"], 0);
    f.run(&["diff", "a", "b", "--exit-code"], 0);
}
/// A patch has one layout, its values laid out as ob patch -F json lays
/// them out, whatever indentation the documents use (e2e4-dogfood F14,
/// e2e4-contracts F9), and diff's JSON report and merge's report patch the
/// same.
#[test]
fn diff_patch_lays_out_values_as_the_patch_does() {
    let f = Files::new();
    f.write(
        "a",
        "{\n    \"openbindings\": \"0.2.0\",\n    \"version\": \"1\",\n    \"operations\": {}\n}\n",
    );
    f.write(
        "b",
        "{\n    \"openbindings\": \"0.2.0\",\n    \"version\": \"2\",\n    \"operations\": {\n        \"x\": {\n            \"description\": \"An operation whose description is long enough to need a line of its own.\",\n            \"tags\": [\n                \"t\"\n            ]\n        }\n    }\n}\n",
    );
    let out = f.run(&["diff", "a", "b", "--patch"], 0);
    assert_eq!(
        stdout(&out),
        r#"[
  {
    "op": "test",
    "path": "/version",
    "value": "1"
  },
  {
    "op": "replace",
    "path": "/version",
    "value": "2"
  },
  {
    "op": "add",
    "path": "/operations/x",
    "value": {
      "description": "An operation whose description is long enough to need a line of its own.",
      "tags": ["t"]
    }
  }
]
"#
    );
    let out = f.run(&["diff", "a", "b", "-F", "json"], 0);
    assert!(
        stdout(&out).contains(
            "      \"newValue\": {\n        \"description\": \"An operation whose description is long enough to need a line of its own.\",\n        \"tags\": [\"t\"]\n      }\n"
        ),
        "{}",
        stdout(&out)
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
    for cmd in ["compat", "diff", "merge"] {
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
                .cmd(&["diff", &url, "tasks.obi.json"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            (url, child)
        })
        .collect();
    for (url, child) in children {
        let out = checked(child.wait_with_output().unwrap(), 2, &[&url]);
        assert!(stderr(&out).contains("timed out"), "{}", stderr(&out));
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
        let out = f.run(
            &["diff", "acme-tasks.obi.json", &arg, "--exit-code"],
            expected,
        );
        if code == 403 {
            assert!(stderr(&out).contains("asks for sign-in (403)"));
        }
        server_thread.join().unwrap();
    }
}

#[test]
fn changed_ill_shaped_parts_keep_exact_values_and_locations() {
    let f = Files::new();
    f.two(doc(json!({"op":5})), doc(json!({"op":{}})));
    let out = f.run(&["diff", "a", "b", "-F", "json"], 0);
    let r = report(&out);
    assert_eq!(r["changes"][0]["oldValue"], 5);
    assert_eq!(r["unreadable"][0]["side"], "before");
    assert_eq!(r["unreadable"][0]["location"]["pointer"], "/operations/op");
    assert_eq!(r["unreadable"][0]["unreadable"], true);
    assert_eq!(stderr(&out).matches("warning:").count(), 1);
    let out = f.run(&["diff", "a", "b"], 0);
    assert!(stdout(&out).contains("unreadable in a:1:"));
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
    f.run(&["merge", "a", "b", "--theirs"], 0);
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
    assert_eq!(kept["bindings"]["b"]["source"], "s");
    assert!(kept["sources"].get("t").is_none());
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
                "error: {line}, {consequence} (ERR_DOCUMENT_NON_CONFORMANT)\nhint: ob validate draft lists the findings\n"
            ),
            "{argv:?}"
        );
    }
    let text = f.read("draft");
    for (argv, placeholder) in [
        (&["compat", "-", "good"][..], "<obi>"),
        (&["compat", "good", "-"], "<shared-contract>"),
        (&["merge", "good", "-"], "<from>"),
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
    let out = f.stdin(&["diff", "-", "good"], &text, 0);
    assert!(stderr(&out).contains("; ob validate <before> lists the findings\n"));
    let out = f.run(&["compat", "draft", "good", "-q"], 3);
    assert!(stderr(&out).starts_with("error: draft is non-conformant"));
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
    assert_eq!(remedies[0]["argv"][3], "<shared-contract>");
    assert_eq!(
        remedies[0]["command"],
        "ob merge tasks.obi.json <shared-contract> --operation acme.tasks.deleteTask --no-bindings"
    );
    assert_eq!(
        stderr(&out),
        "hint: copy it in: ob merge tasks.obi.json <shared-contract> --operation acme.tasks.deleteTask --no-bindings\nhint: or claim it for an operation that already does the job: add acme.tasks.deleteTask to its aliases\n"
    );
}

/// Several missing operations share the two hints, so they do not grow
/// with their number (e2e4-newcomer C-n, e2e4-contracts F8): one command
/// copies them all in, and it runs; the other says the claim, the same
/// edit for each. Each JSON entry keeps its own two remedies (choice 19).
#[test]
fn several_missing_operations_share_two_hints() {
    let f = Files::new();
    f.two(doc(json!({"mine":{}})), doc(json!({"x":{},"y":{},"z":{}})));
    let out = f.run(&["compat", "a", "b"], 1);
    assert_eq!(
        stderr(&out),
        "hint: copy them in:\n    ob merge a b --operation x --operation y --operation z --no-bindings\n\
         hint: or claim each for an operation that already does the job: add its published name to that operation's aliases\n"
    );
    let r = report(&f.run(&["compat", "a", "b", "-F", "json"], 1));
    for (i, name) in ["x", "y", "z"].iter().enumerate() {
        assert_eq!(
            r["operations"][i]["remedies"],
            json!([
                {
                    "remedy": "merge",
                    "command": format!("ob merge a b --operation {name} --no-bindings"),
                    "argv": ["ob", "merge", "a", "b", "--operation", name, "--no-bindings"]
                },
                {"remedy": "alias", "alias": name}
            ])
        );
    }
    let out = f.stdin(&["compat", "a", "-"], &f.read("b"), 1);
    assert!(
        stderr(&out).contains(
            "ob merge a <shared-contract> --operation x --operation y --operation z --no-bindings\n"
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
    let lines = "  this breaks callers of b served by a (checked as realized):\n    output: a may produce the type \"string\", which b does not allow\n  this may break callers of b served by a (checked as realized):\n    input: b requires the property \"a\", which a forbids with additionalProperties: false; the profile does not decide this, at /properties/a\n";
    let out = f.run(&["compat", "a", "b", "--check-as", "realized"], 1);
    assert!(stdout(&out).contains(lines), "{}", stdout(&out));
    let out = f.run(&["merge", "a", "b", "--check-as", "realized"], 3);
    assert!(stderr(&out).contains(lines), "{}", stderr(&out));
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
            .contains("\n    input: n does not allow the type \"string\", which s allows\n"),
        "{}",
        stdout(&out)
    );
    let out = f.run(&["compat", "o", "s", "--check-as", "realized"], 1);
    assert!(
        stdout(&out)
            .contains("\n    output: o may produce the type \"object\", which s does not allow\n"),
        "{}",
        stdout(&out)
    );
    let r = report(&f.run(
        &["compat", "o", "s", "--check-as", "realized", "-F", "json"],
        1,
    ));
    assert_eq!(
        r["operations"][0]["issues"][0]["detail"],
        "o may produce the type \"object\", which s does not allow"
    );
    // Both documents have the same pointers: an error names the one it is in.
    f.json(
        "cycle",
        doc(json!({"get":{"input":{"$ref":"#/operations/get/input"}}})),
    );
    let out = f.run(&["compat", "cycle", "s", "--check-as", "realized"], 4);
    assert!(
        stdout(&out).contains("reference cycle at /operations/get/input in cycle\n"),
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
            "\n  this breaks callers of shared served by mine (checked as realized):\n    input: mine forbids additional properties, which shared allows, at /properties/meta\n    output: mine does not declare the property \"at\", so the profile reads it as allowing every type there; shared returns only strings, at /properties/at\n"
        ),
        "{}",
        stdout(&out)
    );
    let r = report(&f.run(&[&cmd[..], &["-F", "json"]].concat(), 1));
    assert_eq!(
        r["operations"][0]["issues"],
        json!([
            {"issue":"input_incompatible","checkedAs":"realized","slot":"input","pointer":"/properties/meta",
             "detail":"mine forbids additional properties, which shared allows, at /properties/meta",
             "locations":[
                {"document":"shared","pointer":"/operations/put/input/properties/meta","line":1,"column":76,"offset":75},
                {"document":"mine","pointer":"/operations/put/input/properties/meta","line":1,"column":76,"offset":75}]},
            {"issue":"output_incompatible","checkedAs":"realized","slot":"output","pointer":"/properties/at",
             "detail":"mine does not declare the property \"at\", so the profile reads it as allowing every type there; shared returns only strings, at /properties/at",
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
        "the schemas differ in a way the profile does not decide, at /properties/meta"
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
    output: old does not declare the property \"issuer\", so the profile reads it as allowing every type there; new returns only strings, at /properties/issuer
  this may break callers of new served by old (checked as realized):
    input: new requires the property \"reason\", which old forbids with additionalProperties: false; the profile does not decide this, at /properties/reason

verdict: incompatible (1 incompatible)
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
            "\n    input: b's input states no type of its own, so the profile reads it as allowing every type; a accepts only strings\n    output: a's output states no type of its own, so the profile reads it as allowing every type; b returns only objects\n"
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
        "a states no type of its own there, so the profile reads it as allowing every type; b returns only strings or null, at /properties/x"
    );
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
            "b uses oneOf, which the profile does not decide where the schemas differ"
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
            "the schemas differ in a way the profile does not decide"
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
gone             -           -               -            missing
  no operation of a carries it, so this breaks callers of b served by a
aa               x           alias           realized     compatible

verdict: incompatible (2 compatible, 1 missing)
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

/// diff's JSON lays a copied value out at its depth in the report, keeping
/// every token (STYLE S12, INVENTORY S12-1).
#[test]
fn diff_json_indents_copied_values_with_the_report() {
    let f = Files::sample();
    let mut after: Value = serde_json::from_str(TASKS).unwrap();
    after["operations"]
        .as_object_mut()
        .unwrap()
        .remove("listTasks");
    f.json("after", after);
    let out = f.run(&["diff", "tasks.obi.json", "after", "-F", "json"], 0);
    let value = "      \"oldValue\": {
        \"description\": \"List all tasks.\",
        \"aliases\": [\"acme.tasks.listTasks\"],
        \"input\": { \"type\": \"object\", \"maxProperties\": 0 },
        \"output\": {
          \"anyOf\": [
            { \"type\": \"array\", \"items\": { \"$ref\": \"#/schemas/Task\" } },
            { \"$ref\": \"#/schemas/Problem\" }
          ]
        }
      }
";
    assert!(stdout(&out).contains(value), "{}", stdout(&out));
    let out = f.run(&["diff", "after", "tasks.obi.json", "--patch"], 0);
    assert!(
        stdout(&out).contains(
            &value
                .replace("      \"oldValue\"", "    \"value\"")
                .replace("\n  ", "\n")
        ),
        "{}",
        stdout(&out)
    );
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
    from["sources"] = json!({"api": {"kind": "example.openapi@1"}});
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
            "replaced x with x from b; added aliases n, m\n",
        ),
        (
            json!({"x":{"aliases":["pub"]}}),
            json!({"pub":{"input":{}}}),
            "replaced x with pub from b, keeping its key and its aliases\n",
        ),
        (
            json!({"x":{"aliases":["n"]}}),
            json!({"n":{"input":{},"aliases":["o"]}}),
            "replaced x with n from b, keeping its key and its aliases; added alias o\n",
        ),
    ];
    for (ours, theirs, summary) in cases {
        let mut ours = doc(ours);
        ours["operations"]["x"]["input"] = json!({"type":"string"});
        f.two(ours, doc(theirs));
        assert_eq!(stderr(&f.run(&["merge", "a", "b", "--theirs"], 0)), summary);
    }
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
    let out = f.run(&["merge", "a", "b", "--theirs"], 0);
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
        "hint: ob schema bundle <shared-contract> embeds it\n"
    );
    f.json("pi", doc(json!({"p":{"input":{"type":"integer"}}})));
    let ours = doc(json!({"x":{"input":{"type":"string"}}})).to_string();
    let out = f.stdin(
        &["merge", "-", "pi", "--operation", "p", "--onto", "x"],
        &ours,
        3,
    );
    // Round four: the patch is given inline, so the command runs as copied.
    assert!(
        stderr(&out).ends_with(
            "\nhint: to add the alias as your own claim: ob patch <obi> '[{\"op\":\"add\",\"path\":\"/operations/x/aliases\",\"value\":[\"p\"]}]'\n"
        ),
        "{}",
        stderr(&out)
    );
    assert!(stderr(&out).contains(
        "\n  this breaks callers of pi served by <stdin> (checked as realized):\n    input: <stdin> does not allow the type \"integer\", which pi allows\n"
    ));
    f.json(
        "ours",
        doc(json!({"x":{"input":{"type":"string"},"aliases":["y"]}})),
    );
    let out = f.run(
        &["merge", "ours", "pi", "--operation", "p", "--onto", "x"],
        3,
    );
    assert!(
        stderr(&out).ends_with(
            "\nhint: to add the alias as your own claim: ob patch ours '[{\"op\":\"add\",\"path\":\"/operations/x/aliases/-\",\"value\":\"p\"}]'\n"
        ),
        "{}",
        stderr(&out)
    );
}
