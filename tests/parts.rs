//! Output snapshots are the owned console commands in the surface draft
//! (sessions.md, J3, J4, J13, J15, J16, J23 and J26).
use openbindings::{Document, JsonValue};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

#[path = "support/operation_add_cases.rs"]
mod operation_add;

const SAMPLE: &str = include_str!("fixtures/validate/tasks.obi.json");
struct Work(TempDir);
impl Work {
    fn new() -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target");
        let dir = tempfile::tempdir_in(root).unwrap();
        fs::write(dir.path().join("tasks.obi.json"), SAMPLE).unwrap();
        Self(dir)
    }
    fn path(&self) -> &Path {
        self.0.path()
    }
    fn write(&self, name: &str, data: &str) {
        fs::write(self.path().join(name), data).unwrap();
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path().join(name)).unwrap()
    }
    fn run(&self, args: &[&str]) -> Output {
        self.input(args, "")
    }
    fn input(&self, args: &[&str], input: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .current_dir(self.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if !input.is_empty() {
            child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(input.as_bytes())
                .ok();
        }
        child.wait_with_output().unwrap()
    }
}
fn status(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
fn stdout(out: &Output) -> &str {
    std::str::from_utf8(&out.stdout).unwrap()
}
fn stderr(out: &Output) -> &str {
    std::str::from_utf8(&out.stderr).unwrap()
}
fn report(out: &Output) -> Value {
    status(out, 0);
    serde_json::from_slice(&out.stdout).unwrap()
}
fn changed(w: &Work, args: &[&str], input: &str) -> Value {
    report(&w.input(args, input))
}
fn session(w: &Work, wanted: &str) {
    let fixtures: Value =
        serde_json::from_str(include_str!("fixtures/parts-sessions.json")).unwrap();
    for c in fixtures
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["session"] == wanted)
    {
        let command = c["command"].as_str().unwrap();
        let input = command.split(" | ").next().unwrap();
        let args: Vec<_> = input
            .split_whitespace()
            .map(|word| word.trim_matches('\''))
            .collect();
        let out = w.run(&args);
        status(&out, c["status"].as_i64().unwrap() as i32);
        let expected_err = c["stderr"].as_str().unwrap();
        assert_eq!(stderr(&out), expected_err, "{command}");
        if command.contains(" | jq ") {
            let r = report(&out);
            let ptrs = |k: &str| {
                r[k].as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v["pointer"].clone())
                    .collect::<Vec<_>>()
            };
            let display = format!(
                "{{\"applied\":{},\"renamed\":{},\"updated\":{},\"aliasesAdded\":{}}}\n",
                r["applied"],
                r["renamed"],
                json!(ptrs("updated")),
                json!(ptrs("aliasesAdded"))
            );
            assert_eq!(display, c["stdout"].as_str().unwrap(), "{command}");
        } else {
            assert_eq!(stdout(&out), c["stdout"].as_str().unwrap(), "{command}");
        }
    }
}

#[test]
fn j3_inspect_parts_and_examples() {
    session(&Work::new(), "J3");
}
#[test]
fn j4_find_identifiers() {
    session(&Work::new(), "J4");
}
#[test]
fn j23_binding_candidates() {
    session(&Work::new(), "J23");
}
#[test]
fn j26_dependency_candidate_hint() {
    session(&Work::new(), "J26");
}
#[test]
fn j15_rename_and_keep_alias() {
    session(&Work::new(), "J15");
}
#[test]
fn j13_list_the_first_pull() {
    let w = Work::new();
    let keys = ["createTask", "listTasks", "completeTask", "deleteTask"];
    let ops = keys
        .iter()
        .map(|k| format!(r#""{k}":{{"input":true,"output":true}}"#))
        .collect::<Vec<_>>()
        .join(",");
    let bs = keys
        .iter()
        .map(|k| format!(r#""{k}.httpApi":{{"operation":"{k}","source":"httpApi"}}"#))
        .collect::<Vec<_>>()
        .join(",");
    w.write("tasks-new.obi.json",&format!(r#"{{"openbindings":"0.2.0","operations":{{{ops}}},"bindings":{{{bs}}},"sources":{{"httpApi":{{"kind":"example.openapi@1"}}}}}}"#));
    session(&w, "J13");
}
#[test]
fn j16_rebind_the_new_target() {
    let w = Work::new();
    let d = Document::parse(SAMPLE.replace("~1complete/post", "~1done/post"))
        .unwrap()
        .edit(&[
            openbindings::Edit::set(
                &["operations", "deleteTask"],
                JsonValue::parse("{}").unwrap(),
            ),
            openbindings::Edit::set(
                &["operations", "acme.tasks.deleteTask"],
                JsonValue::parse("{}").unwrap(),
            ),
            openbindings::Edit::set(
                &["bindings", "deleteTask.httpApi"],
                JsonValue::parse(r#"{"operation":"deleteTask","source":"httpApi"}"#).unwrap(),
            ),
        ])
        .unwrap();
    fs::write(w.path().join("tasks.obi.json"), d.as_bytes()).unwrap();
    session(&w, "J16");
}

#[test]
fn list_reports_preserve_order_and_optional_values() {
    let w = Work::new();
    let d = r#"{"openbindings":"0.2.0","operations":{"z":{"aliases":[],"deprecated":false},"a":{"input":false}},"sources":{"s":{"kind":"k"}},"bindings":{"b":{"source":"s","operation":"z","idempotent":false,"preference":-1.0,"deprecated":false},"a":{"source":"s","operation":"a"}},"dependencies":{"d":{"operation":"z","kinds":["k","other"]},"e":{"operation":"a"}}}"#;
    let op = changed(&w, &["operation", "list", "-", "-F", "json"], d);
    assert_eq!(
        op["operations"],
        json!([{"key":"z","aliases":[],"deprecated":false,"inputSchemaStated":false,"outputSchemaStated":false,"bindings":["b"],"dependencies":["d"]},{"key":"a","inputSchemaStated":true,"outputSchemaStated":false,"bindings":["a"],"dependencies":["e"]}])
    );
    let b = w.input(&["binding", "list", "-", "-F", "json"], d);
    assert_eq!(
        report(&b)["bindings"][1],
        json!({"key":"a","source":"s","operation":"a","kind":"k"})
    );
    assert!(stdout(&b).contains("\"preference\": -1.0"));
    assert!(stdout(&w.input(&["binding", "list", "-"], d)).contains("DEPRECATED"));
    let dep = changed(&w, &["dependency", "list", "-", "-F", "json"], d);
    assert_eq!(
        dep["dependencies"],
        json!([{"key":"d","operation":"z","kinds":["k","other"]},{"key":"e","operation":"a"}])
    );
    assert!(stdout(&w.input(&["dependency", "show", "-", "e"], d)).contains("Kinds       any"));
}
#[test]
fn show_preserves_tokens_and_relative_indentation() {
    let w = Work::new();
    let d = "{\r\n\t\"openbindings\":\"0.2.0\",\r\n\t\"operations\": {\r\n\t\t\"x\": {\r\n\t\t\t\"x-opaque\": [1e500,\"\\u0061\",\"a b\"]\r\n\t\t}\r\n\t}\r\n}\r\n";
    let out = w.input(&["operation", "show", "-", "x", "-F", "json"], d);
    status(&out, 0);
    assert_eq!(
        stdout(&out),
        "{\r\n\t\"x-opaque\": [1e500,\"\\u0061\",\"a b\"]\r\n}\n"
    );
    assert!(stderr(&out).is_empty());
}
#[test]
fn reads_drafts_with_one_warning_and_locates_unreadable_parts() {
    let w = Work::new();
    let d = r#"{"openbindings":"0.2.0","operations":{"first":{},"bad":{"aliases":5},"scalar":null},"bindings":false,"dependencies":{"ok":{"operation":"x"},"bad":{}}}"#;
    for (cmd, map) in [
        ("operation", "operations"),
        ("binding", "bindings"),
        ("dependency", "dependencies"),
    ] {
        let out = w.input(&[cmd, "list", "-", "-F", "json"], d);
        assert_eq!(stderr(&out).matches("warning:").count(), 1);
        let r = report(&out);
        let bad = if cmd == "binding" {
            &r[map]
        } else {
            &r[map][1]
        };
        assert_eq!(bad["unreadable"], true);
        let ptr = bad["location"]["pointer"].as_str().unwrap();
        assert_eq!(
            ptr,
            if cmd == "binding" {
                "/bindings".to_owned()
            } else {
                format!("/{map}/bad")
            }
        );
        let index = bad["location"]["offset"].as_u64().unwrap() as usize;
        assert_eq!(bad["location"]["column"], index + 1);
    }
    let out = w.input(&["operation", "show", "-", "bad"], d);
    status(&out, 0);
    assert!(stdout(&out).contains("unreadable: <stdin>:"));
    let bad = w.input(&["binding","list","-","-F","json"],r#"{"openbindings":"0.2.0","operations":{},"bindings":{"b":{"operation":"x","source":"missing"}}}"#);
    assert_eq!(
        report(&bad)["bindings"],
        json!([{"key":"b","operation":"x","source":"missing"}])
    );
}
#[test]
fn refuse_unreadable_documents_and_future_versions() {
    let w = Work::new();
    for d in [
        "not JSON",
        "[]",
        "{\"a\":1,\"a\":2}",
        "{\"x\":\"\\ud800\"}",
        "\u{feff}{}",
    ] {
        let out = w.input(&["operation", "list", "-"], d);
        status(&out, 2);
        assert!(stdout(&out).is_empty());
        // A document read from standard input is <obi> in a copyable command.
        assert!(stderr(&out).contains("hint: ob validate <obi> lists the findings"));
    }
    let future = w.input(
        &["dependency", "list", "-"],
        r#"{"openbindings":"0.3.0","bad":1,"bad":2}"#,
    );
    status(&future, 3);
    assert!(stderr(&future).contains("ERR_UNSUPPORTED_VERSION"));
}
#[test]
fn ambiguous_names_missing_parts_and_alias_refusals() {
    let w = Work::new();
    let d = r#"{"openbindings":"0.2.0","operations":{"a":{"aliases":["x"]},"x":{}}}"#;
    for args in [
        vec!["operation", "show", "-", "x"],
        vec!["binding", "list", "-", "--operation", "x"],
        vec!["operation", "rename", "-", "x", "y"],
        vec!["operation", "remove", "-", "x"],
    ] {
        let out = w.input(&args, d);
        status(&out, 3);
        assert!(stderr(&out).contains("both a and x"));
    }
    for (args, word) in [
        (
            vec![
                "operation",
                "remove",
                "tasks.obi.json",
                "acme.tasks.listTasks",
            ],
            "an alias of listTasks",
        ),
        (
            vec![
                "operation",
                "rename",
                "tasks.obi.json",
                "listTasks",
                "acme.tasks.listTasks",
            ],
            "OBI-05",
        ),
        (
            vec![
                "operation",
                "rename",
                "tasks.obi.json",
                "listTasks",
                "bad name",
            ],
            "OBI-04",
        ),
    ] {
        let out = w.run(&args);
        status(&out, 3);
        assert!(stderr(&out).contains(word));
    }
    for (group, key, hint) in [
        ("binding", "createTask.htp", "createTask.http"),
        ("dependency", "assigneNotifier", "assigneeNotifier"),
    ] {
        let out = w.run(&[group, "show", "tasks.obi.json", key]);
        status(&out, 2);
        assert!(stderr(&out).contains(hint));
    }
    assert_eq!(w.read("tasks.obi.json"), SAMPLE);
}
#[test]
fn rename_updates_pointer_spellings_but_preserves_resource_identities_and_data() {
    let w = Work::new();
    let d = r##"{
 "openbindings":"0.2.0",
 "operations":{
   "old":{"input":{"$anchor":"inputAnchor","$defs":{"hello world":true}},"output":{"$ref":"#/%6fperations/old/input"}},
   "older":{"input":{"$dynamicRef":"#%2foperations%2fo%6Cd%2finput%2f$defs%2fhello%20world"}},
   "anchor":{"input":{"$ref":"#inputAnchor"}},
   "resource":{"input":{"$id":"https://test.invalid/a","$defs":{"operations":{"$defs":{"old":true}}},"$ref":"#/$defs/operations/$defs/old"}},
   "refId":{"output":{"$ref":"https://test.invalid/a"}},
   "opaque":{"input":{"enum":[{"$ref":"#/operations/old/input"}]}}
 },
 "sources":{"src":{"kind":"test","data":{"$ref":"#/operations/old/input"}}},
 "bindings":{"old":{"operation":"old","source":"src","data":{"operation":"old"}}},
 "dependencies":{"point":{"operation":"old"}},
 "x-old":{"$ref":"#/operations/old/input","number":1e544}
}
"##;
    let out = w.input(
        &["operation", "rename", "-", "old", "new", "--keep-alias"],
        d,
    );
    status(&out, 0);
    let next = stdout(&out);
    assert!(
        next.contains("\"$dynamicRef\":\"#%2foperations%2fnew%2finput%2f$defs%2fhello%20world\"")
    );
    assert!(next.contains(r##""output":{"$ref":"#/%6fperations/new/input"}"##));
    for intact in [
        r##""data":{"$ref":"#/operations/old/input"}"##,
        r##""enum":[{"$ref":"#/operations/old/input"}]"##,
        r##""$ref":"#inputAnchor""##,
        r##""$ref":"#/$defs/operations/$defs/old""##,
        r##""$ref":"https://test.invalid/a""##,
        "1e544",
    ] {
        assert!(next.contains(intact), "{intact}");
    }
    assert!(
        Document::parse(next)
            .unwrap()
            .validate()
            .unwrap()
            .conformant()
            .is_some()
    );
    let r = changed(
        &w,
        &[
            "operation",
            "rename",
            "-",
            "old",
            "new",
            "--dry-run",
            "--keep-alias",
            "-F",
            "json",
        ],
        d,
    );
    assert_eq!(r["updated"].as_array().unwrap().len(), 4);
    assert_eq!(r["aliasesAdded"][0]["pointer"], "/operations/new/aliases/0");
    assert!(
        r["patch"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["path"] == "/operations/new/output/$ref")
    );
}
#[test]
fn remove_protects_anchors_embedded_ids_and_pointers_even_with_cascade() {
    let w = Work::new();
    for (schema, r) in [
        (r##"{"$anchor":"x"}"##, "#x"),
        (
            r#"{"$id":"https://test.invalid/x","$defs":{"part":true}}"#,
            "https://test.invalid/x#/$defs/part",
        ),
        ("true", "#/%6Fperations/a/input"),
        (
            r##"{"$id":"https://test.invalid/x"}"##,
            "https://test.invalid/x#missing",
        ),
    ] {
        let d = format!(
            r#"{{"openbindings":"0.2.0","operations":{{"a":{{"input":{schema}}},"other":{{"input":{{"$ref":"{r}"}}}}}}}}"#
        );
        w.write("d", &d);
        let out = w.run(&["operation", "remove", "d", "a", "--cascade"]);
        status(&out, 3);
        assert!(stderr(&out).contains("/operations/other/input/$ref"));
        assert_eq!(w.read("d"), d);
    }
}
#[test]
fn remove_cascades_only_its_relations_and_leaves_unreferenced_maps() {
    let w = Work::new();
    let d = SAMPLE.replace(
        "\"operation\": \"notifications.send\"",
        "\"operation\": \"createTask\"",
    );
    let out = w.input(&["operation", "remove", "-", "createTask"], &d);
    status(&out, 3);
    for k in ["createTask.http", "createTask.mcp", "assigneeNotifier"] {
        assert!(stderr(&out).contains(k));
    }
    let r = changed(
        &w,
        &[
            "operation",
            "remove",
            "-",
            "createTask",
            "--cascade",
            "--dry-run",
            "-F",
            "json",
        ],
        &d,
    );
    assert_eq!(r["removed"], json!(["createTask"]));
    assert_eq!(r["cascaded"].as_array().unwrap().len(), 3);
    let next: Value = serde_json::from_slice(
        &w.input(&["operation", "remove", "-", "createTask", "--cascade"], &d)
            .stdout,
    )
    .unwrap();
    assert!(next["operations"].get("createTask").is_none());
    assert_eq!(next["dependencies"], json!({}));
    assert!(next["sources"]["mcpServer"].is_object() && next["schemas"]["Task"].is_object());
}
#[test]
fn binding_add_accepts_aliases_opaque_values_files_stdin_and_explicit_signals() {
    let w = Work::new();
    w.write(
        "payload",
        r#"{"n":10000000000000000000000000007,"literal":"\\u0061"}"#,
    );
    let args = [
        "binding",
        "add",
        "tasks.obi.json",
        "new",
        "--source",
        "mcpServer",
        "--operation",
        "acme.tasks.listTasks",
        "--data",
        "@payload",
        "--preference",
        "-7",
        "--idempotent=false",
        "--deprecated",
        "--description",
        "-",
        "-F",
        "json",
    ];
    let out = w.run(&args);
    let r = report(&out);
    assert_eq!(r["added"], json!(["new"]));
    assert_eq!(r["applied"], true);
    assert!(stdout(&out).contains("10000000000000000000000000007"));
    assert!(stderr(&out).contains("unchecked"));
    let b = w.run(&["binding", "show", "tasks.obi.json", "new", "-F", "json"]);
    assert!(stdout(&b).contains("\"operation\": \"listTasks\""));
    let exact = JsonValue::parse(&b.stdout).unwrap();
    for (k, v) in [
        ("preference", "-7"),
        ("idempotent", "false"),
        ("deprecated", "true"),
        ("description", "\"-\""),
    ] {
        assert_eq!(exact.get(k).unwrap().text(), v);
    }
    let before = w.read("tasks.obi.json");
    let no = report(&w.run(&args));
    assert_eq!(no["change"], "no-change");
    assert_eq!(no["patch"], json!([]));
    assert_eq!(before, w.read("tasks.obi.json"));
    let out = w.input(
        &[
            "binding",
            "add",
            "tasks.obi.json",
            "new",
            "--source",
            "mcpServer",
            "--operation",
            "listTasks",
            "--data",
            "-",
        ],
        "null",
    );
    status(&out, 3);
    assert_eq!(w.read("tasks.obi.json"), before);
    let out = w.input(
        &[
            "binding",
            "add",
            "tasks.obi.json",
            "null",
            "--source",
            "mcpServer",
            "--operation",
            "listTasks",
            "--data",
            "-",
            "--dry-run",
            "-F",
            "json",
        ],
        "null",
    );
    assert_eq!(
        report(&out)["patch"][0]["value"],
        json!({"source":"mcpServer","operation":"listTasks","data":null})
    );
}
#[test]
fn binding_add_creates_absent_bindings_and_checks_new_rule_violations() {
    let w = Work::new();
    let d = r#"{"openbindings":"0.2.0","operations":{"x":{}},"sources":{"s":{"kind":"t"}}}"#;
    let mut args = vec![
        "binding",
        "add",
        "-",
        "key",
        "--operation",
        "x",
        "--source",
        "s",
        "--data",
        "true",
        "--dry-run",
        "-F",
        "json",
    ];
    let r = changed(&w, &args, d);
    assert_eq!(
        r["patch"][0],
        json!({"op":"add","path":"/bindings","value":{"key":{"operation":"x","source":"s","data":true}}})
    );
    args[3] = "invalid key";
    let out = w.input(&args, d);
    status(&out, 3);
    assert!(stderr(&out).contains("OBI-04"));
    assert!(stdout(&out).is_empty());
    let draft = d.replace(
        "\"sources\":{\"s\"",
        "\"dependencies\":{\"bad key\":{\"operation\":\"x\"}},\"sources\":{\"s\"",
    );
    let out = w.input(&args, &draft);
    status(&out, 0);
    assert!(stderr(&out).contains("warning: <stdin>:"));
    assert!(stderr(&out).contains("/bindings/invalid key"));
}
#[test]
fn data_errors_do_not_disclose_values_or_change_document() {
    let w = Work::new();
    let base = [
        "binding",
        "add",
        "tasks.obi.json",
        "b",
        "--operation",
        "listTasks",
        "--source",
        "mcpServer",
    ];
    for (extra, body) in [
        (vec![], ""),
        (vec!["--data", "@absent"], ""),
        (vec!["--data", "-"], "1 2"),
        (vec!["--data", "-"], "{\"token\":sensitive-secret}"),
    ] {
        let args = base.iter().copied().chain(extra).collect::<Vec<_>>();
        let out = w.input(&args, body);
        status(&out, 2);
        assert!(!stderr(&out).contains("sensitive-secret"));
        assert!(stdout(&out).is_empty());
    }
    for (i, name) in [(5, "unk"), (7, "unk")] {
        let mut args = base;
        args[i] = name;
        status(&w.run(&args), 2);
    }
    assert_eq!(w.read("tasks.obi.json"), SAMPLE);
}
#[test]
fn no_change_filters_original_bytes_and_obeys_stdout_ownership() {
    let w = Work::new();
    let d = format!(" \n{SAMPLE}\t");
    let out = w.input(
        &[
            "operation",
            "rename",
            "-",
            "createTask",
            "createTask",
            "--keep-alias",
        ],
        &d,
    );
    status(&out, 0);
    assert_eq!(stdout(&out), d);
    assert_eq!(stderr(&out), "no change\n");
    for args in [
        vec!["operation", "rename", "-", "x", "y", "-F", "json"],
        vec!["operation", "remove", "-", "x", "-F", "json"],
        vec![
            "binding",
            "add",
            "-",
            "b",
            "--operation",
            "x",
            "--source",
            "s",
            "--data",
            "-",
        ],
        vec!["operation", "remove", "https://example.invalid/x", "x"],
    ] {
        status(&w.run(&args), 2);
    }
    let out = w.run(&["operation", "list", "absent"]);
    status(&out, 2);
    assert_eq!(stderr(&out), "error: absent does not exist\n");
}
#[test]
#[cfg(unix)]
fn rename_preserves_file_permissions_and_is_atomic_for_existing_readers() {
    use std::os::unix::fs::PermissionsExt;
    let w = Work::new();
    let file = w.path().join("tasks.obi.json");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    let mut old = fs::File::open(&file).unwrap();
    status(
        &w.run(&["operation", "rename", "tasks.obi.json", "listTasks", "find"]),
        0,
    );
    let mut bytes = String::new();
    old.read_to_string(&mut bytes).unwrap();
    assert_eq!(bytes, SAMPLE);
    assert_eq!(
        fs::metadata(file).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert!(w.read("tasks.obi.json").contains("\"find\""));
}
#[test]
fn copyable_hints_quote_document_paths_and_keys() {
    let w = Work::new();
    w.write("my task's.json", SAMPLE);
    let out = w.run(&["dependency", "show", "my task's.json", "assigneeNotifier"]);
    status(&out, 0);
    assert_eq!(
        stderr(&out),
        "hint: ob compat <candidate> 'my task'\\''s.json' --dependency assigneeNotifier\n"
    );
}
#[test]
#[ignore = "requires permission to bind a loopback HTTP listener"]
fn direct_document_url_origin_and_http_errors() {
    use std::{net::TcpListener, thread};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        for _ in 0..5 {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buf = [0; 4096];
            let len = socket.read(&mut buf).unwrap();
            let request = std::str::from_utf8(&buf[..len]).unwrap();
            let (code, body) = if request.starts_with("GET /tasks?x=1 ") {
                ("200 OK", SAMPLE)
            } else if request.starts_with("GET /gate ") {
                ("401 Unauthorized", "")
            } else if request.starts_with("GET /redirect ") {
                socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /tasks?x=1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                continue;
            } else {
                ("404 Not Found", "")
            };
            write!(
                socket,
                "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let w = Work::new();
    status(
        &w.run(&["operation", "list", &format!("{origin}/redirect")]),
        0,
    );
    status(&w.run(&["operation", "list", &origin]), 1);
    status(
        &w.run(&["binding", "list", &format!("{origin}/missing")]),
        2,
    );
    // R1: a URL that answers 401 or 403 is one ob cannot read; the hint says
    // to fetch it with a tool that holds the credential.
    let gated = w.run(&["dependency", "list", &format!("{origin}/gate")]);
    status(&gated, 2);
    assert!(stderr(&gated).contains("asks for sign-in (401)"));
    assert!(stderr(&gated).contains("\nhint: fetch it with a tool that holds the credential"));
    server.join().unwrap();
}

#[test]
fn published_schemas_accept_the_actual_reports_and_reject_missing_members() {
    use openbindings::{ExternalSchema, ExternalSchemas, ValueOutcome};
    use openbindings_json_schema_evaluator::DefaultEvaluator;
    let w = Work::new();
    let schemas = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/reports/v1");
    let base = "https://test.invalid/reports/";
    let resources = ExternalSchemas::new(fs::read_dir(schemas).unwrap().map(|e| {
        let p = e.unwrap().path();
        ExternalSchema {
            uri: format!("{base}{}", p.file_name().unwrap().to_str().unwrap()),
            document: JsonValue::parse(fs::read(p).unwrap()).unwrap(),
        }
    }))
    .unwrap();
    for (schema, cmd) in [
        (
            "operations-list",
            vec!["operation", "list", "tasks.obi.json"],
        ),
        ("bindings-list", vec!["binding", "list", "tasks.obi.json"]),
        (
            "dependencies-list",
            vec!["dependency", "list", "tasks.obi.json"],
        ),
        (
            "binding-add",
            vec![
                "binding",
                "add",
                "tasks.obi.json",
                "new",
                "--operation",
                "createTask",
                "--source",
                "mcpServer",
                "--data",
                "null",
                "--dry-run",
            ],
        ),
        (
            "operation-add",
            vec![
                "operation",
                "add",
                "tasks.obi.json",
                "archiveTask",
                "--dry-run",
            ],
        ),
        (
            "operation-example-add",
            vec![
                "operation",
                "example",
                "add",
                "tasks.obi.json",
                "archived",
                "--operation",
                "createTask",
                "--dry-run",
            ],
        ),
        (
            "operation-rename",
            vec![
                "operation",
                "rename",
                "tasks.obi.json",
                "createTask",
                "x",
                "--dry-run",
                "--keep-alias",
            ],
        ),
        (
            "operation-remove",
            vec![
                "operation",
                "remove",
                "tasks.obi.json",
                "createTask",
                "--dry-run",
                "--cascade",
            ],
        ),
    ] {
        let args: Vec<_> = cmd.into_iter().chain(["-F", "json"]).collect();
        let validator = resources
            .prepare(
                &format!("{base}{schema}.schema.json"),
                &DefaultEvaluator::new(),
            )
            .unwrap();
        let out = w.run(&args);
        status(&out, 0);
        let val = JsonValue::parse(&out.stdout).unwrap();
        assert!(
            matches!(validator.evaluate(&val), ValueOutcome::Satisfies),
            "{schema}"
        );
        let bad = Document::from_json(val).remove("/formatVersion").unwrap();
        assert!(
            matches!(validator.evaluate(bad.value()), ValueOutcome::Fails { .. }),
            "{schema}"
        );
    }
}

#[test]
fn binding_add_lays_out_data_as_ob_does_and_reports_the_value_on_one_line() {
    let w = Work::new();
    let long = "a".repeat(60);
    let data =
        format!(r#"{{"target":"z","adapt":{{"input":"{long}","list":[1,2.50,{{"a":[]}}]}}}}"#);
    let args = [
        "binding",
        "add",
        "tasks.obi.json",
        "k",
        "--operation",
        "createTask",
        "--source",
        "mcpServer",
        "--data",
        &data,
        "--idempotent",
    ];
    let mut dry = args.to_vec();
    dry.extend(["--dry-run", "-F", "json"]);
    let out = w.run(&dry);
    status(&out, 0);
    // The document's indentation stays out of the report: one line, tokens exact.
    let value = format!(
        r#"      "value": {{ "operation": "createTask", "source": "mcpServer", "data": {{ "target": "z", "adapt": {{ "input": "{long}", "list": [1, 2.50, {{ "a": [] }}] }} }}, "idempotent": true }}"#
    );
    assert!(
        stdout(&out).contains(&format!("{value}\n")),
        "{}",
        stdout(&out)
    );
    assert_eq!(w.read("tasks.obi.json"), SAMPLE);
    status(&w.run(&args), 0);
    let written = format!(
        r#"    "k": {{
      "operation": "createTask",
      "source": "mcpServer",
      "data": {{
        "target": "z",
        "adapt": {{
          "input": "{long}",
          "list": [1, 2.50, {{ "a": [] }}]
        }}
      }},
      "idempotent": true
    }}
  }},"#
    );
    let after = w.read("tasks.obi.json");
    assert!(after.contains(&written), "{after}");
    // Short data stays on one line, in the samples' style.
    status(
        &w.run(&[
            "binding",
            "add",
            "tasks.obi.json",
            "s",
            "--operation",
            "createTask",
            "--source",
            "httpApi",
            "--data",
            r##"{"target":"#/paths/~1tasks/post"}"##,
        ]),
        0,
    );
    assert!(
        w.read("tasks.obi.json")
            .contains("      \"data\": { \"target\": \"#/paths/~1tasks/post\" }\n    }\n  },")
    );
}

#[test]
fn binding_add_without_a_descriptor_needs_data_and_prompts_for_nothing() {
    let w = Work::new();
    let out = w.run(&[
        "binding",
        "add",
        "tasks.obi.json",
        "k",
        "--operation",
        "createTask",
        "--source",
        "mcpServer",
    ]);
    status(&out, 2);
    assert_eq!(
        stderr(&out),
        "error: no descriptor for example.mcp@1 gives its binding-data schema to prompt \
         from; give --data to record the data unchecked, or write the binding in your editor \
         and run ob validate\n"
    );
    assert!(stdout(&out).is_empty());
    assert_eq!(w.read("tasks.obi.json"), SAMPLE);
}

#[test]
fn show_prints_multi_line_descriptions_as_lines_and_escapes_other_controls() {
    let w = Work::new();
    let d = r#"{"openbindings":"0.2.0","operations":{"a":{"description":"First.\n\nSecond \u001b[31mred\r\nthird.","examples":{"e":{"description":"x\ny","input":1}}}},"dependencies":{"d":{"operation":"a","description":"One\nTwo"}}}"#;
    let out = w.input(&["operation", "show", "-", "a"], d);
    status(&out, 0);
    assert_eq!(
        stdout(&out),
        "a\nFirst.\n\nSecond \\u001b[31mred\nthird.\n\nAliases           none\nTags              none\nInput schema      none\nOutput schema     none\nExamples          e\n                    x\n                    y\n                    input   1\nBindings          none\nDependencies      d   any\n"
    );
    let out = w.input(&["dependency", "show", "-", "d"], d);
    status(&out, 0);
    assert!(
        stdout(&out).starts_with("d\nOne\nTwo\n\n"),
        "{}",
        stdout(&out)
    );
}

// Relations that name an operation by an alias, in a draft that breaks OBI-06
// or OBI-08, name it as surely as its key does (§5.1).
const ALIAS_NAMED: &str = r#"{
  "openbindings": "0.2.0",
  "operations": {
    "send": { "aliases": ["notifications.send"] },
    "other": {}
  },
  "sources": { "s": { "kind": "k@1" } },
  "bindings": {
    "send.s": { "operation": "notifications.send", "source": "s" }
  },
  "dependencies": { "notifier": { "operation": "notifications.send" } }
}
"#;

#[test]
fn remove_refuses_while_relations_name_the_operation_by_an_alias() {
    let w = Work::new();
    w.write("d.obi.json", ALIAS_NAMED);
    let out = w.run(&["operation", "remove", "d.obi.json", "send"]);
    status(&out, 3);
    let err = stderr(&out);
    assert!(err.contains("send.s") && err.contains("notifier"), "{err}");
    assert_eq!(w.read("d.obi.json"), ALIAS_NAMED);
}

#[test]
fn cascade_removes_relations_that_name_the_operation_by_an_alias() {
    let w = Work::new();
    w.write("d.obi.json", ALIAS_NAMED);
    let out = w.run(&["operation", "remove", "d.obi.json", "send", "--cascade"]);
    status(&out, 0);
    let next: Value = serde_json::from_str(&w.read("d.obi.json")).unwrap();
    assert!(
        next["bindings"].get("send.s").is_none(),
        "dangling binding left"
    );
    assert!(
        next["dependencies"].get("notifier").is_none(),
        "dangling dependency left"
    );
}

#[test]
fn lists_and_show_count_relations_that_name_an_operation_by_an_alias() {
    let w = Work::new();
    w.write("d.obi.json", ALIAS_NAMED);
    let list = report(&w.run(&["operation", "list", "d.obi.json", "-F", "json"]));
    assert_eq!(list["operations"][0]["bindings"], json!(["send.s"]));
    assert_eq!(list["operations"][0]["dependencies"], json!(["notifier"]));
    assert_eq!(list["operations"][1]["bindings"], json!([]));
    let show = w.run(&["operation", "show", "d.obi.json", "send"]);
    status(&show, 0);
    assert!(stdout(&show).contains("send.s") && stdout(&show).contains("notifier"));
    for name in ["send", "notifications.send"] {
        let bindings = report(&w.run(&[
            "binding",
            "list",
            "d.obi.json",
            "--operation",
            name,
            "-F",
            "json",
        ]));
        assert_eq!(bindings["bindings"][0]["key"], "send.s", "{name}");
    }
    // A rename leaves them naming the operation by the alias, which still
    // identifies it; a plain rename only renames.
    let out = w.run(&["operation", "rename", "d.obi.json", "send", "post"]);
    status(&out, 0);
    assert_eq!(
        stderr(&out).lines().next(),
        Some("renamed operation send to post")
    );
    assert_eq!(
        w.read("d.obi.json"),
        ALIAS_NAMED.replacen("\"send\"", "\"post\"", 1)
    );
}

// R3: a field whose shape is wrong is shown as unreadable, with its own
// location; the rest of its part stays readable. A draft-07 $schema in an
// input (OBI-09, and so OBI-02) used to blank the whole operation.
#[test]
fn show_keeps_readable_fields_of_an_operation_with_one_bad_field() {
    let w = Work::new();
    w.write(
        "d7.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"a":{"aliases":["acme.a"],"description":"Hi","input":{"$schema":"http://json-schema.org/draft-07/schema#","type":"string"}}},"sources":{"s":{"kind":"k@1"}},"bindings":{"a.s":{"operation":"a","source":"s"}}}"#,
    );
    let out = w.run(&["operation", "show", "d7.obi.json", "a"]);
    status(&out, 0);
    let text = stdout(&out);
    for shown in ["Hi", "acme.a", "a.s", "/operations/a/input"] {
        assert!(text.contains(shown), "{shown} missing from:\n{text}");
    }
}

#[test]
fn only_the_field_or_example_with_the_wrong_shape_is_unreadable() {
    let w = Work::new();
    let d = r#"{"openbindings":"0.2.0","operations":{"a":{"description":5,"deprecated":"yes","examples":{"e":{"input":1,"zz":2},"f":{"description":3,"output":2},"g":4}},"b":{"x-tag":1}},"bindings":{"b1":{"operation":"b","source":"s","idempotent":"no","data":{"k":1}},"b2":{"operation":"b","source":"s","foo":1}},"sources":{"s":{"kind":"k@1"}},"dependencies":{"d":{"operation":"b","kinds":"k@1"}}}"#;
    let show = w.input(&["operation", "show", "-", "a"], d);
    status(&show, 0);
    assert_eq!(
        stdout(&show),
        "a\nunreadable: <stdin>:1:58 (at /operations/a/description)\n\nAliases           none\nTags              none\nDeprecated        unreadable: <stdin>:1:73 (at /operations/a/deprecated)\nInput schema      none\nOutput schema     none\nExamples          e\n                    input   1\n                  f\n                    unreadable: <stdin>:1:133 (at /operations/a/examples/f/description)\n                    output   2\n                  g   unreadable: <stdin>:1:151 (at /operations/a/examples/g)\nBindings          none\nDependencies      none\n"
    );
    let example = w.input(&["operation", "show", "-", "a", "--example", "g"], d);
    assert_eq!(
        stdout(&example),
        "a, example g   unreadable: <stdin>:1:151 (at /operations/a/examples/g)\n"
    );
    let binding = w.input(&["binding", "show", "-", "b1"], d);
    assert_eq!(
        stdout(&binding),
        "b1\n\nOperation    b\nSource       s (k@1)\nData         {\"k\":1}\nIdempotent   unreadable: <stdin>:1:232 (at /bindings/b1/idempotent)\n"
    );
    let dependency = w.input(&["dependency", "show", "-", "d"], d);
    assert!(
        stdout(&dependency).ends_with(
            "Operation   b\nKinds       unreadable: <stdin>:1:374 (at /dependencies/d/kinds)\n"
        ),
        "{}",
        stdout(&dependency)
    );
    // A list row cannot show a field it reads, so the row is unreadable; one
    // that reads no unreadable field (b2's foo, a's examples) stays readable.
    let ops = report(&w.input(&["operation", "list", "-", "-F", "json"], d));
    assert_eq!(ops["operations"][0]["unreadable"], true);
    assert_eq!(ops["operations"][0]["location"]["pointer"], "/operations/a");
    assert_eq!(ops["operations"][1]["key"], "b");
    assert_eq!(ops["operations"][1]["bindings"], json!(["b1", "b2"]));
    let bindings = report(&w.input(&["binding", "list", "-", "-F", "json"], d));
    assert_eq!(bindings["bindings"][0]["unreadable"], true);
    assert_eq!(bindings["bindings"][1]["source"], "s");
    let deps = report(&w.input(&["dependency", "list", "-", "-F", "json"], d));
    assert_eq!(deps["dependencies"][0]["unreadable"], true);
}

// With findings past the SDK's retention (4096), every row of a list used to
// re-validate a stub document, twice in text mode: 46 s against 0.23 s for
// ob validate on a 3 MB draft.
#[test]
fn list_on_a_draft_with_truncated_findings_costs_about_what_validate_costs() {
    let w = Work::new();
    let mut bindings = Vec::new();
    for i in 0..10000 {
        bindings.push(format!(
            r#""b{i}": {{"operation": "a", "source": "s", "preference": "x"}}"#
        ));
        bindings.push(format!(r#""g{i}": {{"operation": "a", "source": "s"}}"#));
    }
    w.write(
        "big.obi.json",
        &format!(
            r#"{{"openbindings": "0.2.0", "operations": {{"a": {{}}}}, "sources": {{"s": {{"kind": "k@1"}}}}, "bindings": {{{}}}}}"#,
            bindings.join(", ")
        ),
    );
    // Time both warm, the quickest of three runs each: the first run of a
    // fresh build can take seconds, and tests run side by side.
    status(&w.run(&["--version"]), 0);
    let quickest = |args: &[&str], code| {
        (0..3)
            .map(|_| {
                let start = std::time::Instant::now();
                let out = w.run(args);
                let elapsed = start.elapsed();
                status(&out, code);
                (elapsed, out)
            })
            .min_by_key(|(elapsed, _)| *elapsed)
            .unwrap()
    };
    let (validate, _) = quickest(&["validate", "big.obi.json"], 1);
    let (list, l) = quickest(&["binding", "list", "big.obi.json"], 0);
    assert!(
        list < validate * 5,
        "binding list took {list:?}; validate took {validate:?}"
    );
    // The rows past the retained findings are judged as surely as the first.
    let rows: Vec<_> = stdout(&l).lines().skip(1).collect();
    assert_eq!(rows.len(), 20000);
    assert!(rows[19998].starts_with("b9999") && rows[19998].contains("unreadable: big.obi.json:"));
    assert!(rows[19999].starts_with("g9999") && !rows[19999].contains("unreadable"));
}

// Past even the SDK's allowance for finding pointers, an entry is asked
// about alone, and still only its bad field is unreadable.
#[test]
fn fields_past_every_retained_finding_are_still_judged_one_by_one() {
    let w = Work::new();
    let key = "k".repeat(70_000);
    let examples: Vec<_> = (0..130)
        .map(|i| format!(r#""e{i}": {{"input": {i}, "zz": 1}}"#))
        .chain([r#""z": {"description": 3, "input": 0}"#.to_owned()])
        .collect();
    w.write(
        "long.obi.json",
        &format!(
            r#"{{"openbindings": "0.2.0", "operations": {{"{key}": {{"examples": {{{}}}}}}}}}"#,
            examples.join(", ")
        ),
    );
    let out = w.run(&["operation", "show", "long.obi.json", &key]);
    status(&out, 0);
    let text = stdout(&out);
    assert!(text.contains("\n                  e129\n                    input   129\n"));
    assert!(text.contains(&format!("/operations/{key}/examples/z/description)\n")));
    assert_eq!(text.matches("unreadable").count(), 1);
}

// An insertion into an empty object in an expanded document was glued to the
// brace: "bindings": {"b.s":{ ... }}, and "b": {"aliases":["a"]}.
#[test]
fn binding_add_into_empty_bindings_follows_the_document_layout() {
    let w = Work::new();
    let d = "{\n  \"openbindings\": \"0.2.0\",\n  \"operations\": {\n    \"a\": {}\n  },\n  \"sources\": {\n    \"s\": { \"kind\": \"k@1\" }\n  },\n  \"bindings\": {}\n}\n";
    w.write("e.obi.json", d);
    let out = w.run(&[
        "binding",
        "add",
        "e.obi.json",
        "b.s",
        "--operation",
        "a",
        "--source",
        "s",
        "--data",
        r#"{"x":1}"#,
    ]);
    status(&out, 0);
    assert!(
        w.read("e.obi.json").contains(
            "  \"bindings\": {\n    \"b.s\": {\n      \"operation\": \"a\",\n      \"source\": \"s\",\n      \"data\": { \"x\": 1 }\n    }\n  }\n"
        ),
        "{}",
        w.read("e.obi.json")
    );
    let out = w.run(&[
        "operation",
        "rename",
        "e.obi.json",
        "a",
        "c",
        "--keep-alias",
    ]);
    status(&out, 0);
    assert!(
        w.read("e.obi.json").contains(
            "  \"operations\": {\n    \"c\": {\n      \"aliases\": [\"a\"]\n    }\n  },\n"
        ),
        "{}",
        w.read("e.obi.json")
    );
    // CRLF and tabs are kept; a compact document stays compact.
    let crlf = w.input(
        &["operation", "rename", "-", "a", "c", "--keep-alias"],
        &d.replace("  ", "\t").replace('\n', "\r\n"),
    );
    assert!(
        stdout(&crlf).contains(
            "\t\"operations\": {\r\n\t\t\"c\": {\r\n\t\t\t\"aliases\": [\"a\"]\r\n\t\t}\r\n\t},"
        ),
        "{}",
        stdout(&crlf)
    );
    let compact = w.input(
        &["operation", "rename", "-", "a", "c", "--keep-alias"],
        r#"{"openbindings":"0.2.0","operations":{"a":{}}}"#,
    );
    assert_eq!(
        stdout(&compact),
        r#"{"openbindings":"0.2.0","operations":{"c":{"aliases":["a"]}}}"#
    );
}

// R7: the R5 refusals of -F json and of a second standard-input reader are
// error lines with a hint, not ob's placeholder-era prefix and footer.
#[test]
fn json_report_refusal_on_standard_input_is_an_error_line() {
    let w = Work::new();
    let d = "{\"openbindings\": \"0.2.0\", \"operations\": {\"a\": {}}}";
    for args in [
        vec!["operation", "rename", "-", "a", "b", "-F", "json"],
        vec![
            "binding",
            "add",
            "-",
            "k",
            "--operation",
            "a",
            "--source",
            "s",
            "--data",
            "-",
        ],
    ] {
        let out = w.input(&args, d);
        status(&out, 2);
        let err = stderr(&out);
        assert!(err.starts_with("error: "), "{err}");
        assert!(err.contains("\nhint: ob "), "{err}");
        assert!(!err.contains("intended syntax"), "{err}");
    }
}

// A refused remove says what to do next: --cascade for the relations, the
// editor or ob patch for references, which --cascade leaves.
#[test]
fn remove_refusals_give_the_next_step_and_the_summary_groups_by_part() {
    let w = Work::new();
    let d = r##"{"openbindings":"0.2.0","operations":{"a":{"input":{"type":"string"}},"b":{"input":{"$ref":"#/operations/a/input"}}},"sources":{"s":{"kind":"k@1"}},"bindings":{"a.s":{"operation":"a","source":"s"}},"dependencies":{"d1":{"operation":"a"},"d2":{"operation":"a"}}}"##;
    w.write("r.obi.json", d);
    let out = w.run(&["operation", "remove", "r.obi.json", "a", "--dry-run"]);
    status(&out, 3);
    assert_eq!(
        stderr(&out),
        "error: operation a is still named by 1 binding, 2 dependencies and 1 reference, so nothing was written\n  binding a.s (at /bindings/a.s/operation)\n  dependency d1 (at /dependencies/d1/operation)\n  dependency d2 (at /dependencies/d2/operation)\n  \"#/operations/a/input\" (at /operations/b/input/$ref)\nhint: ob operation remove r.obi.json a --cascade --dry-run removes the 1 binding and 2 dependencies too\nhint: change the references in your editor or with ob patch first; --cascade leaves them\n"
    );
    let out = w.input(&["operation", "remove", "-", "createTask"], SAMPLE);
    status(&out, 3);
    assert!(
        stderr(&out)
            .ends_with("hint: ob operation remove <obi> createTask --cascade removes them too\n")
    );
    let out = w.run(&["operation", "remove", "r.obi.json", "b"]);
    status(&out, 0);
    let out = w.run(&["operation", "remove", "r.obi.json", "a", "--cascade"]);
    status(&out, 0);
    assert_eq!(
        stderr(&out),
        "removed operation a; cascaded 1 binding: a.s; 2 dependencies: d1, d2\n"
    );
}

// A refused rename says why: the name grammar, or whose name the new key is.
#[test]
fn rename_refusals_state_the_grammar_and_whose_name_it_is() {
    let w = Work::new();
    for (new, expected) in [
        (
            "add task",
            "error: \"add task\" breaks the name grammar (OBI-04); nothing was written\nhint: a key starts with an ASCII letter, digit or underscore, then uses only letters, digits, underscores, dots or hyphens\n",
        ),
        (
            "acme.tasks.createTask",
            "error: acme.tasks.createTask is already an alias of createTask (OBI-05); nothing was written\nhint: to make it the key, remove it from createTask's aliases first, in your editor or with ob patch\n",
        ),
        (
            "acme.tasks.listTasks",
            "error: acme.tasks.listTasks is already an alias of listTasks (OBI-05); nothing was written\n",
        ),
        (
            "listTasks",
            "error: listTasks already names another operation (OBI-05); nothing was written\n",
        ),
    ] {
        let out = w.run(&["operation", "rename", "tasks.obi.json", "createTask", new]);
        status(&out, 3);
        assert_eq!(stderr(&out), expected);
    }
    assert_eq!(w.read("tasks.obi.json"), SAMPLE);
}

// binding add decides a taken key first: before it consults the descriptor,
// warns that data is unchecked, or would prompt.
#[test]
fn binding_add_decides_a_taken_key_before_the_data() {
    let w = Work::new();
    let base = [
        "binding",
        "add",
        "tasks.obi.json",
        "createTask.mcp",
        "--operation",
        "createTask",
        "--source",
    ];
    for extra in [
        vec!["mcpServer"],
        vec!["httpApi", "--data", "{}"],
        vec!["mcpServer", "--data", r#"{"tool":"other"}"#],
    ] {
        let out = w.run(&[&base[..], &extra[..]].concat());
        status(&out, 3);
        assert_eq!(
            stderr(&out),
            "error: createTask.mcp already names a different binding; nothing was written\nhint: ob binding show tasks.obi.json createTask.mcp\n",
            "{extra:?}"
        );
    }
    let again = w.run(
        &[
            &base[..],
            &["mcpServer", "--data", r#"{"tool":"create_task"}"#],
        ]
        .concat(),
    );
    status(&again, 0);
    assert_eq!(stderr(&again), "no change\n");
    // The other adds show the part that is there.
    for (args, hint) in [
        (
            vec!["operation", "add", "tasks.obi.json", "createTask"],
            "hint: ob operation show tasks.obi.json createTask\n",
        ),
        (
            vec![
                "operation",
                "example",
                "add",
                "tasks.obi.json",
                "basic",
                "--operation",
                "createTask",
            ],
            "hint: ob operation show tasks.obi.json createTask --example basic\n",
        ),
        (
            vec![
                "dependency",
                "add",
                "tasks.obi.json",
                "assigneeNotifier",
                "--operation",
                "createTask",
            ],
            "hint: ob dependency show tasks.obi.json assigneeNotifier\n",
        ),
        (
            vec!["schema", "add", "tasks.obi.json", "Task", "{}"],
            "hint: ob schema show tasks.obi.json Task\n",
        ),
    ] {
        let out = w.run(&args);
        status(&out, 3);
        assert!(stderr(&out).ends_with(hint), "{}", stderr(&out));
    }
    assert_eq!(w.read("tasks.obi.json"), SAMPLE);
}

// A value that cannot be read names the option and the file.
#[test]
fn unreadable_value_files_are_named() {
    let w = Work::new();
    fs::create_dir(w.path().join("dir")).unwrap();
    for (args, expected) in [
        (
            vec![
                "binding",
                "add",
                "tasks.obi.json",
                "k",
                "--operation",
                "createTask",
                "--source",
                "mcpServer",
                "--data",
                "@nope.json",
            ],
            "error: --data file nope.json does not exist\n",
        ),
        (
            vec![
                "operation",
                "add",
                "tasks.obi.json",
                "zz",
                "--input",
                "@dir",
            ],
            "error: cannot read --input file dir: it is a directory\n",
        ),
    ] {
        let out = w.run(&args);
        status(&out, 2);
        assert_eq!(stderr(&out), expected);
    }
    assert_eq!(w.read("tasks.obi.json"), SAMPLE);
    // A failed write names the document, not the temporary file beside it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::write(w.path().join("dir/t.obi.json"), SAMPLE).unwrap();
        fs::set_permissions(w.path().join("dir"), fs::Permissions::from_mode(0o555)).unwrap();
        let out = w.run(&[
            "operation",
            "rename",
            "dir/t.obi.json",
            "createTask",
            "addTask",
        ]);
        fs::set_permissions(w.path().join("dir"), fs::Permissions::from_mode(0o755)).unwrap();
        status(&out, 2);
        assert_eq!(
            stderr(&out),
            "error: cannot write dir/t.obi.json: the directory dir is not writable, and ob replaces the file through a new one there\n"
        );
        // A new file in that directory is refused by the directory alone.
        fs::set_permissions(w.path().join("dir"), fs::Permissions::from_mode(0o555)).unwrap();
        let out = w.run(&["init", "dir/new.obi.json"]);
        fs::set_permissions(w.path().join("dir"), fs::Permissions::from_mode(0o755)).unwrap();
        status(&out, 2);
        assert_eq!(
            stderr(&out),
            "error: cannot write dir/new.obi.json: the directory dir is not writable\n"
        );
    }
}

// A hint that repeats the document names standard input <obi>: the
// document is not there to read again.
#[test]
fn dependency_show_on_standard_input_hints_a_document_placeholder() {
    let w = Work::new();
    let out = w.input(&["dependency", "show", "-", "assigneeNotifier"], SAMPLE);
    status(&out, 0);
    assert_eq!(
        stderr(&out),
        "hint: ob compat <candidate> <obi> --dependency assigneeNotifier\n"
    );
}

// R4: a name that identifies nothing gets a suggestion when one is close,
// wherever it is given, a reference to a named schema in an add included.
#[test]
fn every_name_argument_and_schema_reference_suggests_a_close_name() {
    let w = Work::new();
    let add = |extra: &[&str]| {
        let mut args = vec!["binding", "add", "tasks.obi.json", "k", "--data", "{}"];
        args.extend(extra);
        w.run(&args)
    };
    for (extra, hint) in [
        (
            ["--operation", "createTsk", "--source", "httpApi"],
            "createTask",
        ),
        (
            ["--operation", "acme.tasks.listTask", "--source", "httpApi"],
            "acme.tasks.listTasks",
        ),
        (
            ["--operation", "createTask", "--source", "htpApi"],
            "httpApi",
        ),
    ] {
        let out = add(&extra);
        status(&out, 2);
        assert!(
            stderr(&out).contains(&format!("\nhint: did you mean {hint}")),
            "{}",
            stderr(&out)
        );
    }
    for (args, hint) in [
        (
            vec![
                "operation",
                "add",
                "tasks.obi.json",
                "zz",
                "--output",
                "#/schemas/Tsk",
            ],
            Some("#/schemas/Task"),
        ),
        (
            vec![
                "operation",
                "add",
                "tasks.obi.json",
                "zz",
                "--output",
                r##"{"type":"array","items":{"$ref":"#/schemas/Tsk/properties/id"}}"##,
            ],
            Some("#/schemas/Task/properties/id"),
        ),
        (
            vec![
                "schema",
                "add",
                "tasks.obi.json",
                "Failure",
                "#/schemas/Problm",
            ],
            Some("#/schemas/Problem"),
        ),
        (
            vec![
                "operation",
                "add",
                "tasks.obi.json",
                "zz",
                "--output",
                "#/schemas/Nothing",
            ],
            None,
        ),
    ] {
        let out = w.run(&args);
        status(&out, 3);
        let err = stderr(&out);
        // The guard every edit command shares, in the draft's words (R3).
        assert!(
            err.starts_with("error: the edit introduces a violation of OBI-12, a rule the document met, so nothing was written\n  tasks.obi.json after the edit: OBI-12: "),
            "{err}"
        );
        match hint {
            Some(hint) => assert!(
                err.ends_with(&format!("\nhint: did you mean {hint}?\n")),
                "{err}"
            ),
            None => assert!(!err.contains("hint:"), "{err}"),
        }
    }
    assert_eq!(w.read("tasks.obi.json"), SAMPLE);
}

// A rename leaves binding keys as they are, being names; it says which of
// the operation's binding keys still spell the old key, and (round four,
// e2e3-provider F5) gives the patch that renames them.
#[test]
fn rename_names_the_binding_keys_that_still_spell_the_old_key() {
    let w = Work::new();
    let out = w.run(&[
        "operation",
        "rename",
        "tasks.obi.json",
        "completeTask",
        "finishTask",
    ]);
    status(&out, 0);
    assert_eq!(
        stderr(&out),
        "renamed operation completeTask to finishTask; updated 1 binding\n\
         hint: binding keys are names, so completeTask.http still says completeTask; to rename it to finishTask.http:\n    \
         ob patch tasks.obi.json '[{\"op\":\"move\",\"from\":\"/bindings/completeTask.http\",\"path\":\"/bindings/finishTask.http\"}]'\n"
    );
    let out = w.run(&[
        "operation",
        "rename",
        "tasks.obi.json",
        "notifications.send",
        "notify",
    ]);
    status(&out, 0);
    assert_eq!(
        stderr(&out),
        "renamed operation notifications.send to notify; updated 1 dependency\n"
    );
    // A new key another binding already has would be replaced by the move,
    // so the hint gives no patch; a document on standard input is <obi>.
    let doc = r#"{"openbindings":"0.2.0","operations":{"a":{},"b":{}},"sources":{"s":{"kind":"x@1"}},"bindings":{"a.s":{"operation":"a","source":"s"},"c.s":{"operation":"b","source":"s"}}}"#;
    let out = w.input(&["operation", "rename", "-", "a", "c"], doc);
    status(&out, 0);
    assert_eq!(
        stderr(&out),
        "renamed operation a to c; updated 1 binding\nhint: binding keys are names, so a.s still says a; change it in your editor or with ob patch\n"
    );
    let out = w.input(&["operation", "rename", "-", "a", "d"], doc);
    assert!(
        stderr(&out).ends_with(
            "to rename it to d.s:\n    ob patch <obi> '[{\"op\":\"move\",\"from\":\"/bindings/a.s\",\"path\":\"/bindings/d.s\"}]'\n"
        ),
        "{}",
        stderr(&out)
    );
}

/// One writer for every edit command (documents::write): a removal that
/// empties a map closes it up to {}, rather than leaving a line of
/// whitespace, in a document laid out other than as ob fmt lays it out.
#[test]
fn removals_that_empty_a_map_close_it_up() {
    let w = Work::new();
    w.write(
        "doc.json",
        "{\n    \"openbindings\": \"0.2.0\",\n    \"operations\": {\n        \"a\": {}\n    },\n    \"sources\": {\n        \"s\": { \"kind\": \"x@1\" }\n    },\n    \"bindings\": {\n        \"a.s\": { \"operation\": \"a\", \"source\": \"s\" }\n    },\n    \"schemas\": {\n        \"T\": true\n    }\n}\n",
    );
    status(
        &w.run(&["operation", "remove", "doc.json", "a", "--cascade"]),
        0,
    );
    status(&w.run(&["schema", "remove", "doc.json", "T"]), 0);
    assert_eq!(
        w.read("doc.json"),
        "{\n    \"openbindings\": \"0.2.0\",\n    \"operations\": {},\n    \"sources\": {\n        \"s\": { \"kind\": \"x@1\" }\n    },\n    \"bindings\": {},\n    \"schemas\": {}\n}\n"
    );
}

/// A new bindings map goes where ob's field order puts it, as every edit
/// command's new root map does, in the document's own indent unit.
#[test]
fn a_new_bindings_map_goes_where_field_order_puts_it() {
    let w = Work::new();
    w.write(
        "doc.json",
        "{\n\t\"openbindings\": \"0.2.0\",\n\t\"operations\": {\n\t\t\"a\": {}\n\t},\n\t\"sources\": {\n\t\t\"s\": {\"kind\": \"x@1\"}\n\t},\n\t\"schemas\": {}\n}\n",
    );
    let args = [
        "binding",
        "add",
        "doc.json",
        "a.s",
        "--operation",
        "a",
        "--source",
        "s",
        "--data",
        "{}",
    ];
    status(&w.run(&args), 0);
    assert_eq!(
        w.read("doc.json"),
        "{\n\t\"openbindings\": \"0.2.0\",\n\t\"operations\": {\n\t\t\"a\": {}\n\t},\n\t\"sources\": {\n\t\t\"s\": {\"kind\": \"x@1\"}\n\t},\n\t\"bindings\": {\n\t\t\"a.s\": {\n\t\t\t\"operation\": \"a\",\n\t\t\t\"source\": \"s\",\n\t\t\t\"data\": {}\n\t\t}\n\t},\n\t\"schemas\": {}\n}\n"
    );
}

// Round two (STYLE S3, S4, S5): a part list warns about a draft in the
// display warning's words, an add refused for want of a terminal gives the
// syntax hint, and the three remove refusals read one way.
#[test]
fn part_lists_warn_that_a_draft_is_non_conformant() {
    let w = Work::new();
    w.write(
        "draft.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"a":{"bogus":1}}}"#,
    );
    for group in ["operation", "binding", "dependency"] {
        let out = w.run(&[group, "list", "draft.obi.json"]);
        status(&out, 0);
        assert_eq!(
            stderr(&out),
            "warning: draft.obi.json is non-conformant (OBI-02); ob validate draft.obi.json lists the findings\n"
        );
    }
}

#[test]
fn an_add_that_cannot_prompt_names_what_is_missing_and_the_syntax() {
    let w = Work::new();
    for (args, expected) in [
        (
            vec!["schema", "add", "tasks.obi.json", "Note"],
            "error: <schema> is required without a terminal\nhint: ob schema add --help shows the syntax\n",
        ),
        (
            vec!["dependency", "add", "tasks.obi.json", "notify"],
            "error: --operation <name> is required without a terminal\nhint: ob dependency add --help shows the syntax\n",
        ),
        (
            vec!["operation", "example", "add", "tasks.obi.json", "e"],
            "error: --operation is required without a terminal\nhint: ob operation example add --help shows the syntax\n",
        ),
    ] {
        let out = w.run(&args);
        status(&out, 2);
        assert_eq!(stderr(&out), expected, "{args:?}");
    }
    assert_eq!(w.read("tasks.obi.json"), SAMPLE);
}

#[test]
fn an_add_refuses_a_key_that_breaks_the_grammar_in_rename_s_words() {
    let w = Work::new();
    for args in [
        vec!["operation", "add", "tasks.obi.json", "bad key", "--yes"],
        vec![
            "binding",
            "add",
            "tasks.obi.json",
            "bad key",
            "--operation",
            "listTasks",
            "--source",
            "httpApi",
            "--data",
            r##"{"target":"#/paths/~1tasks/get"}"##,
        ],
        vec![
            "dependency",
            "add",
            "tasks.obi.json",
            "bad key",
            "--operation",
            "listTasks",
        ],
    ] {
        let out = w.run(&args);
        status(&out, 3);
        assert_eq!(
            stderr(&out),
            "error: \"bad key\" breaks the name grammar (OBI-04); nothing was written\nhint: a key starts with an ASCII letter, digit or underscore, then uses only letters, digits, underscores, dots or hyphens\n",
            "{args:?}"
        );
    }
    assert_eq!(w.read("tasks.obi.json"), SAMPLE);
}

#[test]
fn operation_remove_names_what_still_names_it() {
    let w = Work::new();
    let out = w.run(&["operation", "remove", "tasks.obi.json", "createTask"]);
    status(&out, 3);
    assert_eq!(
        stderr(&out),
        "error: operation createTask is still named by 2 bindings, so nothing was written\n  binding createTask.http (at /bindings/createTask.http/operation)\n  binding createTask.mcp (at /bindings/createTask.mcp/operation)\nhint: ob operation remove tasks.obi.json createTask --cascade removes them too\n"
    );
    assert_eq!(w.read("tasks.obi.json"), SAMPLE);
}

#[test]
fn source_remove_refuses_in_the_shape_of_the_other_removes() {
    let w = Work::new();
    let out = w.run(&["source", "remove", "tasks.obi.json", "mcpServer"]);
    status(&out, 3);
    assert_eq!(
        stderr(&out),
        "error: source mcpServer is still named by 1 binding, so nothing was written\n  binding createTask.mcp (at /bindings/createTask.mcp/source)\nhint: ob source remove tasks.obi.json mcpServer --cascade removes them too\n"
    );
    let out = w.input(&["source", "remove", "-", "mcpServer", "--dry-run"], SAMPLE);
    status(&out, 3);
    assert!(stderr(&out).ends_with(
        "hint: ob source remove <obi> mcpServer --cascade --dry-run removes them too\n"
    ));
    assert_eq!(w.read("tasks.obi.json"), SAMPLE);
}

// Round two (STYLE S4, J19): a missing document reads one way in every
// command, the readers' lists included.
#[test]
fn a_missing_document_does_not_exist_in_every_reader() {
    let w = Work::new();
    for args in [
        vec!["operation", "list", "nope.json"],
        vec!["binding", "show", "nope.json", "k"],
        vec!["schema", "list", "nope.json"],
        vec!["show", "nope.json"],
        vec!["validate", "nope.json"],
        vec!["diff", "tasks.obi.json", "nope.json"],
    ] {
        let out = w.run(&args);
        status(&out, 2);
        assert_eq!(
            stderr(&out),
            "error: nope.json does not exist\n",
            "{args:?}"
        );
    }
}

// Round two (inventory S12-5, recommendation adopted): binding add locates
// the binding it wrote, as every other add does.
#[test]
fn binding_add_reports_where_it_wrote_the_binding() {
    let w = Work::new();
    let args = [
        "binding",
        "add",
        "tasks.obi.json",
        "listTasks.v2",
        "--operation",
        "listTasks",
        "--source",
        "httpApi",
        "--data",
        r##"{"target":"#/paths/~1v2~1tasks/get"}"##,
        "-F",
        "json",
    ];
    let r = report(&w.run(&args));
    assert_eq!(r["added"], json!(["listTasks.v2"]));
    assert_eq!(r["locations"][0]["pointer"], "/bindings/listTasks.v2");
    let written = w.read("tasks.obi.json");
    let offset = r["locations"][0]["offset"].as_u64().unwrap() as usize;
    assert!(written[offset..].starts_with('{'), "{}", &written[offset..]);
    let again = report(&w.run(&args));
    assert_eq!(
        (&again["added"], &again["locations"]),
        (&json!([]), &json!([]))
    );
}

// Round two (e2e-provider): an example added that fails its schema is
// warned about when it is added, and written all the same (R3).
#[test]
fn example_add_warns_about_an_example_that_fails_its_schema() {
    let w = Work::new();
    let out = w.run(&[
        "operation",
        "example",
        "add",
        "tasks.obi.json",
        "bad",
        "--operation",
        "createTask",
        "--input",
        r#"{"name":"x"}"#,
        "--yes",
    ]);
    status(&out, 0);
    assert_eq!(
        stderr(&out),
        "added example bad to createTask\nwarning: example bad of createTask: the edit added its input value, which fails the input schema\n  tasks.obi.json:23:27: required: \"title\" is missing (at /)\n"
    );
    assert!(w.read("tasks.obi.json").contains("\"bad\""));
    // The problem reads as ob validate --examples gives it for the same
    // example, located in the document the edit wrote (round five follow-up).
    let examples = w.run(&["validate", "tasks.obi.json", "--examples"]);
    status(&examples, 1);
    assert!(
        stdout(&examples).contains(
            "  example bad, input      fails\n                          tasks.obi.json:23:27: required: \"title\" is missing (at /)\n"
        ),
        "{}",
        stdout(&examples)
    );
}

// Round four (e2e3-provider C2): every edit prints its summary, then its
// warnings, then its next step (STYLE S2).
#[test]
fn an_edit_prints_its_summary_then_its_warnings_then_its_next_step() {
    let w = Work::new();
    let out = w.run(&[
        "operation",
        "add",
        "tasks.obi.json",
        "draftTask",
        "--input",
        r#"{"type":"string"}"#,
        "--examples",
        r#"{"e":{"input":1}}"#,
    ]);
    status(&out, 0);
    assert_eq!(
        stderr(&out),
        "added operation draftTask\n\
         warning: example e of draftTask: the edit added its input value, which fails the input schema\n  \
         tasks.obi.json:61:37: type: 1 is not a string (at /)\n\
         hint: realize it: ob binding add tasks.obi.json <binding-key> --operation draftTask --source <source-key> --data <data>\n\
         hint: or consume it: ob dependency add tasks.obi.json <dependency-key> --operation draftTask\n"
    );
}

// Round two (e2e-ci): an edit never replaces a file its owner made
// read-only; the rename that publishes an edit would ignore the mode.
#[cfg(unix)]
#[test]
fn an_edit_refuses_to_replace_a_read_only_file() {
    use std::os::unix::fs::PermissionsExt;
    let w = Work::new();
    let file = w.path().join("tasks.obi.json");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
    if fs::OpenOptions::new().write(true).open(&file).is_ok() {
        // A superuser may write any file; there is nothing to refuse.
        return;
    }
    for args in [
        vec!["operation", "add", "tasks.obi.json", "archiveTask", "--yes"],
        vec!["schema", "rename", "tasks.obi.json", "Problem", "Error"],
        vec!["merge", "tasks.obi.json", "acme.obi.json"],
        vec![
            "patch",
            "tasks.obi.json",
            r#"[{"op":"replace","path":"/version","value":"1.5.0"}]"#,
        ],
    ] {
        w.write(
            "acme.obi.json",
            r#"{"openbindings":"0.2.0","operations":{"acme.ping":{}}}"#,
        );
        let out = w.run(&args);
        status(&out, 2);
        assert_eq!(
            stderr(&out),
            "error: cannot write tasks.obi.json: it is read-only\n",
            "{args:?}"
        );
        assert_eq!(w.read("tasks.obi.json"), SAMPLE, "{args:?}");
    }
    let mode = fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o444);
}

// Round two (STYLE S9, e2e-provider and e2e-consumer): show views print a
// JSON value one way. Up to 100 characters it stays compact on its row, as
// the draft's J3 rows; a longer one is laid out as ob fmt lays it out, each
// further line under the value column, as schema show prints a schema.
#[test]
fn show_views_print_a_long_json_value_under_its_column() {
    let w = Work::new();
    let out = w.run(&["operation", "show", "tasks.obi.json", "notifications.send"]);
    status(&out, 0);
    assert!(stdout(&out).contains(
        "Input schema      {\n                    \"type\": \"object\",\n                    \"properties\": {\n                      \"to\": { \"type\": \"string\" },\n                      \"message\": { \"type\": \"string\" }\n                    },\n                    \"required\": [\"to\", \"message\"]\n                  }\nOutput schema     {\"type\":\"object\",\"maxProperties\":0}\n"
    ), "{}", stdout(&out));
    let long = r#"{"tool":"create_task","note":"a description long enough to pass one hundred characters in all of its row"}"#;
    w.run(&[
        "binding",
        "add",
        "tasks.obi.json",
        "createTask.mcp2",
        "--operation",
        "createTask",
        "--source",
        "mcpServer",
        "--data",
        long,
    ]);
    let out = w.run(&["binding", "show", "tasks.obi.json", "createTask.mcp2"]);
    status(&out, 0);
    assert_eq!(
        stdout(&out),
        "createTask.mcp2\n\nOperation   createTask\nSource      mcpServer (example.mcp@1)\nData        {\n              \"tool\": \"create_task\",\n              \"note\": \"a description long enough to pass one hundred characters in all of its row\"\n            }\n"
    );
}

// Round two (e2e-newcomer): rename --keep-alias gives an operation with no
// aliases the array where ob fmt puts it, so the document stays formatted.
#[test]
fn keep_alias_writes_a_new_aliases_array_in_field_order() {
    let w = Work::new();
    let out = w.run(&[
        "operation",
        "rename",
        "tasks.obi.json",
        "completeTask",
        "finishTask",
        "--keep-alias",
    ]);
    status(&out, 0);
    assert!(w.read("tasks.obi.json").contains(
        "\"finishTask\": {\n      \"description\": \"Mark a task done.\",\n      \"aliases\": [\"completeTask\"],\n      \"input\": {"
    ));
    let out = w.run(&["fmt", "--check", "tasks.obi.json"]);
    status(&out, 0);
}

// Round two (STYLE S4): an edit given a URL says so in one sentence, with
// the syntax hint, in every edit command.
#[test]
fn every_edit_refuses_a_url_in_one_sentence() {
    let w = Work::new();
    for (args, command) in [
        (
            vec!["operation", "add", "https://example.invalid/a", "k"],
            "ob operation add",
        ),
        (
            vec!["operation", "remove", "https://example.invalid/a", "k"],
            "ob operation remove",
        ),
        (
            vec!["schema", "rename", "https://example.invalid/a", "A", "B"],
            "ob schema rename",
        ),
        (
            vec!["schema", "bundle", "https://example.invalid/a"],
            "ob schema bundle",
        ),
        (vec!["patch", "https://example.invalid/a", "[]"], "ob patch"),
    ] {
        let out = w.run(&args);
        status(&out, 2);
        assert_eq!(
            stderr(&out),
            format!(
                "error: the document to change must be a path or -\nhint: {command} --help shows the syntax\n"
            ),
            "{args:?}"
        );
    }
}

// Round two (STYLE S9): source show prints embedded data as every show view
// prints a JSON value, not as one long line (e2e-newcomer, e2e-consumer).
#[test]
fn source_show_prints_long_data_under_its_column() {
    let w = Work::new();
    let data = r#"{"artifact":{"openapi":"3.1.0","info":{"title":"Task Manager API","version":"1.4.0"},"paths":{"/tasks":{}}}}"#;
    let doc = SAMPLE.replace(
        r#""data": { "url": "https://api.example.com/mcp" }"#,
        &format!(r#""data": {data}"#),
    );
    w.write("embedded.obi.json", &doc);
    let out = w.run(&["source", "show", "embedded.obi.json", "mcpServer"]);
    status(&out, 0);
    assert!(stdout(&out).contains(
        "Data       {\n             \"artifact\": {\n               \"openapi\": \"3.1.0\",\n               \"info\": { \"title\": \"Task Manager API\", \"version\": \"1.4.0\" },\n               \"paths\": { \"/tasks\": {} }\n             }\n           }\n"
    ), "{}", stdout(&out));
}

// Round three (e2e2-ci, e2e2-consumer): every name that identifies nothing
// answers alike. A close name gets a suggestion; one close to nothing lists
// what there is, as ob invoke lists operations, or, past twenty keys, names
// the command that lists them.
#[test]
fn an_unknown_name_suggests_a_close_one_or_lists_what_there_is() {
    let w = Work::new();
    for (args, wanted) in [
        (
            vec!["binding", "show", "tasks.obi.json", "nope"],
            "error: no binding named \"nope\" in tasks.obi.json; it has 4 bindings\n  createTask.http\n  createTask.mcp\n  listTasks.http\n  completeTask.http\n",
        ),
        (
            vec!["binding", "show", "tasks.obi.json", "listTasks.htp"],
            "error: no binding named \"listTasks.htp\" in tasks.obi.json\nhint: did you mean listTasks.http?\n",
        ),
        (
            vec!["dependency", "show", "tasks.obi.json", "zzz"],
            "error: no dependency named \"zzz\" in tasks.obi.json; it has 1 dependency\n  assigneeNotifier\n",
        ),
        (
            vec!["operation", "show", "tasks.obi.json", "zzzz"],
            "error: no operation named \"zzzz\" in tasks.obi.json; it has 4 operations\n  createTask\n  listTasks\n  completeTask\n  notifications.send\n",
        ),
        (
            vec!["operation", "rename", "tasks.obi.json", "zzzz", "y"],
            "error: no operation named \"zzzz\" in tasks.obi.json; it has 4 operations\n  createTask\n  listTasks\n  completeTask\n  notifications.send\n",
        ),
        (
            vec![
                "operation",
                "show",
                "tasks.obi.json",
                "createTask",
                "--example",
                "zzzz",
            ],
            "error: createTask has no example named \"zzzz\"; it has 1 example\n  basic\n",
        ),
        // Round five (e2e4-dogfood F8, e2e4-newcomer C-c): a qualified key
        // typed by its last dotted segment, where one key alone ends so;
        // a transposed pair of letters is one edit; and the fallback says
        // what its list is, as J23 heads the bindings it lists.
        (
            vec!["operation", "show", "tasks.obi.json", "send"],
            "error: no operation named \"send\" in tasks.obi.json\nhint: did you mean notifications.send?\n",
        ),
        (
            vec![
                "operation",
                "show",
                "tasks.obi.json",
                "createTask",
                "--example",
                "bsaic",
            ],
            "error: createTask has no example named \"bsaic\"\nhint: did you mean basic?\n",
        ),
        (
            vec!["source", "show", "tasks.obi.json", "zzz"],
            "error: no source named \"zzz\" in tasks.obi.json; it has 2 sources\n  httpApi\n  mcpServer\n",
        ),
        (
            vec!["schema", "show", "tasks.obi.json", "Zzzzz"],
            "error: no schema named \"Zzzzz\" in tasks.obi.json; it has 2 schemas\n  Task\n  Problem\n",
        ),
    ] {
        let out = w.run(&args);
        status(&out, 2);
        assert_eq!(stderr(&out), wanted, "{args:?}");
    }
    let many: serde_json::Map<String, Value> =
        (0..21).map(|i| (format!("op{i}"), json!({}))).collect();
    w.write(
        "many.obi.json",
        &json!({"openbindings":"0.2.0","operations":many}).to_string(),
    );
    let out = w.run(&["operation", "show", "many.obi.json", "zzzzzz"]);
    status(&out, 2);
    assert_eq!(
        stderr(&out),
        "error: no operation named \"zzzzzz\" in many.obi.json; it has 21 operations\nhint: ob operation list many.obi.json lists them\n"
    );
}

// Round four (e2e3-dogfood F10, e2e3-contracts C10): edits follow the
// document's own container layout where it is uniform. Here every object
// and array ob fmt would put on one line is expanded, so what operation
// add, rename --keep-alias and binding add write is expanded too.
#[test]
fn edits_expand_containers_where_the_document_expands_every_one() {
    let w = Work::new();
    let doc = "{\n    \"openbindings\": \"0.2.0\",\n    \"operations\": {\n        \"a\": {\n            \"input\": {\n                \"type\": \"object\",\n                \"required\": [\n                    \"x\"\n                ]\n            }\n        }\n    },\n    \"sources\": {\n        \"s\": {\n            \"kind\": \"x@1\"\n        }\n    }\n}\n";
    w.write("doc.json", doc);
    status(
        &w.run(&[
            "operation",
            "add",
            "doc.json",
            "b",
            "--input",
            r#"{"type":"object","required":["y"]}"#,
        ]),
        0,
    );
    status(
        &w.run(&["operation", "rename", "doc.json", "a", "c", "--keep-alias"]),
        0,
    );
    status(
        &w.run(&[
            "binding",
            "add",
            "doc.json",
            "c.s",
            "--operation",
            "c",
            "--source",
            "s",
            "--data",
            r#"{"tool":"t"}"#,
        ]),
        0,
    );
    assert_eq!(
        w.read("doc.json"),
        "{\n    \"openbindings\": \"0.2.0\",\n    \"operations\": {\n        \"c\": {\n            \"aliases\": [\n                \"a\"\n            ],\n            \"input\": {\n                \"type\": \"object\",\n                \"required\": [\n                    \"x\"\n                ]\n            }\n        },\n        \"b\": {\n            \"input\": {\n                \"type\": \"object\",\n                \"required\": [\n                    \"y\"\n                ]\n            }\n        }\n    },\n    \"sources\": {\n        \"s\": {\n            \"kind\": \"x@1\"\n        }\n    },\n    \"bindings\": {\n        \"c.s\": {\n            \"operation\": \"c\",\n            \"source\": \"s\",\n            \"data\": {\n                \"tool\": \"t\"\n            }\n        }\n    }\n}\n"
    );
    // Objects and arrays are judged apart: a document that puts its arrays
    // on one line keeps new arrays on one line; one container on one line
    // where ob fmt puts it there leaves the kind to ob's layout.
    let mixed = "{\n    \"openbindings\": \"0.2.0\",\n    \"operations\": {\n        \"a\": {\n            \"input\": {\n                \"type\": \"object\",\n                \"required\": [\"x\"]\n            }\n        }\n    }\n}\n";
    w.write("mixed.json", mixed);
    status(
        &w.run(&[
            "operation",
            "add",
            "mixed.json",
            "b",
            "--input",
            r#"{"type":"object","required":["y"]}"#,
        ]),
        0,
    );
    assert!(
        w.read("mixed.json").ends_with(
            "        \"b\": {\n            \"input\": {\n                \"type\": \"object\",\n                \"required\": [\"y\"]\n            }\n        }\n    }\n}\n"
        ),
        "{}",
        w.read("mixed.json")
    );
    let compact = "{\n    \"openbindings\": \"0.2.0\",\n    \"operations\": {\n        \"a\": { \"input\": { \"type\": \"object\" } }\n    }\n}\n";
    w.write("compact.json", compact);
    status(
        &w.run(&[
            "operation",
            "add",
            "compact.json",
            "b",
            "--input",
            r#"{"type":"object","required":["y"]}"#,
        ]),
        0,
    );
    assert!(
        w.read("compact.json")
            .contains("\"b\": { \"input\": { \"type\": \"object\", \"required\": [\"y\"] } }"),
        "{}",
        w.read("compact.json")
    );
}
