//! Source CLI sessions with test-only SDK role implementations.
use crate::{command_id, commands, sources, syntax};
#[path = "kinds.rs"]
mod kinds;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::TempDir;

const SAMPLE: &str = include_str!("../fixtures/validate/tasks.obi.json");
const DRAFT: &str = include_str!("../fixtures/validate/draft.obi.json");
const EMPTY: &str = "{\n  \"openbindings\": \"0.2.0\",\n  \"operations\": {}\n}\n";

#[test]
fn fixture_cli() {
    let Some(args) = std::env::var_os("OB_SOURCE_FIXTURE_ARGS") else {
        return;
    };
    let argv: Vec<String> = serde_json::from_str(args.to_str().unwrap()).unwrap();
    let root = commands::root();
    let parsed = root
        .clone()
        .try_get_matches_from(argv)
        .unwrap_or_else(|e| e.exit());
    let family = parsed.subcommand_matches("source").unwrap();
    let (sub, m) = family.subcommand().unwrap();
    let id = command_id::CommandId::from_path(&format!("ob source {sub}")).unwrap();
    let command = root
        .find_subcommand("source")
        .unwrap()
        .find_subcommand(sub)
        .unwrap();
    if let Err(e) = syntax::validate(id, m, command) {
        // As ob prints it, with the hint that follows.
        let status = crate::usage_error(syntax::refusal(&format!("ob source {sub}"), e)).unwrap();
        std::process::exit(i32::from(status));
    }
    assert!(sources::handles(id));
    let mut output = sources::Output::default();
    let status = sources::execute(id, m, &|_| Ok(kinds::registry()), &mut output);
    output
        .emit(&mut std::io::stdout().lock(), &mut std::io::stderr().lock())
        .unwrap();
    std::process::exit(status.code() as i32)
}

struct Session {
    dir: TempDir,
}
struct Reply {
    stdout: String,
    stderr: String,
    code: i32,
}
impl Reply {
    fn code(self, n: i32) -> Self {
        assert_eq!(
            self.code, n,
            "stdout={}\nstderr={}",
            self.stdout, self.stderr
        );
        self
    }
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|e| panic!("{e}: {}", self.stdout))
    }
}
impl Session {
    fn new() -> Self {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/source-tests");
        fs::create_dir_all(&dir).unwrap();
        Self {
            dir: tempfile::tempdir_in(dir).unwrap(),
        }
    }
    fn path(&self, file: &str) -> PathBuf {
        self.dir.path().join(file)
    }
    fn put(&self, file: &str, data: &str) {
        fs::write(self.path(file), data).unwrap();
    }
    fn text(&self, file: &str) -> String {
        fs::read_to_string(self.path(file)).unwrap()
    }
    fn doc(&self) -> Value {
        serde_json::from_str(&self.text("doc")).unwrap()
    }
    fn cmd(&self, args: &[&str]) -> Reply {
        self.stdin(args, "")
    }
    fn stdin(&self, args: &[&str], input: &str) -> Reply {
        let argv: Vec<_> = ["ob", "source"]
            .into_iter()
            .chain(args.iter().copied())
            .collect();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "source_cases::fixture_cli",
                "--nocapture",
                "--quiet",
            ])
            .env(
                "OB_SOURCE_FIXTURE_ARGS",
                serde_json::to_string(&argv).unwrap(),
            )
            .env("OB_CONFIG_DIR", self.path("config"))
            .current_dir(self.dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let raw = String::from_utf8(output.stdout).unwrap();
        Reply {
            stdout: raw
                .strip_prefix("\nrunning 1 test\n")
                .unwrap_or(&raw)
                .into(),
            stderr: String::from_utf8(output.stderr).unwrap(),
            code: output.status.code().unwrap_or(-1),
        }
    }
    fn put_result(&self, report: Value, additions: Value) {
        let doc = json!({"openbindings":"0.2.0","operations":{"op":{}},"sources":{"s":{"kind":"test@1","data":{"result":{"report":report,"additions":additions}}}},"bindings":{"b":{"source":"s","operation":"op"}}});
        self.put("doc", &doc.to_string());
    }
    /// Standard output and standard error in the one order a terminal shows.
    fn merged(&self, args: &[&str]) -> String {
        let argv: Vec<_> = ["ob", "source"]
            .into_iter()
            .chain(args.iter().copied())
            .collect();
        let file = fs::File::create(self.path("merged")).unwrap();
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "source_cases::fixture_cli",
                "--nocapture",
                "--quiet",
            ])
            .env(
                "OB_SOURCE_FIXTURE_ARGS",
                serde_json::to_string(&argv).unwrap(),
            )
            .env("OB_CONFIG_DIR", self.path("config"))
            .current_dir(self.dir.path())
            .stdin(Stdio::null())
            .stdout(file.try_clone().unwrap())
            .stderr(file)
            .status()
            .unwrap();
        let raw = self.text("merged");
        raw.strip_prefix("\nrunning 1 test\n")
            .unwrap_or(&raw)
            .into()
    }
}
/// The bytes ob fmt writes for a document.
fn formatted(text: &str) -> String {
    let doc = openbindings::Document::parse(text).unwrap();
    crate::documents::format(&doc).unwrap()
}
#[test]
fn j3_show_and_exact_source() {
    let s = Session::new();
    s.put("tasks.obi.json", SAMPLE);
    let r = s.cmd(&["show", "tasks.obi.json", "httpApi"]).code(0);
    assert_eq!(
        r.stdout,
        "httpApi\nTask Manager API 1.4.0\n\nKind       example.openapi@1\nData       {\"origin\":\"https://api.example.com/openapi.json\"}\nBindings   createTask.http, listTasks.http, completeTask.http\n"
    );
    let r = s
        .cmd(&["show", "tasks.obi.json", "httpApi", "-F", "json"])
        .code(0);
    assert_eq!(
        r.stdout,
        "{\n  \"kind\": \"example.openapi@1\",\n  \"data\": { \"origin\": \"https://api.example.com/openapi.json\" },\n  \"description\": \"Task Manager API 1.4.0\"\n}\n"
    );
    // J3's transcript does not state the description. For that input it is absent.
    s.put(
        "tasks.obi.json",
        &SAMPLE.replace(",\n      \"description\": \"Task Manager API 1.4.0\"", ""),
    );
    assert_eq!(
        s.cmd(&["show", "tasks.obi.json", "httpApi"]).code(0).stdout,
        "httpApi\n\nKind       example.openapi@1\nData       {\"origin\":\"https://api.example.com/openapi.json\"}\nBindings   createTask.http, listTasks.http, completeTask.http\n"
    );
}
#[test]
fn j5_unreadable_source() {
    let s = Session::new();
    s.put("draft.obi.json", DRAFT);
    let r = s.cmd(&["list", "draft.obi.json", "-F", "json"]).code(0);
    assert_eq!(
        r.stderr,
        "warning: draft.obi.json is non-conformant (OBI-02, OBI-06, OBI-12); ob validate draft.obi.json lists the findings\n"
    );
    assert_eq!(
        r.json()["sources"][0],
        json!({"key":"httpApi","unreadable":true,"location":{"pointer":"/sources/httpApi","line":23,"column":16,"offset":539}})
    );
}
// The kind's class, and beside it what ob compat says of the operation after
// the proposal against before it: an open input that gains a typed property
// refuses a value the old one accepted (e2e2-provider: show both scales).
const STALE_CREATE: &str = "  stale       bindings/createTask.http: the operation's input gained the optional property dueDate  (proposal, non-breaking; compat: incompatible with the current createTask; createTask is also realized by createTask.mcp)\n";
const STALE_COMPLETE: &str = "  stale       bindings/completeTask.http: target moved to POST /tasks/{id}/done  (proposal, non-breaking)\n";
#[test]
fn j11_check_drift() {
    let s = Session::new();
    s.put("tasks.obi.json", SAMPLE);
    // The report is on standard error in every mode, as an edit's summary
    // is, closed by one line that counts what the check found; each next
    // step is its own hint with its whole command (e2e2: one shape, one
    // stream, one wording).
    let r = s.cmd(&["pull", "tasks.obi.json", "--check"]).code(1);
    assert_eq!(r.stdout, "");
    assert_eq!(
        r.stderr,
        format!(
            "httpApi     example.openapi@1   read in full\n{STALE_CREATE}{STALE_COMPLETE}  current     bindings/listTasks.http\n  would add   operations/deleteTask, bindings/deleteTask.httpApi\nmcpServer   example.mcp@1   skipped: this ob does not support example.mcp@1 for pull\nfound 2 stale entries; a pull would add 1 operation and 1 binding; 1 source skipped\nhint: ob source pull tasks.obi.json httpApi applies the additions\nhint: ob source pull tasks.obi.json httpApi --apply applies every proposal, --apply=<entry> the named ones\n"
        )
    );
    let r = s
        .cmd(&["pull", "tasks.obi.json", "httpApi", "--check", "-F", "json"])
        .code(1);
    let j = r.json();
    assert!(j.get("patch").is_none());
    assert_eq!(j["applied"], false);
    let stale: Vec<_> = j["sources"][0]["report"]["existing"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["status"] == "stale")
        .map(|e| json!({"binding":e["binding"],"change":e["change"]}))
        .collect();
    assert_eq!(
        json!({"source":j["sources"][0]["source"],"stale":stale}),
        json!({"source":"httpApi","stale":[{"binding":"createTask.http","change":"non-breaking"},{"binding":"completeTask.http","change":"non-breaking"}]})
    );
    // ob compat's verdict on each operation a proposal changes, beside the
    // kind's class, for a policy to read.
    assert_eq!(
        j["sources"][0]["compatibility"],
        json!([{"entry":"bindings/createTask.http","operation":"createTask","checkedAs":["realized"],"verdict":"incompatible"}])
    );
    assert_eq!(s.text("tasks.obi.json"), SAMPLE);
}
#[test]
fn j13_check_embed_pull_exclusions_and_second_source() {
    let s = Session::new();
    let file = "tasks-new.obi.json";
    s.put(file, EMPTY);
    let r = s
        .stdin(
            &[
                "add",
                file,
                "httpApi",
                "--kind",
                "example.openapi@1",
                "--data",
                "-",
            ],
            r#"{"artifact":{}}"#,
        )
        .code(0);
    // An add that leaves the document something to do names it: one hint
    // (the next-step policy every add follows).
    assert_eq!(
        r.stderr,
        "added source httpApi (example.openapi@1, Task Manager API 1.4.0, 12 KB)\nhint: ob source pull tasks-new.obi.json httpApi pulls in what it offers\n"
    );
    // A first pull has the one shape every pull has: the source, each entry
    // it wrote, and a summary that counts them (e2e2-provider, e2e2-consumer).
    let r = s.cmd(&["pull", file, "httpApi"]).code(0);
    assert_eq!(
        r.stderr,
        "httpApi   example.openapi@1   read in full\n  added       operations/createTask, bindings/createTask.httpApi\n  added       operations/listTasks, bindings/listTasks.httpApi\n  added       operations/completeTask, bindings/completeTask.httpApi\n  added       operations/deleteTask, bindings/deleteTask.httpApi\n  added       schemas/Problem, schemas/Task\nadded 4 operations, 2 schemas and 4 bindings\nwarning: httpApi: excluded: Webhooks are not callable targets. (example.openapi@1 section 3)\n"
    );
    let j = s
        .cmd(&["pull", file, "httpApi", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(j["change"], "no-change");
    let r = &j["sources"][0]["report"];
    assert_eq!(
        json!({"exhaustive":r["exhaustive"],"omitted":r["omitted"]}),
        json!({"exhaustive":true,"omitted":[{"status":"excluded","reasonCode":"example.openapi.webhooks","message":"Webhooks are not callable targets.","rule":"example.openapi@1 section 3","details":{"webhook":"taskCompleted"}}]})
    );
    let r = s
        .cmd(&[
            "add",
            file,
            "adminApi",
            "--kind",
            "example.openapi@1",
            "--data",
            r#"{"fetch":"https://api.example.com/admin/openapi.json"}"#,
        ])
        .code(0);
    assert_eq!(
        r.stderr,
        "added source adminApi (example.openapi@1, Task Manager Admin API 2.0.0, 9 KB)\nhint: ob source pull tasks-new.obi.json adminApi pulls in what it offers\n"
    );
    assert_eq!(
        s.cmd(&["pull", file, "adminApi"]).code(0).stderr,
        "adminApi   example.openapi@1   read in full\n  added       operations/auditTasks, bindings/auditTasks.adminApi\n  added       operations/exportTasks, bindings/exportTasks.adminApi\n  added       schemas/Audit\nadded 2 operations, 1 schema and 2 bindings\n"
    );
    let r = s
        .cmd(&[
            "add",
            file,
            "mcpServer",
            "--kind",
            "example.mcp@1",
            "--data",
            r#"{"url":"https://api.example.com/mcp"}"#,
        ])
        .code(3);
    // J13 refuses: adding a source needs its kind's check. The refusal says
    // so in plain words and its hint gives the route that needs no check
    // (e2e3-ci F10, e2e3-newcomer F2), a patch with the entry as given.
    assert_eq!(
        r.stderr,
        "error: this ob supports example.mcp@1 only for invoke, but adding a source needs the kind's check; nothing was written\nhint: write the source in your editor and run ob validate, or add it with ob patch:\n    ob patch tasks-new.obi.json '[{\"op\":\"add\",\"path\":\"/sources/mcpServer\",\"value\":{\"kind\":\"example.mcp@1\",\"data\":{\"url\":\"https://api.example.com/mcp\"}}}]'\n"
    );
    // Without --data, and in a document with no sources, the patch adds the
    // map, with a placeholder for the data.
    let r = s
        .stdin(&["add", "-", "mcpServer", "--kind", "example.mcp@1"], EMPTY)
        .code(3);
    assert!(
        r.stderr.ends_with("\n    ob patch <obi> '[{\"op\":\"add\",\"path\":\"/sources\",\"value\":{\"mcpServer\":{\"kind\":\"example.mcp@1\",\"data\":<data>}}}]'\n"),
        "{}",
        r.stderr
    );
}
#[test]
fn j16_partial_apply_all_and_repull() {
    let s = Session::new();
    let file = "tasks.obi.json";
    s.put(file, SAMPLE);
    // J16's transcript prints "Task Manager API 1.5.0", which no pull result
    // carries: for a live origin, the stored description (1.4.0) is stale, so
    // the header names only how the source was read. The header, rows and
    // closing line are the shape every mode prints (e2e2: one shape); the
    // closing line counts what was added apart from what was applied, and
    // each hint carries its whole command.
    let header = "httpApi   example.openapi@1   read in full\n";
    let apply = "hint: ob source pull tasks.obi.json httpApi --apply applies every proposal, --apply=<entry> the named ones\n";
    assert_eq!(
        s.cmd(&["pull", file, "httpApi"]).code(0).stderr,
        format!(
            "{header}{STALE_CREATE}{STALE_COMPLETE}  current     bindings/listTasks.http\n  added       operations/deleteTask, bindings/deleteTask.httpApi\nadded 1 operation and 1 binding; 2 proposals left as they are\n{apply}"
        )
    );
    // An applied row says what it changed, as its proposal row did.
    assert_eq!(
        s.cmd(&[
            "pull",
            file,
            "httpApi",
            "--apply=bindings/completeTask.http"
        ])
        .code(0)
        .stderr,
        format!(
            "{header}  applied     bindings/completeTask.http: target moved to POST /tasks/{{id}}/done  (non-breaking)\n{STALE_CREATE}  current     bindings/listTasks.http\n  current     bindings/deleteTask.httpApi\napplied 1 proposal; 1 proposal left as it is\n{apply}"
        )
    );
    let doc: Value = serde_json::from_str(&s.text(file)).unwrap();
    assert_eq!(
        doc["bindings"]["completeTask.http"],
        json!({"operation":"completeTask","source":"httpApi","data":{"target":"#/paths/~1tasks~1{id}~1done/post"},"idempotent":true})
    );
    let current = "  current     bindings/createTask.http\n  current     bindings/listTasks.http\n  current     bindings/completeTask.http\n  current     bindings/deleteTask.httpApi\n";
    assert_eq!(
        s.cmd(&["pull", file, "httpApi", "--apply"]).code(0).stderr,
        format!(
            "{header}  applied     bindings/createTask.http: the operation's input gained the optional property dueDate  (non-breaking; compat: incompatible with the current createTask)\n{}applied 1 proposal\nwarning: the proposal for bindings/createTask.http changed createTask's input, which createTask.mcp also realizes; check that it still does\n",
            current.replacen("  current     bindings/createTask.http\n", "", 1)
        )
    );
    let current = format!("{header}{current}no change\n");
    let before = s.text(file);
    assert_eq!(s.cmd(&["pull", file, "httpApi"]).code(0).stderr, current);
    assert_eq!(s.text(file), before);
    // J16's other seats perform the manual rebind and cascade. Supply that snapshot.
    let mut manual: Value = serde_json::from_str(&before).unwrap();
    manual["operations"]["acme.tasks.deleteTask"] = manual["operations"]
        .as_object_mut()
        .unwrap()
        .remove("deleteTask")
        .unwrap();
    manual["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("deleteTask.httpApi");
    manual["bindings"]["acme.tasks.deleteTask.http"] = json!({"operation":"acme.tasks.deleteTask","source":"httpApi","data":{"target":"#/paths/~1tasks~1{id}/delete"},"idempotent":true});
    s.put(file, &manual.to_string());
    // The DELETE target is current through the binding written by hand.
    assert_eq!(
        s.cmd(&["pull", file, "httpApi"]).code(0).stderr,
        current.replace("deleteTask.httpApi", "acme.tasks.deleteTask.http")
    );
}
#[test]
fn j27_source_support() {
    let s = Session::new();
    s.put("tasks.obi.json", SAMPLE);
    assert_eq!(
        s.cmd(&["list", "tasks.obi.json"]).code(0).stdout,
        "KEY         KIND                DESCRIPTION               BINDINGS   SUPPORTED FOR\nhttpApi     example.openapi@1   Task Manager API 1.4.0    3          check, pull, invoke\nmcpServer   example.mcp@1       Task Manager MCP server   1          invoke\n"
    );
    let j = s
        .cmd(&["list", "tasks.obi.json", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(
        j["sources"][1]["supports"][openbindings_invocation::INVOKE_BINDING]["provider"],
        "d_91c2"
    );
}

#[test]
fn rename_and_remove_only_defined_references() {
    let s = Session::new();
    let original = r#"{
  "openbindings": "0.2.0",
  "operations": {"op":{}},
  "sources": {
    "old" : {"kind":"unknown","data":{"n":1.230000000000000000e+300,"source":"old"}},
    "other": {"kind":"other"}
  },
  "bindings":{"one":{"operation":"op","source":"old","data":{"source":"old"}}}
}
"#;
    s.put("doc", original);
    let r = s
        .cmd(&["rename", "doc", "old", "new", "--dry-run", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(r["applied"], false);
    // Locations, as every part edit reports them (STYLE S12).
    assert_eq!(
        r["updated"],
        json!([{"pointer":"/bindings/one/source","line":8,"column":48,"offset":239}])
    );
    assert_eq!(r["renamed"], json!(["old", "new"]));
    assert_eq!(
        r["patch"],
        json!([{"op":"move","from":"/sources/old","path":"/sources/new"},{"op":"replace","path":"/bindings/one/source","value":"new"}])
    );
    assert_eq!(s.text("doc"), original);
    s.cmd(&["rename", "doc", "old", "other"]).code(3);
    s.cmd(&["rename", "doc", "old", "bad/key"]).code(3);
    s.cmd(&["rename", "doc", "old", "old"]).code(0);
    assert_eq!(s.text("doc"), original);
    let r = s.cmd(&["rename", "doc", "old", "new"]).code(0);
    assert!(r.stdout.is_empty());
    assert_eq!(
        s.text("doc"),
        original
            .replacen("\"old\" :", "\"new\" :", 1)
            .replace("\"op\",\"source\":\"old\"", "\"op\",\"source\":\"new\"")
    );
    let r = s.cmd(&["remove", "doc", "new"]).code(3);
    assert!(r.stderr.contains("one"));
    assert!(s.doc()["sources"].get("new").is_some());
    let dry = s
        .cmd(&["remove", "doc", "new", "--cascade", "--dry-run"])
        .code(0);
    assert!(dry.stdout.starts_with("--- doc\n+++ doc\n@@"));
    let j = s
        .cmd(&["remove", "doc", "new", "--cascade", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(j["cascaded"][0]["pointer"], "/bindings/one");
    assert_eq!(j["cascaded"][0]["line"], 8);
    assert_eq!(j["removed"], json!(["new"]));
    assert_eq!(j["applied"], true);
    assert!(s.doc()["operations"]["op"].is_object());
    assert_eq!(s.doc()["bindings"], json!({}));
}
#[test]
fn draft_shape_version_and_name_failures() {
    let s = Session::new();
    for raw in [
        "{}{}",
        "[]",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"a":{},"a":{}}}"#,
        r#"{"title":"\ud800"}"#,
    ] {
        let r = s.stdin(&["list", "-"], raw).code(2);
        // Standard input cannot be read twice: the hint names its placeholder.
        assert!(r.stderr.contains("ob validate <obi> lists the findings"));
    }
    s.stdin(&["list", "-"], r#"{"openbindings":"0.3.0"}"#)
        .code(3);
    let raw = r#"{"openbindings":"0.2.0","operations":{},"sources":42}"#;
    let r = s.stdin(&["list", "-", "-F", "json"], raw).code(0);
    assert_eq!(r.json()["sources"]["unreadable"], true);
    assert_eq!(r.json()["sources"]["location"]["pointer"], "/sources");
    s.put("doc", DRAFT);
    s.cmd(&["pull", "doc", "--check"]).code(3);
    s.put("doc", SAMPLE);
    let r = s.cmd(&["show", "doc", "httpAip"]).code(2);
    assert!(r.stderr.contains("httpApi"));
    let r = s.cmd(&["show", "doc", "bad\nkey"]).code(2);
    assert!(r.stderr.contains(r"bad\nkey"));
    s.cmd(&["rename", "https://user:secret@host/", "x", "y"])
        .code(2);
    let r = s.cmd(&["list", "https://user:secret@host/"]).code(2);
    assert!(!r.stderr.contains("secret"));
}
#[test]
fn grammar_stdin_and_filters() {
    let s = Session::new();
    let r = s.stdin(&["pull", "-", "--check"], EMPTY).code(0);
    assert_eq!(
        (r.stdout.as_str(), r.stderr.as_str()),
        ("", "no sources to pull\n")
    );

    for args in [
        vec!["pull", "doc", "--add", "b"],
        vec!["pull", "doc", "s", "t", "--add", "b"],
        vec!["pull", "doc", "s", "--check", "--add", "b"],
        vec!["pull", "doc", "--check", "--apply"],
        vec!["pull", "doc", "--check", "--dry-run"],
        vec!["pull", "doc", "--check", "--prune"],
        vec!["pull", "doc", "--apply", "--apply=schemas/S"],
        vec!["pull", "-", "-F", "json"],
        vec!["pull", "-", "--context", "-"],
        vec!["add", "-", "s", "--data", "-"],
        vec!["add", "doc", "s", "--context", "{\"token\":\"secret-val\"}"],
    ] {
        let r = s.cmd(&args).code(2);
        assert!(!r.stderr.contains("secret-val"));
    }
    let check = s
        .stdin(&["pull", "-", "--check", "-F", "json"], EMPTY)
        .code(0);
    assert_eq!(check.json()["sources"], json!([]));
    let filter = s
        .stdin(&["add", "-", "s", "--kind", "empty@1"], EMPTY)
        .code(0);
    assert_eq!(
        serde_json::from_str::<Value>(&filter.stdout).unwrap()["sources"]["s"],
        json!({"kind":"empty@1"})
    );
    let dry = s
        .stdin(
            &[
                "add",
                "-",
                "s",
                "--kind",
                "empty@1",
                "-F",
                "json",
                "--dry-run",
            ],
            EMPTY,
        )
        .code(0);
    assert_eq!(dry.json()["added"], json!(["s"]));
    assert_eq!(dry.json()["applied"], false);
}
#[test]
fn add_checked_data_confirmation_and_precision() {
    let s = Session::new();
    s.put("doc", EMPTY);
    s.cmd(&["add", "doc", "s"]).code(2);
    s.cmd(&["add", "doc", "s", "--kind", "test@1"]).code(2);
    s.cmd(&["add", "doc", "s", "--kind", "empty@1", "--data", "null"])
        .code(2);
    let r = s
        .cmd(&[
            "add",
            "doc",
            "s",
            "--kind",
            "example.openapi@1",
            "--data",
            "null",
        ])
        .code(2);
    assert!(r.stderr.contains("source-data schema"));
    let r = s
        .cmd(&[
            "add",
            "doc",
            "s",
            "--kind",
            "test@1",
            "--data",
            "{\"reject\":true}",
        ])
        .code(2);
    // ob's sentence, then the kind's words after a colon, then its code
    // (STYLE S4; e2e4-ci F15).
    assert_eq!(
        r.stderr,
        "error: test@1 rejected the source: the description is incomplete (BAD_SOURCE)\n"
    );
    assert_eq!(s.text("doc"), EMPTY);
    s.put(
        "data",
        r#"{"n":9007199254740993.0000,"tokenSpelling":"\u0041"}"#,
    );
    let j = s
        .cmd(&[
            "add",
            "doc",
            "s",
            "--kind",
            "test@1",
            "--data",
            "@data",
            "--description",
            "A",
            "-F",
            "json",
        ])
        .code(0);
    assert!(j.stdout.contains("9007199254740993.0000"));
    assert!(s.text("doc").contains(r#"\u0041"#));
    assert_eq!(j.json()["added"], json!(["s"]));
    let saved = s.text("doc");
    s.cmd(&[
        "add",
        "doc",
        "s",
        "--kind",
        "test@1",
        "--data",
        "@data",
        "--description",
        "A",
    ])
    .code(0);
    assert_eq!(s.text("doc"), saved);
    s.cmd(&[
        "add", "doc", "s", "--kind", "test@1", "--data", "null", "--yes",
    ])
    .code(3);
    assert_eq!(s.text("doc"), saved);
    let j = s
        .cmd(&[
            "add",
            "doc",
            "s",
            "--kind",
            "test@1",
            "--data",
            "null",
            "--replace",
            "-F",
            "json",
        ])
        .code(0)
        .json();
    assert_eq!(j["replaced"], json!(["s"]));
    // The description the author gave stays, since the kind derives none
    // for the old data (e2e2-newcomer).
    assert_eq!(
        s.doc()["sources"]["s"],
        json!({"kind":"test@1","data":null,"description":"A"})
    );
    let r = s
        .cmd(&["add", "doc", "x", "--kind", "exec@1", "--data", "null"])
        .code(3);
    assert!(r.stderr.contains("Read the test description."));
    s.cmd(&[
        "add", "doc", "x", "--kind", "exec@1", "--data", "null", "--yes",
    ])
    .code(0);
    s.cmd(&["pull", "doc", "x"]).code(3);
    s.cmd(&["pull", "doc", "x", "--yes"]).code(0);
}
#[test]
fn context_is_separate_and_never_sent_to_a_delegate() {
    let s = Session::new();
    s.put("doc", EMPTY);
    s.put("ctx", r#"{"token":"test-secret"}"#);
    let r = s
        .cmd(&["add", "doc", "p", "--kind", "private@1", "--data", "null"])
        .code(3);
    assert!(
        r.stderr.contains("CONTEXT_REQUIRED")
            && r.stderr.contains("--context @FILE")
            && r.stderr.contains("writeOnly")
    );
    // The schema to supply is a detail line of the error, indented (S2),
    // on add and on pull alike.
    let detail = |stderr: &str| {
        let lines: Vec<&str> = stderr.lines().collect();
        assert!(lines[0].ends_with("(CONTEXT_REQUIRED)"), "{stderr}");
        assert!(
            lines[1].starts_with("  {") && lines[1].contains("writeOnly"),
            "{stderr}"
        );
        assert!(lines[2].starts_with("hint: "), "{stderr}");
    };
    detail(&r.stderr);
    let r = s
        .cmd(&[
            "add",
            "doc",
            "p",
            "--kind",
            "private@1",
            "--data",
            "null",
            "--context",
            "@ctx",
        ])
        .code(0);
    assert!(!r.stderr.contains("test-secret"));
    assert!(!s.text("doc").contains("test-secret"));
    let r = s.cmd(&["pull", "doc", "p"]).code(3);
    assert!(r.stderr.contains("ob context set doc p @FILE"));
    detail(&r.stderr);
    let j = s
        .cmd(&["pull", "doc", "--check", "-F", "json"])
        .code(4)
        .json();
    assert_eq!(j["sources"][0]["skipped"], "context-required");
    s.stdin(
        &["pull", "doc", "p", "--context", "-", "--check"],
        r#"{"token":"test-secret"}"#,
    )
    .code(0);
    s.put("malformed", r#"{"token":"test-secret","token":"other"}"#);
    let r = s
        .cmd(&["pull", "doc", "p", "--context", "@malformed"])
        .code(2);
    assert!(!r.stderr.contains("test-secret"));
    s.cmd(&[
        "add",
        "doc",
        "d",
        "--kind",
        "delegate@1",
        "--context",
        "@ctx",
        "--data",
        "null",
    ])
    .code(0);
    s.cmd(&["pull", "doc", "d", "--context", "@ctx"]).code(0);
}
/// e2e4-newcomer F3: the context hint of add is the attempt again, data
/// and all, so copying it (with a file for @FILE) works without a terminal.
#[test]
fn the_context_hint_of_add_repeats_the_attempt_with_its_data() {
    let s = Session::new();
    s.put("doc", EMPTY);
    s.put("ctx", r#"{"token":"test-secret"}"#);
    s.put("data.json", r#"{"origin":"https://example.com/a b"}"#);
    let hint = |r: Reply| {
        r.code(3)
            .stderr
            .split_once("hint: to supply context for this attempt:\n    ")
            .unwrap_or_else(|| panic!("no hint"))
            .1
            .to_owned()
    };
    let inline = r#"{"origin":"https://example.com/a b"}"#;
    let r = s.cmd(&["add", "doc", "p", "--kind", "private@1", "--data", inline]);
    assert_eq!(
        hint(r),
        "ob source add doc p --kind private@1 --data '{\"origin\":\"https://example.com/a b\"}' --context @FILE\n"
    );
    let r = s.cmd(&[
        "add",
        "doc",
        "p",
        "--kind",
        "private@1",
        "--data",
        "@data.json",
        "--description",
        "Tasks API",
    ]);
    let copied = hint(r);
    assert_eq!(
        copied,
        "ob source add doc p --kind private@1 --data @data.json --description 'Tasks API' --context @FILE\n"
    );
    // Data read from standard input cannot be read again: a placeholder.
    let r = s.stdin(
        &["add", "doc", "p", "--kind", "private@1", "--data", "-"],
        inline,
    );
    assert_eq!(
        hint(r),
        "ob source add doc p --kind private@1 --data <data> --context @FILE\n"
    );
    // The copied command, with a file for @FILE, adds the source.
    let words: Vec<&str> = copied.trim_end().split(' ').collect();
    assert_eq!(&words[..2], ["ob", "source"]);
    let mut args: Vec<&str> = words[2..]
        .iter()
        .map(|w| if *w == "@FILE" { "@ctx" } else { *w })
        .collect();
    let at = args.iter().position(|w| *w == "'Tasks").unwrap();
    args.splice(at..at + 2, ["Tasks API"]);
    s.cmd(&args).code(0);
    assert_eq!(s.doc()["sources"]["p"]["description"], "Tasks API");
}
/// e2e4-ci F4: a pull names what supplied its support for the kind, in JSON
/// as ob validate --kinds does, and on the source's line when a delegate
/// pulled it; the built-in kind's line stays the draft's.
#[test]
fn a_pull_names_its_provider() {
    let s = Session::new();
    s.put(
        "doc",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"d":{"kind":"delegate@1","data":null},"t":{"kind":"test@1","data":null}}}"#,
    );
    let r = s.cmd(&["pull", "doc", "--check", "-F", "json"]).code(0);
    let sources = &r.json()["sources"];
    assert_eq!(sources[0]["provider"], "d_test");
    assert_eq!(sources[1]["provider"], "built-in");
    assert!(
        r.stderr.starts_with(
            "d   delegate@1   read in full, through delegate d_test\nt   test@1   read in full\n"
        ),
        "{}",
        r.stderr
    );
}
#[test]
fn prune_and_check_use_the_role_completeness_test() {
    let s = Session::new();
    let removed =
        json!({"binding":"b","status":"unmatched","message":"target removed","reasonCode":"gone"});
    for report in [
        json!({"added":[],"exhaustive":false,"limitation":{"code":"partial","message":"page unavailable"},"existing":[removed]}),
        json!({"added":[],"exhaustive":true,"omitted":[{"status":"implementation-unsupported","message":"unsupported protocol","reasonCode":"protocol"}],"existing":[removed]}),
        json!({"added":[],"exhaustive":true,"existing":[{"binding":"b","status":"unassessed","message":"missing permission","reasonCode":"auth"}]}),
    ] {
        s.put_result(report, json!({}));
        let old = s.text("doc");
        s.cmd(&["pull", "doc", "s", "--check"]).code(4);
        let r = s.cmd(&["pull", "doc", "s", "--prune"]).code(3);
        assert!(r.stderr.contains("cannot prune"));
        assert_eq!(s.text("doc"), old);
    }
    s.put_result(
        json!({"added":[],"exhaustive":true,"existing":[removed]}),
        json!({}),
    );
    s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    let j = s
        .cmd(&["pull", "doc", "s", "--prune", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(j["sources"][0]["pruned"], json!(["b"]));
    assert!(s.doc()["operations"]["op"].is_object());
    assert_eq!(s.doc()["bindings"], json!({}));
}
fn selective_doc() -> Value {
    let additions = json!({
        "operations":{"new":{"output":{"$ref":"#/schemas/Public"}},"unrelated":{}},
        "schemas":{"Public":{"type":"array","items":{"$ref":"#/schemas/Leaf"}},"Leaf":{"type":"string"},"Opaque":true,"Extra":false},
        "bindings":{"b":{"operation":"new","source":"s"},"u":{"operation":"unrelated","source":"s"},"reuse":{"source":"s","operation":"old"}}});
    let report = json!({"added":[{"binding":"b","operation":"new","uses":["schemas/Opaque"]},{"binding":"u","operation":"unrelated","uses":["schemas/Extra"]},{"binding":"reuse","operation":"old","reused":true}],"exhaustive":true});
    json!({"openbindings":"0.2.0","operations":{"old":{}},"sources":{"s":{"kind":"test@1","data":{"result":{"additions":additions,"report":report}}}}})
}
#[test]
fn selective_addition_carries_schema_and_opaque_closure() {
    let s = Session::new();
    let doc = selective_doc().to_string();
    s.put("doc", &doc);
    s.cmd(&["pull", "doc", "s", "--add", "missing"]).code(2);
    assert_eq!(s.text("doc"), doc);
    s.cmd(&["pull", "doc", "s", "--check"]).code(0);
    assert_eq!(s.text("doc"), doc);
    let r = s.cmd(&["pull", "doc", "s", "--add", "b"]).code(0);
    assert!(r.stderr.contains("would add"));
    let d = s.doc();
    assert_eq!(
        d["schemas"].as_object().unwrap().keys().collect::<Vec<_>>(),
        ["Leaf", "Opaque", "Public"]
    );
    assert_eq!(d["bindings"], json!({"b":{"operation":"new","source":"s"}}));
    assert!(d["operations"].get("unrelated").is_none());
    s.put("doc", &doc);
    let j = s
        .cmd(&["pull", "doc", "s", "--no-reuse", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(
        j["sources"][0]["withheld"],
        json!([{"binding":"reuse","operation":"old","reason":"no-reuse"}])
    );
    assert!(s.doc()["bindings"].get("reuse").is_none());
    assert_eq!(j["sources"][0]["report"]["added"][2]["reused"], true);
}
#[test]
fn partial_selection_brings_proposal_dependencies() {
    let s = Session::new();
    let mut doc = selective_doc();
    doc["bindings"] = json!({"existing":{"source":"s","operation":"old","idempotent":true}});
    doc["sources"]["s"]["data"]["result"]["report"]["existing"] = json!([{"binding":"existing","status":"stale","change":"non-breaking","proposal":{"output":{"$ref":"#/schemas/Extra"},"data":null,"uses":["bindings/u"]}}]);
    s.put("doc", &doc.to_string());
    s.cmd(&[
        "pull",
        "doc",
        "s",
        "--add",
        "b",
        "--apply=bindings/existing",
    ])
    .code(0);
    let d = s.doc();
    assert_eq!(d["schemas"]["Extra"], false);
    assert!(d["bindings"].get("u").is_some());
    assert!(d["operations"].get("unrelated").is_some());
    assert!(d["bindings"].get("reuse").is_none());
    assert_eq!(
        d["bindings"]["existing"],
        json!({"source":"s","operation":"old","idempotent":true,"data":null})
    );
}
#[test]
fn shared_breaking_proposal_and_source_data_removal() {
    let s = Session::new();
    let report = json!({"added":[],"exhaustive":true,"existing":[{"binding":"b","status":"stale","change":"breaking","proposal":{"remove":["input","data"]}},{"source":"s","status":"stale","change":"non-breaking","proposal":{"remove":["data"]}}]});
    s.put_result(report, json!({}));
    let mut d = s.doc();
    d["operations"]["op"] = json!({"input":true,"description":"mine"});
    d["bindings"]["b"]["data"] = json!(null);
    d["bindings"]["b"]["preference"] = json!(9);
    d["dependencies"] = json!({"consumer":{"operation":"op"}});
    s.put("doc", &d.to_string());
    let j = s
        .cmd(&["pull", "doc", "s", "--apply", "--dry-run", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(j["sources"][0]["appliedProposals"], json!(["sources/s"]));
    assert_eq!(
        j["sources"][0]["affected"][0]["dependencies"],
        json!(["consumer"])
    );
    let j = s
        .cmd(&["pull", "doc", "s", "--apply=bindings/b", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(j["sources"][0]["appliedProposals"], json!(["bindings/b"]));
    let d = s.doc();
    assert!(d["operations"]["op"].get("input").is_none());
    assert_eq!(d["operations"]["op"]["description"], "mine");
    assert!(d["bindings"]["b"].get("data").is_none());
    assert_eq!(d["bindings"]["b"]["preference"], 9);
}
#[test]
fn contention_refuses_both_writes_but_keeps_other_proposals() {
    let s = Session::new();
    let source = |value: Value| json!({"kind":"test@1","data":{"result":{"additions":{},"report":{"added":[],"exhaustive":true,"existing":[{"schema":"Item","status":"stale","change":"dangerous","proposal":{"schema":value}}]}}}});
    let doc = json!({"openbindings":"0.2.0","operations":{},"schemas":{"Item":{"type":"integer"}},"sources":{"a":source(json!(true)),"b":source(json!(false))}});
    s.put("doc", &doc.to_string());
    let j = s
        .cmd(&["pull", "doc", "--apply", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(j["change"], "no-change");
    for row in j["sources"].as_array().unwrap() {
        assert_eq!(
            row["contested"],
            json!([{"entry":"schemas/Item","sources":["a","b"]}])
        );
        assert_eq!(row["appliedProposals"], json!([]));
    }
    s.cmd(&["pull", "doc", "b", "--apply=schemas/Item"]).code(0);
    assert_eq!(s.doc()["schemas"]["Item"], false);
}
#[test]
fn later_failure_cannot_publish_earlier_additions() {
    let s = Session::new();
    let mut doc = selective_doc();
    doc["sources"]["z"] = json!({"kind":"unsupported"});
    s.put("doc", &doc.to_string());
    let old = s.text("doc");
    let r = s.cmd(&["pull", "doc", "s", "z"]).code(3);
    assert!(r.stdout.is_empty());
    assert_eq!(s.text("doc"), old);
    s.cmd(&["pull", "doc", "s", "--apply=bindings/missing"])
        .code(2);
    assert_eq!(s.text("doc"), old);
    let j = s.cmd(&["pull", "doc", "-F", "json"]).code(4).json();
    assert_eq!(j["sources"][1]["skipped"], "unsupported-kind");
    assert!(s.doc()["bindings"]["b"].is_object());
}
#[test]
fn cancelled_sdk_checks_and_pulls_leave_the_original_document() {
    let s = Session::new();
    let doc = json!({"openbindings":"0.2.0","operations":{},"sources":{"s":{"kind":"test@1","data":{"cancel":true}}}}).to_string();
    s.put("doc", &doc);
    for args in [
        vec![
            "add",
            "doc",
            "new",
            "--kind",
            "test@1",
            "--data",
            r#"{"cancel":true}"#,
        ],
        vec!["pull", "doc", "s"],
        vec!["pull", "doc", "--check"],
    ] {
        let reply = s.cmd(&args).code(130);
        assert!(reply.stdout.is_empty());
        assert_eq!(reply.stderr, "error: cancelled\n");
        assert_eq!(s.text("doc"), doc);
    }
}
#[test]
fn proposed_invalid_schema_and_invalid_provider_result_are_atomic() {
    let s = Session::new();
    s.put_result(json!({"exhaustive":true,"added":[],"existing":[{"binding":"b","change":"dangerous","status":"stale","proposal":{"input":{"type":"nonsense"}}}]}),json!({}));
    let original = s.text("doc");
    let r = s.cmd(&["pull", "doc", "s", "--apply"]).code(3);
    assert!(r.stderr.contains("OBI-"));
    assert_eq!(s.text("doc"), original);
    s.put_result(json!({"exhaustive":true,"added":[]}), json!({}));
    let original = s.text("doc");
    s.cmd(&["pull", "doc", "s"]).code(3);
    assert_eq!(s.text("doc"), original);
}

#[test]
fn fixtures_expose_only_the_registered_sdk_roles() {
    let r = kinds::registry();
    let p = r.get("example.mcp@1").unwrap();
    assert_eq!(p.origin(), "d_91c2");
    assert!(p.invoker().is_some());
    assert!(p.puller().is_none());
    assert!(r.get("empty@1").unwrap().invoker().is_none());
}

#[cfg(unix)]
fn terminal(s: &Session, mode: &str) {
    let py = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/terminal.py");
    let output = Command::new("python3")
        .arg(py)
        .arg(std::env::current_exe().unwrap())
        .arg(mode)
        .env("OB_CONFIG_DIR", s.path("config"))
        .current_dir(s.dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
#[cfg(unix)]
#[test]
fn terminal_add_chooses_kind_and_fills_schema() {
    let s = Session::new();
    s.put("doc", EMPTY);
    terminal(&s, "choose");
    assert_eq!(
        s.doc()["sources"]["api"]["description"],
        "Task Manager API 1.4.0"
    );
}
#[cfg(unix)]
#[test]
fn a_prompt_with_one_choice_takes_enter() {
    // e2e2-newcomer: Enter at a menu of one gave "choose a listed number".
    let s = Session::new();
    s.put("doc", EMPTY);
    terminal(&s, "one");
    assert_eq!(
        s.doc()["sources"]["one"],
        json!({"kind":"split@1","data":null})
    );
}
#[cfg(unix)]
#[test]
fn add_keeps_a_concurrent_edit_made_during_confirmation() {
    let s = Session::new();
    let initial = json!({"openbindings":"0.2.0","operations":{},"sources":{"api":{"kind":"test@1","description":"old"}}});
    let mut changed = initial.clone();
    changed["sources"]["api"]["description"] = json!("new");
    s.put("doc", &initial.to_string());
    s.put("concurrent", &changed.to_string());
    terminal(&s, "race");
    assert_eq!(s.doc(), changed);
}
#[cfg(unix)]
fn context_record(dir: &Path) -> PathBuf {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.file_name().unwrap() != ".lock")
        .unwrap()
}
#[cfg(unix)]
#[test]
fn terminal_context_keeps_exact_scope_and_private_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let s = Session::new();
    s.put("doc", EMPTY);
    terminal(&s, "context");
    let dir = s.path("config/contexts");
    let record = context_record(&dir);
    assert_eq!(
        fs::metadata(dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&record).unwrap().permissions().mode() & 0o777,
        0o600
    );
    s.cmd(&["pull", "doc", "p", "--check"]).code(0);
    s.put("wrong", r#"{"token":"wrong"}"#);
    s.cmd(&["pull", "doc", "p", "--check", "--context", "@wrong"])
        .code(3);
    s.cmd(&[
        "add",
        "doc",
        "p",
        "--kind",
        "private@1",
        "--data",
        "null",
        "--replace",
        "--description",
        "edited",
    ])
    .code(0);
    s.cmd(&[
        "add",
        "doc",
        "p",
        "--kind",
        "private@1",
        "--data",
        "{}",
        "--replace",
    ])
    .code(3);
    let dry = s
        .cmd(&["rename", "doc", "p", "new", "--dry-run", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(dry["contextMoved"], true);
    assert!(record.exists());
    // The renamed entry is the same source, with the same kind and data, so
    // its stored context moves to the new key (e2e2-newcomer, e2e2-provider),
    // keeping the store's private permissions.
    let r = s.cmd(&["rename", "doc", "p", "new", "-F", "json"]).code(0);
    let j = r.json();
    assert_eq!(j["contextMoved"], true);
    assert!(j.get("contextRemoved").is_none());
    assert_eq!(
        r.stderr,
        "renamed source p to new; updated 0 bindings; moved stored context\n"
    );
    assert!(!record.exists());
    let moved = context_record(&s.path("config/contexts"));
    assert_eq!(
        fs::metadata(&moved).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!s.text("doc").contains("test-secret"));
    s.cmd(&["pull", "doc", "new", "--check"]).code(0);
}
#[cfg(unix)]
#[test]
fn a_context_cleanup_failure_keeps_the_document() {
    use std::os::unix::fs::PermissionsExt;
    let s = Session::new();
    s.put("doc", EMPTY);
    terminal(&s, "context");
    let before = s.text("doc");
    let file = context_record(&s.path("config/contexts"));
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let r = s.cmd(&["remove", "doc", "p"]).code(3);
    assert!(r.stdout.is_empty());
    assert_eq!(s.text("doc"), before);
}

#[test]
fn version_one_schemas_validate_each_report() {
    use openbindings::{ExternalSchema, ExternalSchemas, JsonValue, ValueOutcome};
    let s = Session::new();
    s.put("doc", EMPTY);
    let names = [
        "schema-common",
        "source-edit",
        "source-list",
        "source-add",
        "source-pull",
        "source-rename",
        "source-remove",
    ];
    let uri = |name: &str| format!("https://example.invalid/reports/v1/{name}.json");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("schemas/reports/v1");
    let resources = ExternalSchemas::new(names.iter().map(|name| ExternalSchema {
        uri: uri(name),
        document: JsonValue::parse(fs::read(root.join(format!("{name}.json"))).unwrap()).unwrap(),
    }))
    .unwrap();
    for (name, args) in [
        ("source-list", vec!["list", "doc"]),
        (
            "source-add",
            vec!["add", "doc", "s", "--kind", "test@1", "--data", "null"],
        ),
        ("source-pull", vec!["pull", "doc", "s"]),
        ("source-pull", vec!["pull", "doc", "s", "--check"]),
        ("source-rename", vec!["rename", "doc", "s", "new"]),
        ("source-remove", vec!["remove", "doc", "new"]),
    ] {
        let mut args = args;
        args.extend(["-F", "json"]);
        let reply = s.cmd(&args).code(0);
        let schema = resources
            .prepare(
                &uri(name),
                &openbindings_json_schema_evaluator::DefaultEvaluator::new(),
            )
            .unwrap();
        assert!(
            matches!(
                schema.evaluate(&JsonValue::parse(reply.stdout).unwrap()),
                ValueOutcome::Satisfies
            ),
            "{name}"
        );
    }
}
#[test]
fn a_later_binding_keeps_a_breaking_proposal_for_explicit_selection() {
    let s = Session::new();
    let a = json!({"kind":"test@1","data":{"result":{"additions":{},"report":{"added":[],"exhaustive":true,"existing":[{"binding":"b","status":"stale","change":"breaking","proposal":{"input":false}}]}}}});
    let z = json!({"kind":"test@1","data":{"result":{"additions":{"bindings":{"later":{"source":"z","operation":"op"}}},"report":{"added":[{"binding":"later","operation":"op","reused":true}],"exhaustive":true}}}});
    s.put("doc",&json!({"openbindings":"0.2.0","operations":{"op":{"input":true}},"bindings":{"b":{"source":"a","operation":"op"}},"sources":{"a":a,"z":z}}).to_string());
    let j = s
        .cmd(&["pull", "doc", "--apply", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(j["sources"][0]["affected"][0]["bindings"], json!(["later"]));
    assert_eq!(s.doc()["operations"]["op"]["input"], true);
}
#[test]
fn example_regression_warns_and_invalid_result_never_claims_success() {
    let s = Session::new();
    s.put_result(json!({"added":[],"existing":[{"binding":"b","status":"stale","proposal":{"input":false},"change":"breaking"}],"exhaustive":true}),json!({}));
    let mut d = s.doc();
    d["operations"]["op"] = json!({"input":true,"examples":{"one":{"input":1}}});
    s.put("doc", &d.to_string());
    // The warning follows the closing line, as every pull warning does
    // (STYLE S2, e2e3-provider C2).
    let r = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
    assert!(
        r.stderr.contains(
            "\napplied 1 proposal (1 breaking)\nwarning: example one of op: the edit changed the schema for its input value, which now fails the input schema\n  doc:1:"
        ),
        "{}",
        r.stderr
    );
    d["sources"]["s"]["data"]["result"]["report"]["existing"][0]["proposal"]["input"] =
        json!({"type":"impossible"});
    s.put("doc", &d.to_string());
    let r = s.cmd(&["pull", "doc", "--apply"]).code(3);
    assert!(!r.stderr.contains("  applied"));
    // The guard every edit command shares, in the draft's words (R3).
    assert!(
        r.stderr
            .starts_with("error: the edit introduces a violation of OBI-"),
        "{}",
        r.stderr
    );
    assert!(
        r.stderr.contains(
            ", a rule the document met, so nothing was written\n  doc after the edit: OBI-"
        )
    );
    assert_eq!(s.doc(), d);
}

#[test]
#[ignore = "requires permission to bind a loopback TCP listener"]
fn document_urls_and_discovery_use_distinct_statuses() {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    let s = Session::new();
    for (path, wire_path, status, expected) in [
        ("", "/.well-known/openbindings", 200, 0),
        ("/given", "/given", 200, 0),
        ("", "/.well-known/openbindings", 404, 1),
        ("/given", "/given", 404, 2),
        ("/given", "/given", 403, 2),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}{path}", listener.local_addr().unwrap());
        let responder = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            assert_eq!(request.split_whitespace().nth(1), Some(wire_path));
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                assert!(!line.to_ascii_lowercase().starts_with("authorization:"));
            }
            write!(socket,"HTTP/1.1 {status} test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{EMPTY}",EMPTY.len()).unwrap();
        });
        let r = s.cmd(&["list", &url, "-F", "json"]).code(expected);
        responder.join().unwrap();
        if expected == 0 {
            assert_eq!(r.json()["sources"], json!([]));
        }
    }
}

// Review findings M1 to M4 and m1 to m7 (rv-sources/REPORT.md).

#[test]
fn pulled_entries_and_proposals_keep_the_document_layout() {
    let s = Session::new();
    let additions = json!({
        "operations":{"new":{"input":{"type":"object","properties":{"a":{"type":"string"}},"required":["a"]},"output":{"$ref":"#/schemas/S"}}},
        "schemas":{"S":{"type":"array","items":{"type":"string"}}},
        "bindings":{"new.s":{"operation":"new","source":"s","data":{"target":"x"}}}});
    let report = json!({"added":[{"binding":"new.s","operation":"new"}],"exhaustive":true,"existing":[{"binding":"b","status":"stale","change":"non-breaking","proposal":{"data":{"target":"moved","n":1},"input":{"type":"string"}}}]});
    s.put_result(report, additions);
    let raw = s.text("doc");
    s.put("doc", &formatted(&raw));
    s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
    let text = s.text("doc");
    assert_eq!(text, formatted(&text));
    let d = s.doc();
    assert_eq!(d["operations"]["op"]["input"], json!({"type":"string"}));
    assert_eq!(d["bindings"]["b"]["data"], json!({"target":"moved","n":1}));
    assert_eq!(d["schemas"]["S"]["items"], json!({"type":"string"}));
    // A document in another layout keeps its bytes; what is written follows
    // its indentation, and a new map takes its place in ob's field order.
    let source = d["sources"]["s"].to_string();
    let custom = format!(
        "{{\n    \"openbindings\": \"0.2.0\",\n    \"operations\": {{\n        \"op\": {{}}\n    }},\n    \"sources\": {{\n        \"s\": {source}\n    }},\n    \"dependencies\": {{}},\n    \"bindings\": {{\"b\":{{\"source\":\"s\",\"operation\":\"op\"}}}}\n}}\n"
    );
    s.put("doc", &custom);
    s.cmd(&["pull", "doc", "s"]).code(0);
    let text = s.text("doc");
    assert!(
        text.starts_with("{\n    \"openbindings\": \"0.2.0\",\n    \"operations\": {\n        \"op\": {},\n        \"new\": {\n            \"input\": {\n"),
        "{text}"
    );
    assert!(
        text.contains(&format!("\n        \"s\": {source}\n    }},\n    \"dependencies\": {{}},\n    \"bindings\": {{\"b\":{{\"source\":\"s\",\"operation\":\"op\"}},\"new.s\":")),
        "{text}"
    );
    assert!(
        text.ends_with("\n    \"schemas\": {\n        \"S\": { \"items\": { \"type\": \"string\" }, \"type\": \"array\" }\n    }\n}\n"),
        "{text}"
    );
}

#[test]
fn an_added_source_and_an_emptied_map_follow_the_document_layout() {
    let s = Session::new();
    s.put("doc", EMPTY);
    s.cmd(&[
        "add",
        "doc",
        "s",
        "--kind",
        "test@1",
        "--data",
        r#"{"b":[1,2],"a":{}}"#,
    ])
    .code(0);
    assert_eq!(
        s.text("doc"),
        "{\n  \"openbindings\": \"0.2.0\",\n  \"operations\": {},\n  \"sources\": {\n    \"s\": { \"kind\": \"test@1\", \"data\": { \"b\": [1, 2], \"a\": {} } }\n  }\n}\n"
    );
    let mut d = s.doc();
    d["operations"]["op"] = json!({});
    d["bindings"] = json!({"one":{"operation":"op","source":"s"}});
    s.put("doc", &formatted(&d.to_string()));
    s.cmd(&["remove", "doc", "s", "--cascade"]).code(0);
    let text = s.text("doc");
    assert_eq!(text, formatted(&text));
    assert!(
        text.contains("\n  \"sources\": {},\n  \"bindings\": {}\n"),
        "{text}"
    );
}

#[test]
fn applying_a_proposal_keeps_or_names_the_authors_annotations() {
    let s = Session::new();
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"binding":"b","status":"stale","change":"non-breaking","proposal":{"input":{"type":"object","properties":{"a":{"type":"string","title":"kind's"},"b":true},"description":"kind's"}}},
        {"schema":"S","status":"stale","change":"dangerous","proposal":{"schema":{"type":"object","properties":{}}}}]});
    s.put_result(report, json!({}));
    let mut d = s.doc();
    d["operations"]["op"]["input"] = json!({"type":"object","description":"mine","x-note":"kept","properties":{"a":{"type":"string","title":"A"},"b":{"type":"string","examples":["x"]}},"required":["a"],"const":null});
    d["schemas"] = json!({"S":{"type":"object","title":"S title","properties":{"gone":{"type":"string","description":"lost"}},"enum":[{"title":"data, not an annotation"}]}});
    s.put("doc", &d.to_string());
    let r = s
        .cmd(&["pull", "doc", "s", "--apply", "-F", "json"])
        .code(0);
    let j = r.json();
    assert_eq!(
        j["sources"][0]["droppedAnnotations"],
        json!([
            {"entry":"bindings/b","pointer":"/operations/op/input/properties/b","keyword":"examples"},
            {"entry":"schemas/S","pointer":"/schemas/S/properties/gone","keyword":"description"}])
    );
    assert!(r.stderr.contains("warning: the proposal for bindings/b has no place for the examples written at /operations/op/input/properties/b, so it was not kept\n"), "{}", r.stderr);
    assert!(r.stderr.contains("warning: the proposal for schemas/S has no place for the description written at /schemas/S/properties/gone, so it was not kept\n"));
    let d = s.doc();
    assert_eq!(
        d["operations"]["op"]["input"],
        json!({"type":"object","properties":{"a":{"type":"string","title":"A"},"b":true},"description":"mine","x-note":"kept"})
    );
    assert_eq!(
        d["schemas"]["S"],
        json!({"type":"object","properties":{},"title":"S title"})
    );
    // Applied once, the annotations are part of the document; pulling again
    // finds nothing more to keep.
    let j = s
        .cmd(&["pull", "doc", "s", "--apply", "--dry-run", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(j["sources"][0]["droppedAnnotations"], json!([]));
    assert_eq!(j["change"], "no-change");
}

/// e2e4-provider F3: a property the source renamed carries what the source
/// wrote on it; applying the proposal loses none of the author's words, so
/// nothing is warned about. An author's annotation on a member the source
/// removed is still named.
#[test]
fn an_annotation_the_proposal_carries_itself_is_not_warned_about() {
    let s = Session::new();
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"binding":"b","status":"current"},
        {"schema":"S","status":"stale","change":"dangerous","proposal":{"schema":{"type":"object","properties":{"due":{"type":"string","format":"date"}}}}},
        {"schema":"U","status":"stale","change":"dangerous","proposal":{"schema":{"anyOf":[{"type":"integer","format":"int32"}]}}}]});
    s.put_result(report, json!({}));
    let mut d = s.doc();
    d["schemas"] = json!({
        "S":{"type":"object","properties":{"dueDate":{"type":"string","format":"date"},"gone":{"type":"string","description":"mine"}}},
        "U":{"anyOf":[{"type":"string"},{"type":"integer","format":"int32"}]}});
    s.put("doc", &d.to_string());
    let r = s
        .cmd(&["pull", "doc", "s", "--apply", "-F", "json"])
        .code(0);
    assert_eq!(
        r.json()["sources"][0]["droppedAnnotations"],
        json!([{"entry":"schemas/S","pointer":"/schemas/S/properties/gone","keyword":"description"}])
    );
    assert!(!r.stderr.contains("format"), "{}", r.stderr);
    assert!(r.stderr.contains("warning: the proposal for schemas/S has no place for the description written at /schemas/S/properties/gone, so it was not kept\n"), "{}", r.stderr);
    let d = s.doc();
    assert_eq!(
        d["schemas"]["S"],
        json!({"type":"object","properties":{"due":{"type":"string","format":"date"}}})
    );
}
#[test]
fn a_proposal_against_what_another_source_stands_behind_is_contested() {
    let s = Session::new();
    let result = |existing: Value, additions: Value, added: Value| json!({"kind":"test@1","data":{"result":{"additions":additions,"report":{"added":added,"exhaustive":true,"existing":existing}}}});
    let stale = json!([
        {"schema":"Item","status":"stale","change":"dangerous","proposal":{"schema":{"type":"string"}}},
        {"binding":"ba","status":"stale","change":"non-breaking","proposal":{"output":{"type":"string"}}}]);
    let current = json!([{"schema":"Item","status":"current"},{"binding":"bz","status":"current"}]);
    let doc = json!({"openbindings":"0.2.0",
        "operations":{"op":{"input":{"$ref":"#/schemas/Item"}}},
        "schemas":{"Item":{"type":"integer"}},
        "sources":{"a":result(stale.clone(),json!({}),json!([])),"z":result(current,json!({}),json!([])),"x":{"kind":"unsupported"}},
        "bindings":{"ba":{"source":"a","operation":"op"},"bz":{"source":"z","operation":"op"},"bx":{"source":"x","operation":"op"}},
        "dependencies":{"d":{"operation":"op"}}});
    s.put("doc", &doc.to_string());
    let before = s.text("doc");
    let r = s
        .cmd(&["pull", "doc", "a", "z", "--apply", "-F", "json"])
        .code(0);
    let j = r.json();
    assert_eq!(j["change"], "no-change");
    assert_eq!(
        j["sources"][0]["contested"],
        json!([{"entry":"schemas/Item","sources":["a","z"]},{"entry":"bindings/ba","sources":["a","z"]}])
    );
    assert_eq!(
        j["sources"][0]["affected"][0],
        json!({"entry":"schemas/Item","operation":"op","bindings":["bx","bz"],"dependencies":["d"]})
    );
    assert!(r.stderr.contains(
        "warning: schemas/Item is contested by a, z; pull one source with --apply=schemas/Item\n"
    ));
    assert_eq!(s.text("doc"), before);
    // Pulled alone, a's proposals apply, with a warning for each operation they change.
    let r = s.cmd(&["pull", "doc", "a", "--apply"]).code(0);
    assert!(r.stderr.contains("warning: the proposal for schemas/Item changed op's input, which bx, bz also realize and d consumes; check that it still does\n"), "{}", r.stderr);
    assert_eq!(s.doc()["schemas"]["Item"], json!({"type":"string"}));
    // A source that adds an entry in the run stands behind it too. z is
    // pulled first and adds Item, which a then finds and would change.
    let z = result(
        json!([{"binding":"bz","status":"current"}]),
        json!({"operations":{"opz":{"input":{"$ref":"#/schemas/Item"}}},"schemas":{"Item":{"type":"integer"}},"bindings":{"bz2":{"operation":"opz","source":"z"}}}),
        json!([{"binding":"bz2","operation":"opz"}]),
    );
    let a = result(
        json!([stale[0].clone(), {"binding":"ba","status":"current"}]),
        json!({}),
        json!([]),
    );
    let text = format!(
        r#"{{"openbindings":"0.2.0","operations":{{"op":{{}}}},"sources":{{"z":{z},"a":{a}}},"bindings":{{"ba":{{"source":"a","operation":"op"}},"bz":{{"source":"z","operation":"op"}}}}}}"#
    );
    s.put("doc", &text);
    let j = s
        .cmd(&["pull", "doc", "--apply", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(
        j["sources"][1]["contested"],
        json!([{"entry":"schemas/Item","sources":["a","z"]}])
    );
    assert_eq!(s.doc()["schemas"]["Item"], json!({"type":"integer"}));
    // Sources that propose the same schema agree, even while each binding of
    // theirs is current: each report accounts for the schema itself.
    let same = |binding: &str| {
        result(
            json!([stale[0].clone(), {"binding":binding,"status":"current"}]),
            json!({}),
            json!([]),
        )
    };
    let agreeing = json!({"openbindings":"0.2.0",
        "operations":{"op":{"input":{"$ref":"#/schemas/Item"}}},
        "schemas":{"Item":{"type":"integer"}},
        "sources":{"a":same("ba"),"z":same("bz")},
        "bindings":{"ba":{"source":"a","operation":"op"},"bz":{"source":"z","operation":"op"}}});
    s.put("doc", &agreeing.to_string());
    let j = s
        .cmd(&["pull", "doc", "--apply", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(j["sources"][0]["contested"], json!([]));
    assert_eq!(s.doc()["schemas"]["Item"], json!({"type":"string"}));
    // A current binding whose source does not account for the schema was
    // judged through the reference, so it stands behind the schema's shape.
    let mut unaccounted = agreeing;
    unaccounted["sources"]["z"] = result(
        json!([{"binding":"bz","status":"current"}]),
        json!({}),
        json!([]),
    );
    s.put("doc", &unaccounted.to_string());
    let j = s
        .cmd(&["pull", "doc", "--apply", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(
        j["sources"][0]["contested"],
        json!([{"entry":"schemas/Item","sources":["a","z"]}])
    );
    assert_eq!(s.doc()["schemas"]["Item"], json!({"type":"integer"}));
}

#[test]
fn a_kinds_operational_failure_says_why() {
    let s = Session::new();
    let doc = json!({"openbindings":"0.2.0","operations":{},"sources":{"s":{"kind":"test@1","data":{"fail":"the description server refused the request"}}}});
    s.put("doc", &doc.to_string());
    let r = s.cmd(&["pull", "doc", "s"]).code(2);
    assert_eq!(
        r.stderr,
        "error: test@1 could not read source s: the description server refused the request\nhint: ob kind describe test@1 shows what the kind reads\n"
    );
    let j = s
        .cmd(&["pull", "doc", "--check", "-F", "json"])
        .code(4)
        .json();
    assert_eq!(
        j["sources"][0]["message"],
        "test@1 could not read source s: the description server refused the request"
    );
    let r = s
        .cmd(&[
            "add",
            "doc",
            "n",
            "--kind",
            "test@1",
            "--data",
            r#"{"fail":"no route\u001b[2J"}"#,
        ])
        .code(2);
    assert_eq!(
        r.stderr,
        "error: test@1 could not check the source: no route\\u001b[2J\nhint: ob kind describe test@1 shows what the kind reads\n"
    );
}

#[test]
fn add_refuses_a_taken_key_before_the_check() {
    let s = Session::new();
    s.put("doc", EMPTY);
    s.cmd(&[
        "add",
        "doc",
        "s",
        "--kind",
        "test@1",
        "--data",
        r#"{"a":1}"#,
        "--description",
        "A",
    ])
    .code(0);
    let saved = s.text("doc");
    // Other data is refused: a check that runs nothing is asked what entry
    // the data stands for, and one that fails cannot show it identical.
    let r = s
        .cmd(&[
            "add",
            "doc",
            "s",
            "--kind",
            "test@1",
            "--data",
            r#"{"fail":"sent"}"#,
        ])
        .code(3);
    assert_eq!(
        r.stderr,
        "error: source s already exists; give --replace to replace it\n"
    );
    s.cmd(&[
        "add",
        "doc",
        "s",
        "--kind",
        "test@1",
        "--data",
        r#"{"a":1}"#,
        "--description",
        "B",
    ])
    .code(3);
    let r = s
        .cmd(&[
            "add",
            "doc",
            "s",
            "--kind",
            "test@1",
            "--data",
            r#"{ "a": 1 }"#,
        ])
        .code(0);
    assert_eq!(r.stderr, "no change\n");
    assert_eq!(s.text("doc"), saved);
    // Nothing executes, and nothing is disclosed, for a refused entry.
    s.cmd(&[
        "add", "doc", "x", "--kind", "exec@1", "--data", "null", "--yes",
    ])
    .code(0);
    let r = s
        .cmd(&["add", "doc", "x", "--kind", "exec@1", "--data", "{}"])
        .code(3);
    assert!(
        !r.stderr.contains("Read the test description."),
        "{}",
        r.stderr
    );
    s.cmd(&[
        "add",
        "doc",
        "s",
        "--kind",
        "test@1",
        "--data",
        r#"{"fail":"sent"}"#,
        "--replace",
    ])
    .code(2);
}

#[test]
fn re_adding_the_same_source_is_no_change_even_when_the_kind_rewrites_its_data() {
    // e2e2-provider: data that fetches a description is stored as the
    // description, so the same command again was refused, though the help
    // says an identical source is no change.
    let s = Session::new();
    s.put("doc", EMPTY);
    let fetch = [
        "add",
        "doc",
        "api",
        "--kind",
        "example.openapi@1",
        "--data",
        r#"{"fetch":"https://api.example.com/admin/openapi.json"}"#,
    ];
    s.cmd(&fetch).code(0);
    let saved = s.text("doc");
    let r = s.cmd(&fetch).code(0);
    assert_eq!(r.stderr, "no change\n");
    assert_eq!(s.text("doc"), saved);
    // Data that stands for another entry is still refused, and nothing is
    // written.
    let r = s
        .cmd(&[
            "add",
            "doc",
            "api",
            "--kind",
            "example.openapi@1",
            "--data",
            r#"{"artifact":{}}"#,
        ])
        .code(3);
    assert_eq!(
        r.stderr,
        "error: source api already exists; give --replace to replace it\n"
    );
    assert_eq!(s.text("doc"), saved);
}
#[test]
fn replace_keeps_a_description_the_author_wrote() {
    // e2e2-newcomer: --replace reset a custom description to the kind's.
    let s = Session::new();
    s.put("doc", EMPTY);
    let add = |data: &str, extra: &[&str]| {
        let mut args = vec![
            "add",
            "doc",
            "api",
            "--kind",
            "example.openapi@1",
            "--data",
            data,
            "--replace",
        ];
        args.extend(extra);
        s.cmd(&args).code(0)
    };
    let artifact = r#"{"artifact":{}}"#;
    let fetch = r#"{"fetch":"https://api.example.com/admin/openapi.json"}"#;
    // The kind's own description gives way to the one it derives now.
    add(artifact, &[]);
    let r = add(fetch, &[]);
    assert_eq!(
        s.doc()["sources"]["api"]["description"],
        "Task Manager Admin API 2.0.0",
        "{}",
        r.stderr
    );
    // One the author wrote stays, unless --description gives another.
    add(artifact, &["--description", "Our tasks service"]);
    let r = add(fetch, &[]);
    assert_eq!(
        s.doc()["sources"]["api"]["description"],
        "Our tasks service",
        "{}",
        r.stderr
    );
    assert!(
        r.stderr
            .starts_with("replaced source api (example.openapi@1, Our tasks service, 9 KB)\n")
    );
    add(artifact, &["--description", "Renamed"]);
    assert_eq!(s.doc()["sources"]["api"]["description"], "Renamed");
}
#[test]
fn a_kind_named_without_its_prefix_or_version_is_suggested() {
    // e2e2-newcomer: --kind openapi gave no did-you-mean. e2e3-newcomer: and
    // said "for check" of a kind this ob knows nothing of.
    let s = Session::new();
    s.put("doc", EMPTY);
    for (typed, meant) in [("openapi", "example.openapi@1"), ("test@2", "test@1")] {
        let r = s
            .cmd(&["add", "doc", "api", "--kind", typed, "--data", "{}"])
            .code(3);
        assert_eq!(
            r.stderr,
            format!(
                "error: this ob supports no kind named \"{typed}\"; nothing was written\nhint: did you mean {meant}?\n"
            )
        );
    }
    let r = s
        .cmd(&["add", "doc", "api", "--kind", "unheard.of@9"])
        .code(3);
    assert_eq!(
        r.stderr,
        "error: this ob supports no kind named \"unheard.of@9\"; nothing was written\nhint: ob kind list shows the kinds it supports, and for what\n"
    );
}
#[test]
fn rename_names_the_binding_keys_that_still_spell_the_old_key() {
    // e2e2-provider: operation rename says binding keys keep the old name;
    // source rename did not.
    let s = Session::new();
    s.put(
        "doc",
        &json!({"openbindings":"0.2.0","operations":{"op":{}},"sources":{"httpApi":{"kind":"x@1"}},"bindings":{"op.httpApi":{"operation":"op","source":"httpApi"},"plain":{"operation":"op","source":"httpApi"}}}).to_string(),
    );
    let doc = s.text("doc");
    let r = s.cmd(&["rename", "doc", "httpApi", "restApi"]).code(0);
    // Round four: the hint gives the patch that renames them, as operation
    // rename's does; a new key another binding has, which the move would
    // replace, leaves the names to the author; standard input is <obi>.
    assert_eq!(
        r.stderr,
        "renamed source httpApi to restApi; updated 2 bindings\nhint: binding keys are names, so op.httpApi still says httpApi; to rename it to op.restApi:\n    ob patch doc '[{\"op\":\"move\",\"from\":\"/bindings/op.httpApi\",\"path\":\"/bindings/op.restApi\"}]'\n"
    );
    let r = s.stdin(&["rename", "-", "httpApi", "plain"], &doc).code(0);
    assert!(
        r.stderr.ends_with(
            "to rename it to op.plain:\n    ob patch <obi> '[{\"op\":\"move\",\"from\":\"/bindings/op.httpApi\",\"path\":\"/bindings/op.plain\"}]'\n"
        ),
        "{}",
        r.stderr
    );
    let taken = doc.replace("\"plain\":", "\"op.restApi\":");
    let r = s
        .stdin(&["rename", "-", "httpApi", "restApi"], &taken)
        .code(0);
    assert!(
        r.stderr.ends_with(
            "hint: binding keys are names, so op.httpApi still says httpApi; change it in your editor or with ob patch\n"
        ),
        "{}",
        r.stderr
    );
}
#[test]
fn source_data_that_fails_the_schema_names_each_problem() {
    let s = Session::new();
    s.put("doc", EMPTY);
    let r = s
        .cmd(&[
            "add",
            "doc",
            "s",
            "--kind",
            "example.openapi@1",
            "--data",
            r#"{"fetch":7}"#,
        ])
        .code(2);
    assert_eq!(
        r.stderr.lines().next(),
        Some("error: example.openapi@1: source data does not satisfy the kind's schema")
    );
    assert!(r.stderr.contains("\n  at /"), "{}", r.stderr);
    assert!(
        r.stderr
            .ends_with("hint: ob kind describe example.openapi@1 shows the source-data schema\n")
    );
}

#[test]
fn output_reaches_a_terminal_in_the_order_written() {
    let s = Session::new();
    s.put("tasks.obi.json", SAMPLE);
    let merged = s.merged(&["pull", "tasks.obi.json", "--check"]);
    assert_eq!(
        merged,
        format!(
            "httpApi     example.openapi@1   read in full\n{STALE_CREATE}{STALE_COMPLETE}  current     bindings/listTasks.http\n  would add   operations/deleteTask, bindings/deleteTask.httpApi\nmcpServer   example.mcp@1   skipped: this ob does not support example.mcp@1 for pull\nfound 2 stale entries; a pull would add 1 operation and 1 binding; 1 source skipped\nhint: ob source pull tasks.obi.json httpApi applies the additions\nhint: ob source pull tasks.obi.json httpApi --apply applies every proposal, --apply=<entry> the named ones\n"
        )
    );
    // A dry run's diff comes first on a terminal, then the report that
    // closes the run.
    let merged = s.merged(&["pull", "tasks.obi.json", "httpApi", "--dry-run"]);
    assert!(
        merged.starts_with("--- tasks.obi.json\n+++ tasks.obi.json\n@@"),
        "{merged}"
    );
    assert!(
        merged.contains("\nhttpApi   example.openapi@1   read in full\n"),
        "{merged}"
    );
    s.put("draft.obi.json", DRAFT);
    let merged = s.merged(&["list", "draft.obi.json"]);
    assert!(
        merged.starts_with("warning: draft.obi.json is non-conformant"),
        "{merged}"
    );
}

#[test]
fn report_lines_name_entries_and_say_what_is_left() {
    let s = Session::new();
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"schema":"S","status":"current"},
        {"binding":"b","status":"stale","change":"non-breaking","proposal":{"data":{"t":1}}}]});
    s.put_result(report, json!({}));
    let mut d = s.doc();
    d["schemas"] = json!({"S":true});
    s.put("doc", &d.to_string());
    assert_eq!(
        s.cmd(&["pull", "doc", "s"]).code(0).stderr,
        "s   test@1   read in full\n  stale       bindings/b: new binding data  (proposal, non-breaking)\n  current     schemas/S\nno change; 1 proposal left as it is\nhint: ob source pull doc s --apply applies every proposal, --apply=<entry> the named ones\n"
    );
    let report = json!({"added":[],"exhaustive":true,
        "existing":[{"binding":"b","status":"unmatched","message":"target removed","reasonCode":"gone"}],
        "omitted":[{"status":"conflict","item":"operations/op","existing":"operations/op","offered":{"type":"string"},"reasonCode":"c","message":"different contract"}]});
    s.put_result(report, json!({}));
    assert_eq!(
        s.cmd(&["pull", "doc", "s"]).code(0).stderr,
        // A conflict is a row, as the help says, and its remedy a next
        // step (e2e3-provider C3). It is counted, never "nothing to add"
        // (e2e2-contracts).
        "s   test@1   read in full\n  unmatched   bindings/b: target removed (gone)\n  conflict    operations/op: different contract\nno change; 1 unmatched binding left; 1 conflict left out\nhint: ob binding add doc <binding-key> --operation op --source s --data <data> binds it by hand\nhint: ob source pull doc s --prune removes the unmatched bindings\n"
    );
    let r = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    assert_eq!(
        r.stderr,
        "s   test@1   read in full\n  unmatched   bindings/b: target removed (gone)\n  conflict    operations/op: different contract\nfound 1 unmatched binding and 1 conflict\nhint: ob binding add doc <binding-key> --operation op --source s --data <data> binds it by hand\nhint: ob source pull doc s --prune removes the unmatched bindings\n"
    );
}
#[test]
fn a_check_fails_on_a_conflict_and_every_summary_counts_it() {
    // e2e2-contracts: a conflict alone left a pull saying "nothing to add"
    // and a --check exiting 0, so a CI gate could not catch it.
    let s = Session::new();
    let report = json!({"added":[],"exhaustive":true,
        "existing":[{"binding":"b","status":"current"}],
        "omitted":[{"status":"conflict","item":"operations/op","existing":"operations/op","offered":{"type":"string"},"reasonCode":"c","message":"The source offers different input or output schemas under an existing name."}]});
    s.put_result(report, json!({}));
    let r = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    assert!(r.stderr.contains("\nfound 1 conflict\n"), "{}", r.stderr);
    let j = s
        .cmd(&["pull", "doc", "s", "--check", "-F", "json"])
        .code(1)
        .json();
    assert_eq!(
        j["sources"][0]["report"]["omitted"][0]["status"],
        "conflict"
    );
    for args in [
        vec!["pull", "doc", "s"],
        vec!["pull", "doc", "s", "--dry-run"],
    ] {
        let r = s.cmd(&args).code(0);
        assert!(
            r.stderr.contains("\nno change; 1 conflict left out\n"),
            "{}",
            r.stderr
        );
    }
}

// Round two: STYLE.md (style-audit/INVENTORY.md) and the end-to-end reports.

#[test]
fn an_edit_refuses_a_read_only_document_as_every_edit_does() {
    use std::os::unix::fs::PermissionsExt;
    let s = Session::new();
    let doc = json!({"openbindings":"0.2.0","operations":{"op":{}},"sources":{"s":{"kind":"x@1"}},"bindings":{"b":{"operation":"op","source":"s"}}}).to_string();
    s.put("doc", &doc);
    fs::set_permissions(s.path("doc"), fs::Permissions::from_mode(0o444)).unwrap();
    if fs::OpenOptions::new()
        .write(true)
        .open(s.path("doc"))
        .is_ok()
    {
        // A superuser may write any file; there is nothing to refuse.
        return;
    }
    // The edits seat's storage check: exit 2 and one sentence, also where a
    // source edit commits through the context store.
    for args in [
        vec!["rename", "doc", "s", "t"],
        vec!["remove", "doc", "s", "--cascade"],
    ] {
        assert_eq!(
            s.cmd(&args).code(2).stderr,
            "error: cannot write doc: it is read-only\n",
            "{args:?}"
        );
        assert_eq!(s.text("doc"), doc, "{args:?}");
    }
}

#[test]
fn refusals_name_the_entry_and_the_remedy() {
    let s = Session::new();
    let doc = json!({"openbindings":"0.2.0","operations":{"op":{}},"sources":{"s":{"kind":"x@1"},"t":{"kind":"x@1"}},"bindings":{"b":{"operation":"op","source":"s"},"c":{"operation":"op","source":"s"}}}).to_string();
    s.put("doc", &doc);
    // S4-12, S6-3: the remove refusal every part shares.
    assert_eq!(
        s.cmd(&["remove", "doc", "s"]).code(3).stderr,
        "error: source s is still named by 2 bindings, so nothing was written\n  binding b (at /bindings/b/source)\n  binding c (at /bindings/c/source)\nhint: ob source remove doc s --cascade removes them too\n"
    );
    // S6-1: standard input cannot be read twice, so its placeholder.
    assert_eq!(
        s.stdin(&["remove", "-", "s"], &doc)
            .code(3)
            .stderr
            .lines()
            .last(),
        Some("hint: ob source remove <obi> s --cascade removes them too")
    );
    // S3-2: a key the document holds, plain, and the consequence.
    assert_eq!(
        s.cmd(&["rename", "doc", "s", "t"]).code(3).stderr,
        "error: t already names another source; nothing was written\n"
    );
    let r = s.cmd(&["rename", "doc", "s", "bad/key"]).code(3);
    assert!(
        r.stderr.starts_with("error: \"bad/key\" breaks the name grammar (OBI-04); nothing was written\nhint: a key starts with an ASCII letter"),
        "{}",
        r.stderr
    );
    // S3-3: a suggestion names something that exists, plain.
    assert_eq!(
        s.cmd(&["show", "doc", "ss"]).code(2).stderr,
        "error: no source named \"ss\" in doc\nhint: did you mean s?\n"
    );
    assert_eq!(s.text("doc"), doc);
    // S10: a dry run that changes nothing says so.
    let r = s.cmd(&["rename", "doc", "s", "s", "--dry-run"]).code(0);
    assert_eq!((r.stdout.as_str(), r.stderr.as_str()), ("", "no change\n"));
}

#[test]
fn add_errors_name_the_value_and_the_way_out() {
    let s = Session::new();
    s.put("doc", EMPTY);
    for (args, expected) in [
        (
            vec![
                "add",
                "doc",
                "x",
                "--kind",
                "test@1",
                "--data",
                "@nope.json",
            ],
            "error: --data file nope.json does not exist\n",
        ),
        (
            vec!["add", "doc", "x", "--kind", "test@1", "--data", "{"],
            "error: --data is not JSON: expected a quoted object member name at byte 1\n",
        ),
        (
            vec!["add", "doc", "x"],
            "error: --kind is required without a terminal\nhint: ob source add --help shows the syntax\n",
        ),
        (
            vec!["add", "doc", "x", "--kind", "test@1"],
            "error: --data is required without a terminal\nhint: ob source add --help shows the syntax\n",
        ),
        (
            vec!["add", "https://host/doc", "x", "--kind", "test@1"],
            "error: a URL cannot be edited; give a file or -\nhint: ob source add --help shows the syntax\n",
        ),
        (
            vec![
                "add",
                "doc",
                "x",
                "--kind",
                "private@1",
                "--data",
                "null",
                "--context",
                "@nope.json",
            ],
            "error: --context file nope.json does not exist\n",
        ),
    ] {
        assert_eq!(s.cmd(&args).code(2).stderr, expected, "{args:?}");
    }
    assert_eq!(s.text("doc"), EMPTY);
}

#[test]
fn add_reports_the_entry_as_written_and_where() {
    let s = Session::new();
    s.put("doc", EMPTY);
    let data =
        r#"{"title":"a value long enough that the entry needs more than one line","n":1.50}"#;
    let r = s
        .cmd(&[
            "add", "doc", "s", "--kind", "test@1", "--data", data, "-F", "json",
        ])
        .code(0);
    // S12-5: every add reports where its entry is; S12-1: the patch holds
    // the entry as the document now holds it, every token kept, laid out at
    // its depth in the report.
    assert_eq!(
        r.json()["locations"],
        json!([{"pointer":"/sources/s","line":5,"column":10,"offset":73}])
    );
    assert!(
        r.stdout.contains("\"value\": {\n        \"kind\": \"test@1\",\n        \"data\": {\n          \"title\": \"a value long enough that the entry needs more than one line\",\n          \"n\": 1.50\n        }\n      }\n"),
        "{}",
        r.stdout
    );
}

#[cfg(unix)]
#[test]
fn a_dry_run_says_what_stored_context_the_edit_would_remove() {
    let s = Session::new();
    s.put("doc", EMPTY);
    terminal(&s, "context");
    s.put("ctx", r#"{"token":"test-secret"}"#);
    let record = context_record(&s.path("config/contexts"));
    let replace = [
        "add",
        "doc",
        "p",
        "--kind",
        "private@1",
        "--data",
        "{}",
        "--replace",
        "--context",
        "@ctx",
    ];
    let dry = [&replace[..], &["--dry-run"]].concat();
    let r = s.cmd(&dry).code(0);
    assert!(
        r.stderr.contains(
            "warning: the context stored for source p would be removed; ob context show doc p shows it\n"
        ),
        "{}",
        r.stderr
    );
    let j = s.cmd(&[&dry[..], &["-F", "json"]].concat()).code(0).json();
    assert_eq!(
        (j["applied"].clone(), j["contextRemoved"].clone()),
        (json!(false), json!(true))
    );
    assert!(record.exists());
    let r = s.cmd(&replace).code(0);
    assert!(
        r.stderr.contains("; removed stored context\n"),
        "{}",
        r.stderr
    );
    assert!(!record.exists());
    // Nothing stored, nothing said.
    let r = s.cmd(&dry).code(0);
    assert!(!r.stderr.contains("would be removed"), "{}", r.stderr);
}

#[test]
fn show_lays_out_data_too_long_for_one_line() {
    let s = Session::new();
    let long = "x".repeat(70);
    s.put(
        "doc",
        &json!({"openbindings":"0.2.0","operations":{},"sources":{"s":{"kind":"test@1","data":{"artifact":{"title":long,"n":[1,2]}}}}}).to_string(),
    );
    assert_eq!(
        s.cmd(&["show", "doc", "s"]).code(0).stdout,
        format!(
            "s\n\nKind       test@1\nData       {{\n             \"artifact\": {{\n               \"n\": [1, 2],\n               \"title\": \"{long}\"\n             }}\n           }}\nBindings   -\n"
        )
    );
}

#[test]
fn source_list_names_each_operation_by_the_provider_ob_uses_for_it() {
    let s = Session::new();
    s.put(
        "doc",
        &json!({"openbindings":"0.2.0","operations":{},"sources":{"s":{"kind":"split@1"}}})
            .to_string(),
    );
    assert_eq!(
        s.cmd(&["list", "doc"]).code(0).stdout,
        "KEY   KIND      DESCRIPTION   BINDINGS   SUPPORTED FOR\ns     split@1   -             0          check, pull, invoke\n"
    );
    let j = s.cmd(&["list", "doc", "-F", "json"]).code(0).json();
    let mut expected = serde_json::Map::new();
    for (op, provider) in [
        (openbindings_kind_description::CHECK_SOURCE, "built-in"),
        (openbindings_source_pull::PULL_SOURCE, "built-in"),
        (openbindings_invocation::INVOKE_BINDING, "d_split"),
    ] {
        expected.insert(op.into(), json!({ "provider": provider }));
    }
    assert_eq!(j["sources"][0]["supports"], Value::Object(expected));
}

fn proposal_only_doc() -> Value {
    let additions = json!({"operations":{"new":{"output":{"$ref":"#/schemas/Public"}}},"schemas":{"Public":{"type":"string"},"Only":{"type":"integer"}},"bindings":{"b":{"operation":"new","source":"s"}}});
    let report = json!({"added":[{"binding":"b","operation":"new"}],"exhaustive":true,"existing":[{"binding":"existing","status":"stale","change":"non-breaking","proposal":{"output":{"$ref":"#/schemas/Only"}}}]});
    json!({"openbindings":"0.2.0","operations":{"old":{}},"sources":{"s":{"kind":"test@1","data":{"result":{"additions":additions,"report":report}}}},"bindings":{"existing":{"source":"s","operation":"old"}}})
}

#[test]
fn a_schema_only_a_proposal_needs_comes_only_with_that_proposal() {
    let s = Session::new();
    let doc = proposal_only_doc().to_string();
    s.put("doc", &doc);
    // e2e-newcomer: a pull added a schema nothing referenced. Every addition
    // it writes is named, schemas too.
    let r = s.cmd(&["pull", "doc", "s"]).code(0);
    assert_eq!(
        r.stderr,
        "s   test@1   read in full\n  stale       bindings/existing: declares old's output  (proposal, non-breaking)\n  added       operations/new, bindings/b\n  added       schemas/Public\nadded 1 operation, 1 schema and 1 binding; 1 proposal left as it is\nhint: ob source pull doc s --apply applies every proposal, --apply=<entry> the named ones\n"
    );
    let schemas: Vec<_> = s.doc()["schemas"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert_eq!(schemas, ["Public"]);
    s.put("doc", &doc);
    let r = s
        .cmd(&["pull", "doc", "s", "--apply=bindings/existing"])
        .code(0);
    assert!(
        r.stderr
            .contains("  applied     bindings/existing: declares old's output  (non-breaking)\n")
            && r.stderr
                .contains("  added       schemas/Only, schemas/Public\n"),
        "{}",
        r.stderr
    );
    assert_eq!(
        s.doc()["operations"]["old"]["output"],
        json!({"$ref":"#/schemas/Only"})
    );
}

#[test]
fn add_and_apply_take_the_labels_the_report_shows() {
    let s = Session::new();
    let doc = selective_doc().to_string();
    s.put("doc", &doc);
    s.cmd(&["pull", "doc", "s", "--add", "bindings/b"]).code(0);
    assert_eq!(
        s.doc()["bindings"],
        json!({"b":{"operation":"new","source":"s"}})
    );
    s.put("doc", &doc);
    assert_eq!(
        s.cmd(&["pull", "doc", "s", "--add", "bx"]).code(2).stderr,
        "error: no added binding named \"bx\"\nhint: did you mean b?\n"
    );
    s.put("doc", &proposal_only_doc().to_string());
    assert_eq!(
        s.cmd(&["pull", "doc", "s", "--apply=bindings/existin"])
            .code(2)
            .stderr,
        "error: no proposal named \"bindings/existin\"\nhint: did you mean bindings/existing?\n"
    );
    // e2e2-newcomer: with nothing close, the error lists the proposals there
    // are, as ob invoke lists operations; and the sources, for a source.
    // Round five (e2e4-newcomer C-c): the error says what its list is.
    assert_eq!(
        s.cmd(&["pull", "doc", "s", "--apply=bindings/nope"])
            .code(2)
            .stderr,
        "error: no proposal named \"bindings/nope\"; the pull has 1 proposal\n  bindings/existing\n"
    );
    assert_eq!(
        s.cmd(&["pull", "doc", "nosuch"]).code(2).stderr,
        "error: no source named \"nosuch\" in doc; it has 1 source\n  s\n"
    );
    s.put("doc", EMPTY);
    assert_eq!(
        s.cmd(&["pull", "doc", "nosuch"]).code(2).stderr,
        "error: no source named \"nosuch\" in doc; it has no sources\n"
    );
    s.put_result(
        json!({"added":[],"exhaustive":true,"existing":[{"binding":"b","status":"current"}]}),
        json!({}),
    );
    assert_eq!(
        s.cmd(&["pull", "doc", "s", "--apply=bindings/nope"])
            .code(2)
            .stderr,
        "error: no proposal named \"bindings/nope\"; the pull has no proposals\n"
    );
}

#[test]
fn a_dry_run_heads_its_report_as_a_check_does_and_hints_whole_commands() {
    let s = Session::new();
    s.put_result(
        json!({"added":[],"exhaustive":true,"existing":[
            {"binding":"b","status":"stale","change":"non-breaking","proposal":{"data":{"t":1}}},
            {"binding":"gone","status":"unmatched","message":"target removed","reasonCode":"g"}]}),
        json!({}),
    );
    let mut d = s.doc();
    d["bindings"]["gone"] = json!({"source":"s","operation":"op"});
    s.put("doc", &d.to_string());
    let r = s.cmd(&["pull", "doc", "s", "--dry-run"]).code(0);
    // e2e-provider: nothing was pulled into the document, and the hints
    // name the command to run, not this one again (STYLE S6).
    assert_eq!(
        r.stderr,
        "s   test@1   read in full\n  stale       bindings/b: new binding data  (proposal, non-breaking)\n  unmatched   bindings/gone: target removed (g)\nno change; 1 proposal left as it is; 1 unmatched binding left\nhint: ob source pull doc s --apply applies every proposal, --apply=<entry> the named ones\nhint: ob source pull doc s --prune removes the unmatched bindings\n"
    );
    assert_eq!(r.stdout, "");
    let r = s.cmd(&["pull", "doc", "s", "--prune", "--dry-run"]).code(0);
    assert!(
        r.stderr.contains("  would prune bindings/gone\n"),
        "{}",
        r.stderr
    );
}

#[test]
fn warnings_come_before_the_next_steps() {
    let s = Session::new();
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"binding":"b","status":"stale","change":"breaking","proposal":{"input":false}},
        {"binding":"c","status":"stale","change":"non-breaking","proposal":{"output":{"type":"string"}}},
        {"binding":"d","status":"unmatched","message":"gone","reasonCode":"g"}]});
    let doc = json!({"openbindings":"0.2.0",
        "operations":{"op":{"input":true},"op2":{}},
        "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":report}}},"z":{"kind":"other@1"}},
        "bindings":{"b":{"source":"s","operation":"op"},"c":{"source":"s","operation":"op"},"x":{"source":"z","operation":"op"},"d":{"source":"s","operation":"op2"}}});
    s.put("doc", &doc.to_string());
    // STYLE S2-1: the summary, the warning, then the hints, the --prune
    // hint last. The summary counts what was applied (e2e2-newcomer).
    assert_eq!(
        s.cmd(&["pull", "doc", "s", "--apply"]).code(0).stderr,
        "s   test@1   read in full\n  applied     bindings/c: declares op's output  (non-breaking)\n  stale       bindings/b: op's input: replaces the schema  (proposal, breaking; op is also realized by c, x)\n  unmatched   bindings/d: gone (g)\napplied 1 proposal; 1 proposal left as it is; 1 unmatched binding left\nwarning: the proposal for bindings/c changed op's output, which b, x also realize; check that it still does\nhint: ob source pull doc s --apply=bindings/b applies this breaking change to op\nhint: ob source pull doc s --prune removes the unmatched bindings\n"
    );
}

#[test]
fn plain_apply_leaves_only_a_breaking_proposal_others_rely_on_and_keeps_the_class() {
    // e2e3-provider F1, e2e3-dogfood F1: the hints said --apply applies every
    // proposal, and a breaking change it did apply lost its class once written.
    let s = Session::new();
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"binding":"b","status":"stale","change":"breaking","proposal":{"input":false}},
        {"binding":"c","status":"stale","change":"non-breaking","proposal":{"data":{"t":1}}}]});
    let doc = json!({"openbindings":"0.2.0",
        "operations":{"op":{"input":true},"op2":{}},
        "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":report}}},"z":{"kind":"other@1"}},
        "bindings":{"b":{"source":"s","operation":"op"},"c":{"source":"s","operation":"op2"},"x":{"source":"z","operation":"op"}}});
    s.put("doc", &doc.to_string());
    // x, through another source, realizes op: --apply leaves b, and the
    // hints say exactly that.
    let r = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    assert!(
        r.stderr.ends_with("found 2 stale entries\nhint: ob source pull doc s --apply=bindings/b applies this breaking change to op\nhint: ob source pull doc s --apply applies the other proposals, --apply=<entry> the named ones\n"),
        "{}",
        r.stderr
    );
    // With nothing else relying on op, --apply applies the breaking
    // proposal, and the row and the closing line still say it was breaking.
    let mut d = s.doc();
    d["bindings"].as_object_mut().unwrap().remove("x");
    s.put("doc", &d.to_string());
    let r = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    assert!(
        r.stderr
            .ends_with("hint: ob source pull doc s --apply applies every proposal, --apply=<entry> the named ones\n"),
        "{}",
        r.stderr
    );
    assert_eq!(
        s.cmd(&["pull", "doc", "s", "--apply"]).code(0).stderr,
        "s   test@1   read in full\n  applied     bindings/b: op's input: replaces the schema  (breaking)\n  applied     bindings/c: new binding data  (non-breaking)\napplied 2 proposals (1 breaking)\n"
    );
    assert_eq!(s.doc()["operations"]["op"]["input"], false);
}

#[test]
fn a_passing_check_says_what_it_compared_and_how_to_check_other_data() {
    // e2e3-provider F2: a passing check names what it compared and gives the
    // pipeline for other data, here with no titled form to name, and with
    // <obi> for a document read from standard input (STYLE S6). The route
    // is a purpose, for other data (e2e4-provider F6).
    let s = Session::new();
    s.put_result(
        json!({"added":[],"exhaustive":true,"existing":[{"binding":"b","status":"current"}]}),
        json!({}),
    );
    let r = s
        .stdin(&["pull", "-", "s", "--check"], &s.text("doc"))
        .code(0);
    assert_eq!(
        r.stderr,
        "s   test@1   read in full\n  current     bindings/b\nfound nothing stale, unmatched or in conflict\nhint: the check compared s's bindings with the source data the document holds; to compare them with other data, such as a newer copy of a description, re-add the source first:\n    ob source add - s --kind test@1 --replace --data <data> < <obi> | ob source pull - s --check\n"
    );
}

#[test]
fn a_pull_writes_additions_in_the_order_its_report_lists_them() {
    // e2e3-newcomer C11: the report listed the source's order, and the keys
    // were written in the additions maps' order. J13's operation list shows
    // the source's order.
    let s = Session::new();
    s.put_result(
        json!({"added":[{"binding":"z.b","operation":"zeta"},{"binding":"a.b","operation":"alpha"}],"exhaustive":true,"existing":[{"binding":"b","status":"current"}]}),
        json!({"operations":{"alpha":{},"zeta":{}},"bindings":{"a.b":{"source":"s","operation":"alpha"},"z.b":{"source":"s","operation":"zeta"}}}),
    );
    let r = s.cmd(&["pull", "doc", "s"]).code(0);
    assert!(
        r.stderr.contains("  added       operations/zeta, bindings/z.b\n  added       operations/alpha, bindings/a.b\n"),
        "{}",
        r.stderr
    );
    let doc = openbindings::JsonValue::parse(s.text("doc")).unwrap();
    let keys = |map: &str| -> Vec<String> {
        doc.view()
            .get(map)
            .and_then(|v| v.members())
            .into_iter()
            .flatten()
            .filter_map(|m| m.name.as_str().map(str::to_owned))
            .collect()
    };
    assert_eq!(keys("operations"), ["op", "zeta", "alpha"]);
    assert_eq!(keys("bindings"), ["b", "z.b", "a.b"]);
}

#[test]
fn pull_reports_lay_out_the_role_report() {
    let s = Session::new();
    s.put("doc", &proposal_only_doc().to_string());
    let r = s
        .cmd(&["pull", "doc", "s", "--check", "-F", "json"])
        .code(1);
    // STYLE S12-3: the role's report, every token kept, laid out as the
    // report's own members are.
    assert!(
        r.stdout.contains("      \"report\": {\n        \"added\": [\n          {\n            \"binding\": \"b\",\n            \"operation\": \"new\"\n          }\n        ],\n        \"exhaustive\": true,"),
        "{}",
        r.stdout
    );
}
