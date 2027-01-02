//! Source CLI sessions with test-only SDK role implementations.
use crate::{command_id, commands, loopback::programs, sources, syntax, task_fixture};
#[path = "kinds.rs"]
mod kinds;
#[path = "../journeys/omitted_rename.rs"]
mod omitted_rename;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::TempDir;

const DRAFT: &str = include_str!("../fixtures/validate/draft.obi.json");
const EMPTY: &str = "{\n  \"openbindings\": \"0.2.0\",\n  \"operations\": {}\n}\n";

pub(crate) fn test_registry() -> crate::kinds::Registry {
    kinds::registry()
}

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
        let status = crate::usage_error(
            syntax::refusal(&format!("ob source {sub}"), e),
            &Default::default(),
        )
        .unwrap();
        std::process::exit(i32::from(status));
    }
    assert!(sources::handles(id));
    let mut output = sources::Output::default();
    let warnings = crate::output::Warnings::default();
    let status = sources::execute(id, m, &|_| Ok(kinds::registry()), &mut output, &warnings);
    output
        .emit(
            &mut std::io::stdout().lock(),
            &mut std::io::stderr().lock(),
            &warnings,
        )
        .unwrap();
    std::process::exit(status.code() as i32)
}

struct Session {
    dir: TempDir,
    kind: &'static str,
    /// The comparing a pull may do, in place of ob's own limit.
    steps: Option<usize>,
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
        Self::with_kind(task_fixture::KIND)
    }
    fn with_kind(kind: &'static str) -> Self {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/source-tests");
        fs::create_dir_all(&dir).unwrap();
        Self {
            dir: tempfile::tempdir_in(dir).unwrap(),
            kind,
            steps: None,
        }
    }
    fn sample(&self) -> &'static str {
        task_fixture::document(self.kind)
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
        let reply = self.run(args, input);
        crate::warnings::check(reply.stdout.as_bytes(), reply.stderr.as_bytes());
        reply
    }
    fn run(&self, args: &[&str], input: &str) -> Reply {
        let mut child = self.command(args).spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let raw = String::from_utf8(output.stdout).unwrap();
        let stdout = raw.strip_prefix("\nrunning 1 test\n").unwrap_or(&raw);
        Reply {
            stdout: stdout.into(),
            stderr: String::from_utf8(output.stderr).unwrap(),
            code: output.status.code().unwrap_or(-1),
        }
    }
    fn command(&self, args: &[&str]) -> Command {
        let argv: Vec<_> = ["ob", "source"]
            .into_iter()
            .chain(args.iter().copied())
            .collect();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "source_cases::fixture_cli",
                "--nocapture",
                "--quiet",
            ])
            .envs(self.steps.map(|n| ("OB_TEST_PULL_STEPS", n.to_string())))
            .env(
                "OB_SOURCE_FIXTURE_ARGS",
                serde_json::to_string(&argv).unwrap(),
            )
            .env(task_fixture::KIND_ENV, self.kind)
            .env("OB_CONFIG_DIR", self.path("config"))
            .current_dir(self.dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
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
            .env(task_fixture::KIND_ENV, self.kind)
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
// The kind's class, and beside it what ob compat says of the operation after
// the proposal against before it: an open input that gains a typed property
// refuses a value the old one accepted (e2e2-provider: show both scales).
// Others rely on createTask, so a plain --apply leaves the proposal, and the
// row gives each reason (choice 77).
const STALE_CREATE: &str = "  stale       bindings/createTask.http: the operation's input gained the optional property dueDate (proposal, non-breaking; compat: incompatible with the current createTask; createTask is also realized by createTask.mcp and carries the alias acme.tasks.createTask)\n";
const APPLY_CREATE: &str = "hint: ob source pull tasks.obi.json httpApi --apply=bindings/createTask.http applies this incompatible change to createTask\n";
const APPLY_OTHERS: &str = "hint: ob source pull tasks.obi.json httpApi --apply applies the other proposals, --apply=<entry> the named ones\n";
const STALE_COMPLETE: &str = "  stale       bindings/completeTask.http: target moved to POST /tasks/{id}/done (proposal, non-breaking)\n";
#[test]
fn j11_check_drift() {
    let s = Session::with_kind(task_fixture::RECORDED_KIND);
    s.put("tasks.obi.json", s.sample());
    // The report has one shape in every mode, closed by one line that
    // counts what the check found; each next step is its own hint with its
    // whole command (e2e2: one shape, one wording). A check's text report
    // is its result, so it is on standard output, and its hints stay on
    // standard error (item 30).
    let r = s.cmd(&["pull", "tasks.obi.json", "--check"]).code(1);
    assert_eq!(
        r.stdout,
        format!(
            "httpApi     example.openapi@1   read in full\n{STALE_CREATE}{STALE_COMPLETE}  current     bindings/listTasks.http\n  would add   operations/deleteTask, bindings/deleteTask.httpApi\nmcpServer   example.mcp@1   skipped: this ob does not support example.mcp@1 for pull\nfound 2 stale entries; a pull would add 1 operation and 1 binding; 1 source skipped\n"
        )
    );
    let hints = format!(
        "hint: ob source pull tasks.obi.json httpApi applies the additions\n{APPLY_CREATE}{APPLY_OTHERS}"
    );
    assert_eq!(r.stderr, hints);
    // With -F json, the JSON report is the result, in the text report's
    // place, and standard error keeps only the hints (STYLE S1: -F json
    // changes standard output only).
    let r = s
        .cmd(&["pull", "tasks.obi.json", "httpApi", "--check", "-F", "json"])
        .code(1);
    assert_eq!(r.stderr, hints);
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
    assert_eq!(s.text("tasks.obi.json"), s.sample());
}
/// Choice 74 (item 18; STYLE S10): source add's dry run prints, on
/// standard error, the summary the add would print, in the conditional,
/// with -F json as without; an identical source stays no change.
#[test]
fn a_source_add_dry_run_says_what_it_would_add_or_replace() {
    let s = Session::new();
    let file = "tasks-new.obi.json";
    s.put(file, EMPTY);
    let add = [
        "add",
        file,
        "httpApi",
        "--kind",
        "fixture.openapi@1",
        "--data",
        "-",
    ];
    let would = "would add source httpApi (fixture.openapi@1, Task Manager API 1.4.0, 12 KB)\n";
    let r = s
        .stdin(&[&add[..], &["--dry-run"]].concat(), r#"{"artifact":{}}"#)
        .code(0);
    assert_eq!(r.stderr, would);
    let r = s
        .stdin(
            &[&add[..], &["--dry-run", "-F", "json"]].concat(),
            r#"{"artifact":{}}"#,
        )
        .code(0);
    assert_eq!(r.stderr, would);
    s.stdin(&add, r#"{"artifact":{}}"#).code(0);
    let r = s
        .stdin(&[&add[..], &["--dry-run"]].concat(), r#"{"artifact":{}}"#)
        .code(0);
    assert_eq!(r.stderr, "no change\n");
    let r = s
        .stdin(
            &[&add[..], &["--replace", "--dry-run"]].concat(),
            r#"{"fetch":"https://api.example.com/admin/openapi.json"}"#,
        )
        .code(0);
    assert!(
        r.stderr.starts_with(
            "would replace source httpApi (fixture.openapi@1, Task Manager Admin API 2.0.0, 9 KB)\n"
        ),
        "{}",
        r.stderr
    );
}
#[test]
fn j13_check_embed_pull_exclusions_and_second_source() {
    let s = Session::with_kind(task_fixture::RECORDED_KIND);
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
        "httpApi   example.openapi@1   read in full\n  added       operations/createTask, bindings/createTask.httpApi\n  added       operations/listTasks, bindings/listTasks.httpApi\n  added       operations/completeTask, bindings/completeTask.httpApi\n  added       operations/deleteTask, bindings/deleteTask.httpApi\n  added       schemas/Problem, schemas/Task\nadded 4 operations, 2 schemas and 4 bindings; 1 omitted\nwarning: httpApi: excluded under example.openapi@1 section 3: Webhooks are not callable targets.\n"
    );
    let r = s.cmd(&["pull", file, "httpApi", "-F", "json"]).code(0);
    assert!(
        r.stderr.ends_with("\nno change; 1 omitted\nwarning: httpApi: excluded under example.openapi@1 section 3: Webhooks are not callable targets.\n"),
        "{}",
        r.stderr
    );
    let j = r.json();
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
    // J13: this ob supports example.mcp@1 for nothing, so the add refuses
    // it and gives the way that needs no check, which ob cannot make there
    // either (choice 75, item 42).
    assert_eq!(
        r.stderr,
        "error: this ob supports no kind named \"example.mcp@1\"; nothing was written\nhint: write the entry in your editor, unchecked; this ob cannot check its data\n"
    );
    // Written in the editor as tasks.obi.json's mcpServer is, the source is
    // one the pull refuses when it is named, in the add's words for the
    // same consequence (STYLE S4), while a pull of every source skips it
    // with the cause alone (j11).
    let mut doc: Value = serde_json::from_str(&s.text(file)).unwrap();
    doc["sources"]["mcpServer"] =
        serde_json::from_str::<Value>(s.sample()).unwrap()["sources"]["mcpServer"].clone();
    s.put(file, &doc.to_string());
    let before = s.text(file);
    let r = s.cmd(&["pull", file, "mcpServer"]).code(3);
    assert_eq!(
        (r.stdout.as_str(), r.stderr.as_str()),
        (
            "",
            "error: this ob does not support example.mcp@1 for pull; nothing was written\nhint: ob kind shows the kinds this ob supports, and for what\n"
        )
    );
    assert_eq!(s.text(file), before);
}
/// A kind this ob supports only for invoke, through a delegate an earlier
/// ob registered, cannot be added: adding a source needs the kind's check,
/// and the refusal names the delegate that has none (B-P3 of e2e10).
/// The refusal says so in plain words and its hint gives the route that
/// needs no check (e2e3-ci F10, e2e3-newcomer F2): the entry written in the
/// editor, unchecked, and ob validate --kinds, which checks its data.
#[test]
fn a_kind_supported_only_for_invoke_is_refused_with_the_editor_route() {
    let s = Session::new();
    s.put("doc", EMPTY);
    let r = s
        .cmd(&["add", "doc", "s", "--kind", "invoke@1", "--data", "{}"])
        .code(3);
    assert_eq!(
        r.stderr,
        "error: delegate d_invoke, whose descriptor ob consults for invoke@1, does not check it, but adding a source needs the kind's check; nothing was written\nhint: write it in your editor, unchecked; ob validate --kinds checks its data\n"
    );
    assert_eq!(s.text("doc"), EMPTY);
}
#[test]
fn j16_partial_apply_all_and_repull() {
    let s = Session::with_kind(task_fixture::RECORDED_KIND);
    let file = "tasks.obi.json";
    s.put(file, s.sample());
    // J16's transcript prints "Task Manager API 1.5.0", which no pull result
    // carries: for a live origin, the stored description (1.4.0) is stale, so
    // the header names only how the source was read. The header, rows and
    // closing line are the shape every mode prints (e2e2: one shape); the
    // closing line counts what was added apart from what was applied, and
    // each hint carries its whole command.
    let header = "httpApi   example.openapi@1   read in full\n";
    assert_eq!(
        s.cmd(&["pull", file, "httpApi"]).code(0).stderr,
        format!(
            "{header}{STALE_CREATE}{STALE_COMPLETE}  current     bindings/listTasks.http\n  added       operations/deleteTask, bindings/deleteTask.httpApi\nadded 1 operation and 1 binding; 2 proposals left as they are\n{APPLY_CREATE}{APPLY_OTHERS}"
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
            "{header}  applied     bindings/completeTask.http: target moved to POST /tasks/{{id}}/done (non-breaking)\n{STALE_CREATE}  current     bindings/listTasks.http\n  current     bindings/deleteTask.httpApi\npreflight for completeTask through completeTask.http: unknown whether context is newly required\napplied 1 proposal; 1 proposal left as it is\n{APPLY_CREATE}"
        )
    );
    let doc: Value = serde_json::from_str(&s.text(file)).unwrap();
    assert_eq!(
        doc["bindings"]["completeTask.http"],
        json!({"operation":"completeTask","source":"httpApi","data":{"target":"#/paths/~1tasks~1{id}~1done/post"},"idempotent":true})
    );
    let current = "  current     bindings/createTask.http\n  current     bindings/listTasks.http\n  current     bindings/completeTask.http\n  current     bindings/deleteTask.httpApi\n";
    // Other bindings realize createTask, and ob's own comparison finds the
    // proposal incompatible with it, so --apply leaves it, whatever the kind
    // judges, and --apply=<entry> applies it (choice 77, item 2).
    let others = current.replacen("  current     bindings/createTask.http\n", "", 1);
    assert_eq!(
        s.cmd(&["pull", file, "httpApi", "--apply"]).code(0).stderr,
        format!(
            "{header}{STALE_CREATE}{others}no change; 1 proposal left for --apply=<entry>\n{APPLY_CREATE}"
        )
    );
    assert_eq!(
        s.cmd(&["pull", file, "httpApi", "--apply=bindings/createTask.http"])
            .code(0)
            .stderr,
        format!(
            "{header}  applied     bindings/createTask.http: the operation's input gained the optional property dueDate (non-breaking; compat: incompatible with the current createTask)\n{others}preflight for createTask through createTask.http: unknown whether context is newly required\napplied 1 proposal\nwarning: the proposal for bindings/createTask.http changed createTask's input, which createTask.mcp also realizes and the alias acme.tasks.createTask names; check that the change is right for createTask\n"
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
fn draft_shape_version_and_name_failures() {
    let s = Session::new();
    for raw in [
        "{}{}",
        "[]",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"a":{},"a":{}}}"#,
        r#"{"title":"\ud800"}"#,
    ] {
        let r = s
            .stdin(&["add", "-", "s", "--kind", "empty@1"], raw)
            .code(2);
        // Standard input cannot be read twice: the hint names its placeholder.
        assert!(r.stderr.contains("ob validate '<obi>' lists the findings"));
    }
    s.stdin(&["pull", "-"], r#"{"openbindings":"0.3.0"}"#)
        .code(3);
    s.put("doc", DRAFT);
    s.cmd(&["pull", "doc", "--check"]).code(3);
    s.put("doc", s.sample());
    // A source key that identifies nothing gets the close one, escaped.
    let r = s.cmd(&["pull", "doc", "httpAip", "--check"]).code(2);
    assert!(r.stderr.contains("did you mean httpApi?"), "{}", r.stderr);
    let r = s.cmd(&["pull", "doc", "bad\nkey", "--check"]).code(2);
    assert!(r.stderr.contains(r"bad\nkey"));
    let r = s
        .cmd(&["add", "https://user:secret@host/", "x", "--kind", "empty@1"])
        .code(2);
    assert!(!r.stderr.contains("secret"));
}
#[test]
fn grammar_stdin_and_filters() {
    let s = Session::new();
    // A check's text report is its result, on standard output (item 30).
    let r = s.stdin(&["pull", "-", "--check"], EMPTY).code(0);
    assert_eq!(
        (r.stdout.as_str(), r.stderr.as_str()),
        (
            "no sources to pull in <stdin>\n",
            "hint: add a source with ob source add '<obi>' <source> --from FILE\n"
        )
    );
    // A pull of none is closed as any that changes nothing (A-P7 of e2e10).
    s.put("doc", EMPTY);
    for mode in [&[][..], &["--dry-run"], &["-F", "json"]] {
        let r = s.cmd(&[&["pull", "doc"], mode].concat()).code(0);
        assert_eq!(
            r.stderr,
            "no sources to pull in doc\nno change\nhint: add a source with ob source add doc <source> --from FILE\n",
            "{mode:?}"
        );
    }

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
    // An empty entry, as --apply="$EMPTY" gives, names nothing: it is
    // refused, never read as --apply alone, which applies more.
    let before = s.text("doc");
    s.cmd(&["pull", "doc", "--apply="]).code(2);
    assert_eq!(s.text("doc"), before);
    // Item 32: a context word without @ keeps its error, and the hint says
    // how to read a file without repeating the word.
    for args in [
        vec!["pull", "doc", "--context", "ctx.json"],
        vec![
            "add",
            "doc",
            "t",
            "--kind",
            "test@1",
            "--context",
            "ctx.json",
        ],
    ] {
        assert_eq!(
            s.cmd(&args).code(2).stderr,
            "error: --context takes @FILE or -; context values stay off the command line\nhint: to read a file, put @ before its path\n"
        );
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
            "fixture.openapi@1",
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
        "error: test@1 rejected the source: the description is incomplete (BAD_SOURCE)\nhint: ask the provider for test@1 which source entry to supply\n"
    );
    assert_eq!(s.text("doc"), EMPTY);
    s.put(
        "data",
        r#"{"n":9007199254740993.0000,"tokenSpelling":"\u0041"}"#,
    );
    let j = s
        .cmd(&[
            "add", "doc", "s", "--kind", "test@1", "--data", "@data", "-F", "json",
        ])
        .code(0);
    assert!(j.stdout.contains("9007199254740993.0000"));
    assert!(s.text("doc").contains(r#"\u0041"#));
    assert_eq!(j.json()["added"], json!(["s"]));
    // The author writes a description in the editor, keeping every token.
    let text = s.text("doc");
    assert!(text.contains("\"kind\": \"test@1\","), "{text}");
    s.put(
        "doc",
        &text.replacen(
            "\"kind\": \"test@1\",",
            "\"kind\": \"test@1\", \"description\": \"A\",",
            1,
        ),
    );
    let saved = s.text("doc");
    s.cmd(&["add", "doc", "s", "--kind", "test@1", "--data", "@data"])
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
/// Choice 77 (item 7; e2e9-security M3, e2e9-delegate F15): what executes is
/// told as the kind's words, with the kind, the provider, the job and the
/// source, and a refusal says what it left undone: nothing written, or, for
/// a source a pull of every source skips, that source not run.
#[test]
fn what_executes_is_attributed_and_a_refusal_says_what_it_left_undone() {
    let s = Session::new();
    for (kind, provider) in [("exec@1", "built in"), ("exec@2", "delegate d_exec")] {
        s.put("doc", EMPTY);
        let says = |job: &str| {
            format!(
                "{kind} ({provider}) says of its {job} of source x: Read the test description.\n"
            )
        };
        let refusal = "error: execution was not confirmed; nothing was written\nhint: give --yes to confirm the disclosed execution\n";
        let add = ["add", "doc", "x", "--kind", kind, "--data", "null"];
        let r = s.cmd(&add).code(3);
        assert_eq!(r.stderr, format!("{}{refusal}", says("check")));
        assert_eq!(s.text("doc"), EMPTY);
        let r = s.cmd(&[&add[..], &["--yes"]].concat()).code(0);
        assert!(
            r.stderr
                .starts_with(&format!("{}added source x (", says("check"))),
            "{}",
            r.stderr
        );
        for format in [&[][..], &["-F", "json"]] {
            let pull = ["pull", "doc", "x"];
            let r = s.cmd(&[&pull[..], format].concat()).code(3);
            assert!(r.stdout.is_empty());
            if format.is_empty() {
                assert_eq!(r.stderr, format!("{}{refusal}", says("pull")));
            } else {
                let report = refused_in_json(&r.stderr, &says("pull"));
                assert_eq!(report["code"], "ERR_REFUSED");
                assert_eq!(
                    report["message"],
                    "execution was not confirmed; nothing was written"
                );
                assert_eq!(
                    report["hints"],
                    json!(["give --yes to confirm the disclosed execution"])
                );
            }
        }
        let r = s.cmd(&["pull", "doc", "x", "--yes"]).code(0);
        assert!(
            r.stderr
                .starts_with(&format!("{}x   {kind}   read in full", says("pull"))),
            "{}",
            r.stderr
        );
        // A pull of every source writes what the others give.
        let mut d = s.doc();
        d["sources"]["t"] = json!({"kind":"test@1","data":{"result":{"additions":{"operations":{"new":{}},"bindings":{"new.t":{"operation":"new","source":"t"}}},"report":{"added":[{"binding":"new.t","operation":"new"}],"existing":[],"exhaustive":true}}}});
        s.put("doc", &d.to_string());
        let r = s.cmd(&["pull", "doc", "-F", "json"]).code(4);
        assert_eq!(
            r.stderr,
            format!(
                "{}t   test@1   read in full\n  added       operations/new, bindings/new.t\nx   {kind}   skipped: execution was not confirmed; source x was not run\nadded 1 operation and 1 binding; 1 source skipped\n",
                says("pull")
            )
        );
        assert_eq!(
            r.json()["sources"][1]["message"],
            "execution was not confirmed; source x was not run"
        );
        assert!(s.doc()["operations"].get("new").is_some());
    }
}
#[test]
fn refresh_uses_the_context_guarantees_of_the_provider() {
    let s = Session::with_kind("ledger@1");
    let doc = |kind: &str| {
        json!({"openbindings":"0.2.0","operations":{"read":{}},
        "sources":{"s":{"kind":kind,"data":{}}},"bindings":{"b":{"source":"s","operation":"read"}}})
    };
    let replace = |kind, keep| {
        let mut args = vec![
            "add",
            "doc",
            "s",
            "--kind",
            kind,
            "--data",
            r#"{"restricted":true}"#,
            "--replace",
            "--dry-run",
            "-F",
            "json",
        ];
        if keep {
            args.push("--keep-context");
        }
        s.cmd(&args)
    };

    s.put("doc", &doc("ledger@2").to_string());
    assert!(
        replace("ledger@2", true)
            .code(2)
            .stderr
            .contains("bound destination")
    );
    assert_eq!(
        replace("ledger@2", false).code(0).json()["contextChanges"][0]["status"],
        "unknown"
    );

    s.put("doc", &doc("ledger@1").to_string());
    s.put("ctx", r#"{"saved":true}"#);
    let stored = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "service_cases::service_driver", "--nocapture"])
        .env("OB_CONFIG_DIR", s.path("config"))
        .env(
            "OB_SERVICE_FIXTURE_ARGS",
            json!(["context", "set", "doc", "s", "@ctx"]).to_string(),
        )
        .current_dir(s.dir.path())
        .output()
        .unwrap();
    assert!(
        stored.status.success(),
        "{}",
        String::from_utf8_lossy(&stored.stderr)
    );
    let kept = replace("ledger@1", true).code(0).json();
    assert_eq!(kept["contextKept"], true);
    assert_eq!(kept["contextChanges"][0]["status"], "newly-required");

    s.put("doc", &doc("split@1").to_string());
    let delegated = s
        .cmd(&[
            "add",
            "doc",
            "s",
            "--kind",
            "split@1",
            "--data",
            "null",
            "--replace",
            "--dry-run",
            "-F",
            "json",
        ])
        .code(0);
    assert!(delegated.json().get("contextChanges").is_none());
    assert!(!delegated.stderr.contains("unknown whether context"));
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
            && r.stderr.contains(&format!("--context {}", at("FILE")))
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
    assert!(
        r.stderr
            .contains(&format!("ob context set doc p {}", at("FILE")))
    );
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
/// B-P2 of e2e10 (e2e10-delegate 1): --context given for what a delegate
/// checks or pulls is not sent to it, and source add and source pull say so
/// in invoke's words, once for each delegate, in JSON too. What built-in
/// support pulls in the same run gets it.
#[test]
fn context_given_for_a_delegate_is_warned_of_once() {
    let s = Session::new();
    s.put("doc", EMPTY);
    s.put("ctx", r#"{"token":"test-secret"}"#);
    let warning = |id: &str| {
        format!(
            "warning: --context is not sent to delegate {id}, which acquires its own context\nhint: configure context on delegate {id}\n"
        )
    };
    let add = |key: &str, context: &[&str], more: &[&str]| {
        let add = ["add", "doc", key, "--kind", "delegate@1", "--data", "null"];
        s.cmd(&[&add[..], context, more].concat()).code(0)
    };
    let given = ["--context", "@ctx"];
    for more in [&["--dry-run"][..], &["--dry-run", "-F", "json"], &[]] {
        let r = add("d", &given, more);
        assert_eq!(r.stderr.matches(&warning("d_test")).count(), 1);
        assert!(r.stderr.starts_with(&warning("d_test")), "{}", r.stderr);
    }
    let r = add("e", &[], &[]);
    assert!(!r.stderr.contains("warning: "), "{}", r.stderr);
    let mut doc = s.doc();
    doc["sources"]["p"] = json!({"kind":"private@1","data":null});
    doc["sources"]["q"] = json!({"kind":"pull@1","data":null});
    s.put("doc", &doc.to_string());
    for mode in [&["--check"][..], &["--dry-run"], &["-F", "json"], &[]] {
        let r = s
            .cmd(&[&["pull", "doc"][..], &given, mode].concat())
            .code(0);
        assert!(
            r.stderr
                .starts_with(&format!("{}{}", warning("d_test"), warning("d_pull"))),
            "{mode:?}: {}",
            r.stderr
        );
        assert_eq!(r.stderr.matches("--context is not sent").count(), 2);
    }
    let r = s.cmd(&["pull", "doc", "d", "e", "q"]).code(0);
    assert!(!r.stderr.contains("warning: "), "{}", r.stderr);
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
        format!(
            "ob source add doc p --kind private@1 --data '{{\"origin\":\"https://example.com/a b\"}}' --context {}\n",
            at("FILE")
        )
    );
    let r = s.cmd(&[
        "add",
        "doc",
        "p",
        "--kind",
        "private@1",
        "--data",
        "@data.json",
        "--replace",
    ]);
    let copied = hint(r);
    assert_eq!(
        copied,
        format!(
            "ob source add doc p --kind private@1 --data {} --replace --context {}\n",
            at("data.json"),
            at("FILE")
        )
    );
    // Data read from standard input cannot be read again: a placeholder.
    let r = s.stdin(
        &["add", "doc", "p", "--kind", "private@1", "--data", "-"],
        inline,
    );
    assert_eq!(
        hint(r),
        format!(
            "ob source add doc p --kind private@1 --data '<data>' --context {}\n",
            at("FILE")
        )
    );
    // Every option given is kept, the report's format too.
    let r = s.cmd(&[
        "add",
        "doc",
        "p",
        "--kind",
        "private@1",
        "--data",
        "@data.json",
        "--dry-run",
        "-F",
        "json",
    ]);
    let hinted = hint(r);
    assert_eq!(
        hinted.lines().next().unwrap(),
        format!(
            "ob source add doc p --kind private@1 --data {} --dry-run -F json --context {}",
            at("data.json"),
            at("FILE")
        )
    );
    let report: Value = serde_json::from_str(hinted.lines().last().unwrap()).unwrap();
    assert_eq!(report["code"], "CONTEXT_REQUIRED");
    // The copied command, with a file for @FILE, adds the source. No word
    // of it holds a quote or a space but those that quote a whole word.
    let words: Vec<&str> = copied.trim_end().split(' ').collect();
    assert_eq!(&words[..2], ["ob", "source"]);
    let args: Vec<&str> = words[2..]
        .iter()
        .map(|w| {
            w.strip_prefix('\'')
                .and_then(|w| w.strip_suffix('\''))
                .unwrap_or(w)
        })
        .map(|w| if w == "@FILE" { "@ctx" } else { w })
        .collect();
    s.cmd(&args).code(0);
    assert_eq!(s.doc()["sources"]["p"]["kind"], "private@1");
}
/// `@file`, as a hint gives it: quoted for the shell it is written for, as
/// PowerShell, on Windows, needs a leading `@` to be.
fn at(file: &str) -> String {
    crate::text::shell(&format!("@{file}")).into_owned()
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
    let r = s.cmd(&["pull", "doc", "--check"]).code(0);
    assert!(
        r.stdout.starts_with(
            "d   delegate@1   read in full, through delegate d_test\nt   test@1   read in full\n"
        ),
        "{}",
        r.stdout
    );
}
/// A check that could read no source found nothing out, so its closing line
/// is no all clear; with one read, it says what it found there (STYLE S7;
/// panel g9, S4).
#[test]
fn a_check_that_reads_no_source_says_it_checked_nothing() {
    let s = Session::new();
    let closing = |kinds: &[&str], args: &[&str], code: i32| {
        let sources: serde_json::Map<_, _> = kinds
            .iter()
            .enumerate()
            .map(|(n, kind)| (format!("s{n}"), json!({"kind":kind,"data":null})))
            .collect();
        let doc = json!({"openbindings":"0.2.0","operations":{},"sources":sources});
        s.put("doc", &doc.to_string());
        let r = s.cmd(&[&["pull", "doc"], args].concat()).code(code);
        let report = if args.contains(&"--check") {
            r.stdout
        } else {
            r.stderr
        };
        report.lines().last().unwrap_or_default().to_owned()
    };
    assert_eq!(
        closing(&["unsupported"], &["--check"], 4),
        "checked nothing; 1 source skipped"
    );
    assert_eq!(
        closing(&["unsupported", "other"], &["--check"], 4),
        "checked nothing; 2 sources skipped"
    );
    assert_eq!(
        closing(&["unsupported", "test@1"], &["--check"], 4),
        "found nothing stale, unmatched or in conflict; 1 source skipped"
    );
    assert_eq!(
        closing(&["unsupported"], &[], 4),
        "no change; 1 source skipped"
    );
}
#[test]
fn legacy_data_cannot_clear_an_unassessed_delegated_observation() {
    let s = Session::new();
    let entry = json!({"binding":"b","status":"unassessed","reasonCode":"delegate.mapping",
        "message":"Mapping not assessed.","notices":[{"code":"openbindings.openapi.sequence-record-output-indeterminate",
            "message":"Review the reported difference."}]});
    s.put_result(
        json!({"added":[],"exhaustive":true,"existing":[entry]}),
        json!({}),
    );
    let mut doc = s.doc();
    doc["sources"]["s"]["kind"] = json!("delegate@1");
    doc["sources"]["s"]["x-ob-pull"] = json!({"kept":{"b":"sha256:original"}});
    s.put("doc", &doc.to_string());
    let text = s.cmd(&["pull", "doc", "s", "--check"]).code(4).stdout;
    assert!(!text.contains("saved observation"), "{text}");
    assert!(text.contains("Review the reported difference."), "{text}");
    assert!(
        !text.contains("nothing stale, unmatched or in conflict"),
        "{text}"
    );
    let source = &s
        .cmd(&["pull", "doc", "s", "--check", "-Fjson"])
        .code(4)
        .json()["sources"][0];
    assert_eq!(source["provider"], "d_test");
    assert_eq!(source["report"]["existing"][0], entry);
    assert!(source.get("kept").is_none());
    assert_eq!(s.doc(), doc);
}

#[test]
fn check_reads_the_delegates_assurance_on_an_unassessed_binding() {
    let s = Session::new();
    for (assured, reason, exit) in [
        (true, "delegate.opaque-member", 0),
        (false, "openbindings.openapi.only-unjudged-members", 4),
    ] {
        let mut entry = json!({"binding":"b","status":"unassessed","reasonCode":reason,"message":"One member is opaque."});
        if assured {
            entry["judgedPartsCurrent"] = json!(true);
        }
        s.put_result(
            json!({"added":[],"exhaustive":true,"existing":[entry]}),
            json!({}),
        );
        let mut doc = s.doc();
        doc["sources"]["s"]["kind"] = json!("delegate@1");
        s.put("doc", &doc.to_string());
        let output = s.cmd(&["pull", "doc", "s", "--check"]).code(exit);
        assert!(output.stdout.contains(reason));
        assert_eq!(
            output.stdout.contains("check passes for this binding"),
            assured
        );
        assert!(!output.stderr.contains("--keep="));
        let json = s
            .cmd(&["pull", "doc", "s", "--check", "-F", "json"])
            .code(exit)
            .json();
        let source = &json["sources"][0];
        assert_eq!(source["provider"], "d_test");
        assert_eq!(source["report"]["existing"][0], entry);
        assert_eq!(
            source.get("passedUnassessed"),
            assured.then_some(&json!(["bindings/b"]))
        );
    }
}

#[test]
fn current_bindings_are_checked_the_same_with_or_without_legacy_data() {
    let s = Session::new();
    s.put_result(
        json!({"exhaustive":true,"added":[],"existing":[{"binding":"b","status":"current"}]}),
        json!({}),
    );
    let mut doc = s.doc();
    let check = || {
        s.cmd(&["pull", "doc", "s", "--check", "-Fjson"])
            .code(0)
            .json()
    };
    let clean = check();
    doc["sources"]["s"]["x-ob-pull"] = json!({"kept":{"b":"sha256:original"}});
    s.put("doc", &doc.to_string());
    assert_eq!(check(), clean);
    s.cmd(&["pull", "doc", "s"]).code(0);
    assert_eq!(s.doc(), doc);
}

#[test]
fn legacy_data_cannot_mask_a_kind_refusal_on_an_unassessed_binding() {
    let s = Session::new();
    s.put_result(
        json!({"exhaustive":true,"added":[],"existing":[{
            "binding":"b","status":"unassessed","judgedPartsCurrent":true,
            "reasonCode":"test.opaque","message":"One member is opaque."
        }]}),
        json!({}),
    );
    let mut doc = s.doc();
    doc["bindings"]["b"]["x-unusable"] = json!(true);
    for legacy in [false, true] {
        if legacy {
            doc["sources"]["s"]["x-ob-pull"] = json!({"kept":{"b":"old"}});
        }
        s.put("doc", &doc.to_string());
        let check = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
        assert!(
            check.stdout.contains("found 1 unusable binding"),
            "{}",
            check.stdout
        );
        assert_eq!(s.doc(), doc);
    }
}

#[test]
fn pull_and_check_print_each_delegate_notice_on_a_current_binding() {
    let s = Session::new();
    let notices = json!([
        {"code":"delegate.fact","message":"First source fact.","details":{"target":"alpha"}},
        {"code":"delegate.other","message":"Another source fact."}
    ]);
    let entry = json!({"binding":"b","status":"current","notices":notices});
    s.put_result(
        json!({"exhaustive":true,"added":[],"existing":[entry]}),
        json!({}),
    );
    let mut doc = s.doc();
    doc["sources"]["s"]["kind"] = json!("delegate@1");
    s.put("doc", &doc.to_string());
    for flags in [&[][..], &["--check"][..]] {
        let args = [&["pull", "doc", "s"][..], flags].concat();
        let output = s.cmd(&args).code(0);
        let text = if flags.is_empty() {
            output.stderr
        } else {
            output.stdout
        };
        assert!(text.contains("s   delegate@1   read in full, through delegate d_test"));
        let lines: Vec<_> = text
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("notice"))
            .collect();
        assert_eq!(
            lines,
            [
                "notice      bindings/b: First source fact. (delegate.fact)",
                "notice      bindings/b: Another source fact. (delegate.other)",
            ]
        );
        let json = s
            .cmd(&[args.as_slice(), &["-F", "json"]].concat())
            .code(0)
            .json();
        let source = &json["sources"][0];
        assert_eq!(source["source"], "s");
        assert_eq!(source["report"]["existing"], json!([entry]));
        assert_eq!(source["appliedProposals"], json!([]));
        assert_eq!(s.text("doc"), doc.to_string());
    }
}

#[test]
fn omission_warnings_group_by_code_and_rule_and_keep_each_message() {
    let s = Session::new();
    let omitted = json!([
        {"status":"excluded","rule":"rule 1","message":"First reason.","reasonCode":"same","item":"operations/first"},
        {"status":"excluded","rule":"rule 1","message":"Second reason.","reasonCode":"same","item":"operations/second"},
        {"status":"excluded","rule":"rule 1","message":"First reason.","reasonCode":"same","item":"operations/third"},
        {"status":"excluded","rule":"rule 1","message":"Second reason.","reasonCode":"same","item":"operations/fourth"}
    ]);
    s.put_result(
        json!({"added":[],"exhaustive":true,"omitted":omitted,"existing":[{"binding":"b","status":"current"}]}),
        json!({}),
    );
    let check = s.cmd(&["pull", "doc", "s", "--check"]).code(0);
    assert!(
        check.stderr.starts_with(
            "warning: s: excluded 4 items under rule 1\n  First reason.\n    operations/first\n    operations/third\n  Second reason.\n    operations/second\n    operations/fourth\nhint: "
        ),
        "{}",
        check.stderr
    );
    let details = [
        "operations/first: First reason.",
        "operations/second: Second reason.",
        "operations/third: First reason.",
        "operations/fourth: Second reason.",
    ];
    let report = s
        .run(&["pull", "doc", "s", "--check", "-Fjson"], "")
        .code(0)
        .json();
    assert_eq!(
        report["warnings"],
        json!([{"message":"s: excluded 4 items under rule 1","details":details}])
    );
    assert_eq!(report["sources"][0]["report"]["omitted"], omitted);
}

#[test]
fn omission_warning_details_count_each_unlabelled_item() {
    let s = Session::new();
    let messages = ["Repeated.", "Repeated.", "Different."];
    let omitted = messages.map(|message|
        json!({"status":"excluded","rule":"one rule","message":message,"reasonCode":"same"})
    );
    s.put_result(
        json!({"added":[],"exhaustive":true,"omitted":omitted,"existing":[{"binding":"b","status":"current"}]}),
        json!({}),
    );
    let report = s
        .run(&["pull", "doc", "s", "--check", "-Fjson"], "")
        .code(0);
    assert!(report.stderr.starts_with(
        "warning: s: excluded 3 items under one rule\n  Repeated. (2 items)\n  Different.\nhint: "
    ), "{}", report.stderr);
    assert_eq!(
        report.json()["warnings"],
        json!([{"message":"s: excluded 3 items under one rule","details":messages}])
    );
}

#[test]
fn a_sentence_counts_its_unlabelled_items_beside_its_named_targets() {
    let s = Session::new();
    let omitted = json!([
        {"status":"excluded","rule":"one rule","reasonCode":"same","message":"Repeated."},
        {"status":"excluded","rule":"one rule","reasonCode":"same","message":"Different.","item":"operations/other"},
        {"status":"excluded","rule":"one rule","reasonCode":"same","message":"Repeated.","item":"operations/named"}
    ]);
    s.put_result(
        json!({"added":[],"exhaustive":true,"omitted":omitted,"existing":[{"binding":"b","status":"current"}]}),
        json!({}),
    );
    let report = s
        .run(&["pull", "doc", "s", "--check", "-Fjson"], "")
        .code(0);
    assert!(report.stderr.starts_with(
        "warning: s: excluded 3 items under one rule\n  Repeated. (1 item)\n    operations/named\n  operations/other: Different.\nhint: "
    ), "{}", report.stderr);
    assert_eq!(
        report.json()["warnings"],
        json!([{
            "message":"s: excluded 3 items under one rule",
            "details":["Repeated.", "operations/other: Different.", "operations/named: Repeated."]
        }])
    );
}

#[test]
fn changed_observations_preserve_the_current_judged_parts_assurance() {
    let s = Session::new();
    let entry = json!({"binding":"b","status":"unassessed","reasonCode":"limit","message":"not read","judgedPartsCurrent":true});
    s.put_result(
        json!({"added":[],"exhaustive":true,"existing":[entry]}),
        json!({}),
    );
    let mut original = s.doc();
    original["sources"]["s"]["x-ob-pull"] = json!({"kept":{"b":"sha256:old"}});
    original["schemas"] = json!({"Known":{"type":"string"}});
    for (field, value) in [
        ("message", json!("other")),
        ("reasonCode", json!("gone")),
        ("details", json!({"limit":2})),
        ("references", json!(["schemas/Known"])),
    ] {
        let mut doc = original.clone();
        doc["sources"]["s"]["data"]["result"]["report"]["existing"][0][field] = value;
        s.put("doc", &doc.to_string());
        let check = s
            .cmd(&["pull", "doc", "s", "--check", "-Fjson"])
            .code(0)
            .json();
        let source = &check["sources"][0];
        assert_eq!(source["passedUnassessed"], json!(["bindings/b"]));
        assert_eq!(
            source["report"]["existing"],
            doc["sources"]["s"]["data"]["result"]["report"]["existing"]
        );
        assert!(source.get("kept").is_none());
        assert_eq!(s.doc(), doc);
    }
}

#[test]
fn prune_requires_an_exhaustive_pull_that_reads_what_may_have_moved() {
    let s = Session::new();
    let removed =
        json!({"binding":"b","status":"unmatched","message":"target removed","reasonCode":"gone"});
    for (report, missing) in [
        (
            json!({"added":[],"exhaustive":false,"limitation":{"code":"partial","message":"page unavailable"},"existing":[removed]}),
            "read in part: page unavailable",
        ),
        (
            json!({"added":[],"exhaustive":true,"omitted":[
                {"status":"implementation-unsupported","message":"unsupported protocol","reasonCode":"protocol"},
                {"status":"excluded","rule":"test@1 section 3","message":"not callable","reasonCode":"e"},
                {"status":"implementation-unsupported","item":"operations/up","message":"unsupported body","reasonCode":"body"}],"existing":[removed]}),
            "implementation-unsupported: unsupported protocol\n  implementation-unsupported operations/up: unsupported body",
        ),
        (
            json!({"added":[],"exhaustive":false,"limitation":{"code":"partial","message":"page unavailable"},
                "omitted":[{"status":"implementation-unsupported","item":"operations/up","rule":"test@1 section 2","message":"unsupported body","reasonCode":"body"}],
                "existing":[{"binding":"b","status":"unassessed","message":"missing permission","reasonCode":"auth"}]}),
            "read in part: page unavailable\n  implementation-unsupported operations/up under test@1 section 2: unsupported body",
        ),
    ] {
        s.put_result(report, json!({}));
        let old = s.text("doc");
        s.cmd(&["pull", "doc", "s", "--check"]).code(4);
        // The refusal names what was missing (the pull page), and has no
        // hint where leaving --prune out would add nothing (e2e9-migrator F8).
        let r = s.cmd(&["pull", "doc", "s", "--prune"]).code(3);
        assert_eq!(
            r.stderr,
            format!(
                "error: cannot prune s: pruning needs an exhaustive pull that can read every operation an unmatched binding may have moved to; nothing was written\n  {missing}\nhint: ob source pull doc s --check -F json lists every omission and missing resource before you remove bindings in your editor\n"
            )
        );
        assert_eq!(s.text("doc"), old);
    }
    // An invalid item can be what an unmatched binding moved to, whatever its name. The
    // name of an operation that another binding realizes shows nothing either.
    for (existing, held) in [
        (Some("operations/op"), false),
        (Some("operations/up"), false),
        (None, false),
        (None, true),
        (Some("operations/up"), true),
    ] {
        let mut invalid = json!({"status":"invalid","item":"operations/moved","message":"malformed server","reasonCode":"server"});
        if let Some(existing) = existing {
            invalid["existing"] = json!(existing);
        }
        let mut entries = json!([removed]);
        if held {
            entries
                .as_array_mut()
                .unwrap()
                .push(json!({"binding":"kept","status":"current"}));
        }
        s.put_result(
            json!({"added":[],"exhaustive":true,"existing":entries,"omitted":[invalid]}),
            json!({}),
        );
        let mut doc = s.doc();
        doc["operations"]["up"] = json!({});
        if held {
            doc["bindings"]["kept"] = json!({"operation":"up","source":"s"});
        } else {
            doc["bindings"].as_object_mut().unwrap().remove("kept");
        }
        s.put("doc", &doc.to_string());
        let r = s.cmd(&["pull", "doc", "s", "--prune", "--dry-run"]).code(3);
        assert!(
            r.stderr
                .contains("\n  invalid operations/moved: malformed server\n"),
            "{}",
            r.stderr
        );
    }
    s.put_result(
        json!({"added":[{"binding":"n","operation":"new"}],"exhaustive":false,"limitation":{"code":"partial","message":"page unavailable"},"existing":[removed]}),
        json!({"operations":{"new":{}},"bindings":{"n":{"operation":"new","source":"s"}}}),
    );
    let r = s.cmd(&["pull", "doc", "s", "--prune"]).code(3);
    assert!(
        r.stderr.ends_with(
            "\n  read in part: page unavailable\nhint: ob source pull doc s --check -F json lists every omission and missing resource before you remove bindings in your editor\nhint: omit --prune to keep the additions\n"
        ),
        "{}",
        r.stderr
    );
    s.put_result(
        json!({"added":[{"binding":"n","operation":"new"}],"exhaustive":true,"existing":[removed]}),
        json!({"operations":{"new":{}},"bindings":{"n":{"operation":"new","source":"s"}}}),
    );
    s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    let preview = s
        .cmd(&["pull", "doc", "s", "--prune", "--dry-run", "-F", "json"])
        .code(0);
    assert_eq!(preview.json()["unboundOperations"], json!(["op"]));
    assert!(
        preview
            .stderr
            .contains("\nop would have no bindings left\n")
    );
    assert!(s.doc()["bindings"]["b"].is_object());
    let r = s
        .cmd(&["pull", "doc", "s", "--prune", "-F", "json"])
        .code(0);
    let j = r.json();
    assert_eq!(j["sources"][0]["pruned"], json!(["b"]));
    assert_eq!(j["sources"][0]["appliedAdditions"], json!([]));
    assert_eq!(j["unboundOperations"], json!(["op"]));
    assert!(
        r.stderr.contains("\nop has no bindings left\n"),
        "{}",
        r.stderr
    );
    assert!(s.doc()["operations"]["op"].is_object());
    assert!(s.doc()["operations"].get("new").is_none());
    assert_eq!(s.doc()["bindings"], json!({}));
}
#[test]
fn prune_removes_only_unmatched_bindings_beside_an_unassessed_one() {
    let s = Session::new();
    s.put_result(
        json!({"added":[],"exhaustive":true,"existing":[
            {"binding":"b","status":"unmatched"},
            {"binding":"kept","status":"unassessed","message":"cannot judge","reasonCode":"partial"}
        ]}),
        json!({}),
    );
    let mut doc = s.doc();
    doc["bindings"]["kept"] = doc["bindings"]["b"].clone();
    s.put("doc", &doc.to_string());
    s.cmd(&["pull", "doc", "s", "--check"]).code(4);
    let r = s
        .cmd(&["pull", "doc", "s", "--prune", "-F", "json"])
        .code(0);
    assert_eq!(r.json()["sources"][0]["pruned"], json!(["b"]));
    assert_eq!(r.json()["unboundOperations"], json!([]));
    assert_eq!(s.doc()["bindings"], json!({"kept":doc["bindings"]["kept"]}));
}
#[test]
fn a_multi_source_prune_reports_a_newly_unbound_operation_once() {
    let s = Session::new();
    let report = |key| json!({"added":[],"exhaustive":true,"existing":[{"binding":key,"status":"unmatched"}]});
    s.put_result(report("b"), json!({}));
    let mut doc = s.doc();
    doc["operations"]["alreadyUnbound"] = json!({});
    doc["sources"]["other"] = doc["sources"]["s"].clone();
    doc["sources"]["other"]["data"]["result"]["report"] = report("second");
    doc["bindings"]["second"] = json!({"operation":"op","source":"other"});
    s.put("doc", &doc.to_string());
    let preview = s
        .cmd(&["pull", "doc", "--prune", "--dry-run", "-F", "json"])
        .code(0);
    assert_eq!(preview.json()["unboundOperations"], json!(["op"]));
    assert_eq!(
        preview
            .stderr
            .matches("op would have no bindings left")
            .count(),
        1
    );
    let partial = s
        .cmd(&["pull", "doc", "s", "--prune", "-F", "json"])
        .code(0);
    assert_eq!(partial.json()["unboundOperations"], json!([]));
    assert_eq!(
        s.doc()["bindings"],
        json!({"second":doc["bindings"]["second"]})
    );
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
    // What the run makes is told from what --add leaves out, which a pull
    // without it would add (A-P4 of e2e10, choice 58, STYLE S10).
    let rows = |makes: &str, counted: &str| {
        format!(
            "s   test@1   read in full\n  {makes:<18} operations/new, bindings/b\n  {makes:<18} schemas/Leaf, schemas/Opaque, schemas/Public\n  a pull would add   operations/unrelated, bindings/u\n  a pull would add   bindings/reuse (reused operations/old)\n{counted} 1 operation, 3 schemas and 1 binding\n"
        )
    };
    let r = s
        .cmd(&["pull", "doc", "s", "--add", "b", "--dry-run"])
        .code(0);
    assert_eq!(r.stderr, rows("would add", "would add"));
    let r = s.cmd(&["pull", "doc", "s", "--add", "b"]).code(0);
    assert_eq!(
        r.stderr,
        format!(
            "{}hint: ob source pull doc s applies the additions\n",
            rows("added", "added")
        )
    );
    let d = s.doc();
    assert_eq!(
        d["schemas"].as_object().unwrap().keys().collect::<Vec<_>>(),
        ["Leaf", "Opaque", "Public"]
    );
    assert_eq!(d["bindings"], json!({"b":{"operation":"new","source":"s"}}));
    assert!(d["operations"].get("unrelated").is_none());
    // An offered operation with the existing one's schemas is reused: its
    // binding is written, and the report has no withheld member (choice 69
    // removed --no-reuse).
    s.put("doc", &doc);
    s.cmd(&["pull", "doc", "s", "--no-reuse"]).code(2);
    let j = s.cmd(&["pull", "doc", "s", "-F", "json"]).code(0).json();
    assert!(j["sources"][0].get("withheld").is_none(), "{j}");
    assert_eq!(
        s.doc()["bindings"]["reuse"],
        json!({"source":"s","operation":"old"})
    );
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
/// Additions whose keys a JSON Pointer escapes: a reference spells `K/Def`
/// as `K~1Def`, the literal key `K~1Def` as `K~01Def`, and `T~Chain` as
/// `T~0Chain`. `K/Def` reaches `Leaf` through `T~Chain`; nothing needs
/// `Spare`. The binding `<op>.s` adds `op`, whose output refers to `target`,
/// and `o` adds `other`, which refers to nothing.
fn escaped_doc(op: &str, target: &str) -> Value {
    let binding = format!("{op}.s");
    let mut additions = json!({
        "operations":{"other":{}},
        "schemas":{"K/Def":{"$ref":"#/schemas/T~0Chain"},"T~Chain":{"items":{"$ref":"#/schemas/Leaf"}},"Leaf":{"type":"string"},"K~1Def":{"type":"integer"},"Spare":{"type":"boolean"}},
        "bindings":{"o":{"operation":"other","source":"s"}}});
    additions["operations"][op] = json!({"output":{"$ref":target}});
    additions["bindings"][binding.as_str()] = json!({"operation":op,"source":"s"});
    let report = json!({"added":[{"binding":binding,"operation":op},{"binding":"o","operation":"other"}],"exhaustive":true});
    json!({"openbindings":"0.2.0","operations":{"old":{}},"sources":{"s":{"kind":"test@1","data":{"result":{"additions":additions,"report":report}}}}})
}
const ESCAPED_OFFERS: [&str; 5] = ["K/Def", "K~1Def", "Leaf", "Spare", "T~Chain"];
/// The keys of one of `doc`'s maps, sorted.
fn keys(doc: &Value, map: &str) -> Vec<String> {
    let mut keys: Vec<_> = doc[map]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, _)| key.clone())
        .collect();
    keys.sort();
    keys
}
/// A schema reference is a JSON Pointer, which spells `/` in a key as `~1`
/// and `~` as `~0`. The pull writes the schema a reference resolves to and
/// what that refers to in turn, from an operation under an escaped key too,
/// and leaves every other offer as unneeded, the key a pointer read without
/// unescaping would name among them: whether --add names the binding or the
/// pull adds every binding.
#[test]
fn escaped_references_bring_the_schemas_they_resolve_to() {
    let s = Session::new();
    for (op, target, expected) in [
        ("new", "#/schemas/Leaf", &["Leaf"][..]),
        ("a/b", "#/schemas/Leaf", &["Leaf"][..]),
        ("new", "#/schemas/T~0Chain", &["Leaf", "T~Chain"][..]),
        ("new", "#/schemas/K~1Def", &["K/Def", "Leaf", "T~Chain"][..]),
        ("a/b", "#/schemas/K~1Def", &["K/Def", "Leaf", "T~Chain"][..]),
        ("new", "#/schemas/K~01Def", &["K~1Def"][..]),
    ] {
        let binding = format!("{op}.s");
        for named in [false, true] {
            s.put("doc", &escaped_doc(op, target).to_string());
            let mut args = vec!["pull", "doc", "s"];
            if named {
                args.extend(["--add", binding.as_str()]);
            }
            let r = s.cmd(&args);
            let case = format!(
                "{op} refers to {target}, named: {named}\n{}{}",
                r.stdout, r.stderr
            );
            assert_eq!(r.code, 0, "{case}");
            let d = s.doc();
            assert_eq!(keys(&d, "schemas"), expected, "{case}");
            assert_eq!(
                d["operations"][op]["output"],
                json!({"$ref": target}),
                "{case}"
            );
            let mut operations = vec!["old", op];
            let mut bindings = vec![binding.as_str()];
            if !named {
                operations.push("other");
                bindings.push("o");
            }
            operations.sort();
            bindings.sort();
            assert_eq!(keys(&d, "operations"), operations, "{case}");
            assert_eq!(keys(&d, "bindings"), bindings, "{case}");
            let mut warned: Vec<_> = r
                .stderr
                .lines()
                .filter_map(|line| line.strip_prefix("warning: s returned "))
                .filter_map(|line| {
                    line.strip_suffix(
                        ", which no added binding or proposal needs; it was not written",
                    )
                })
                .collect();
            warned.sort();
            let unneeded: Vec<_> = ESCAPED_OFFERS
                .into_iter()
                .filter(|key| !expected.contains(key))
                .map(|key| format!("schemas/{key}"))
                .collect();
            assert_eq!(warned, unneeded, "{case}");
        }
    }
}
/// A proposal --apply names brings the escaped schema its reference
/// resolves to, with what that refers to, and no other offer.
#[test]
fn an_applied_proposal_brings_the_escaped_schema_it_refers_to() {
    let s = Session::new();
    for (target, expected) in [
        ("#/schemas/Leaf", &["Leaf"][..]),
        ("#/schemas/T~0Chain", &["Leaf", "T~Chain"][..]),
        ("#/schemas/K~1Def", &["K/Def", "Leaf", "T~Chain"][..]),
        ("#/schemas/K~01Def", &["K~1Def"][..]),
    ] {
        let mut doc = escaped_doc("new", "#/schemas/Spare");
        doc["bindings"] = json!({"existing":{"source":"s","operation":"old"}});
        doc["sources"]["s"]["data"]["result"]["report"]["existing"] = json!([{"binding":"existing","status":"stale","change":"non-breaking","proposal":{"output":{"$ref":target}}}]);
        s.put("doc", &doc.to_string());
        let r = s.cmd(&["pull", "doc", "s", "--apply=bindings/existing"]);
        let case = format!("proposal refers to {target}\n{}{}", r.stdout, r.stderr);
        assert_eq!(r.code, 0, "{case}");
        let d = s.doc();
        assert_eq!(
            d["operations"]["old"]["output"],
            json!({"$ref": target}),
            "{case}"
        );
        assert_eq!(keys(&d, "schemas"), expected, "{case}");
        assert_eq!(keys(&d, "operations"), ["old"], "{case}");
        assert_eq!(keys(&d, "bindings"), ["existing"], "{case}");
    }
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
    // A source entry's proposal waits for its own --apply=<entry> (choice
    // 79).
    let j = s
        .cmd(&["pull", "doc", "s", "--apply", "--dry-run", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(j["sources"][0]["appliedProposals"], json!([]));
    let j = s
        .cmd(&[
            "pull",
            "doc",
            "s",
            "--apply=sources/s",
            "--dry-run",
            "-F",
            "json",
        ])
        .code(0)
        .json();
    assert_eq!(j["sources"][0]["appliedProposals"], json!(["sources/s"]));
    assert_eq!(
        j["contextChanges"],
        json!([{
            "source":"s","operation":"op","binding":"b","status":"unknown"
        }])
    );
    // The kind gives a schema of the data the proposal removes (B-P5 of
    // e2e10), as it gives none of a binding's.
    assert_eq!(
        j["warnings"],
        json!([{"message":"sources/s: the pull would write no source data, which test@1's schema asks for","details":["source data is missing (at /sources/s)"]}])
    );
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
    let source = |binding: &str, value: Value| json!({"kind":"test@1","data":{"result":{"additions":{},"report":{"added":[],"exhaustive":true,"existing":[{"binding":binding,"status":"current","references":["schemas/Item"]},{"schema":"Item","status":"stale","change":"dangerous","proposal":{"schema":value}}]}}}});
    let doc = json!({"openbindings":"0.2.0","operations":{"op":{}},"bindings":{"ba":{"source":"a","operation":"op"},"bb":{"source":"b","operation":"op"}},"schemas":{"Item":{"type":"integer"}},"sources":{"a":source("ba", json!(true)),"b":source("bb", json!(false))}});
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

    let mut outside = doc;
    outside.as_object_mut().unwrap().remove("bindings");
    for source in ["a", "b"] {
        outside["sources"][source]["data"]["result"]["report"]["existing"]
            .as_array_mut()
            .unwrap()
            .remove(0);
    }
    s.put("doc", &outside.to_string());
    let result = s.cmd(&["pull", "doc", "--apply=schemas/Item"]).code(0);
    assert!(result.stderr.contains("schemas/Item was left as it is because the proposals from a and b are outside what the document binds"), "{}",result.stderr);
    assert!(!result.stderr.contains("is contested"));
    assert_eq!(s.doc(), outside);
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
        let task = if args[0] == "add" {
            "check of source new"
        } else {
            "pull of source s"
        };
        assert_eq!(
            reply.stderr,
            format!(
                "error: test@1 cancelled the {task}\nhint: run the command again when the provider is ready\n"
            )
        );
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
    // A result that leaves an existing binding unreported is not one ob
    // can use: the source could not be read (exit 2), and nothing changes.
    s.put_result(json!({"exhaustive":true,"added":[]}), json!({}));
    let original = s.text("doc");
    let r = s.cmd(&["pull", "doc", "s"]).code(2);
    assert_eq!(
        r.stderr,
        "error: test@1 could not read source s: its pull result does not report each binding of source s that the document has\nhint: check the source with ob validate --kinds and report the result to the kind provider\n"
    );
    assert_eq!(s.text("doc"), original);
}
/// A delegate's pull answer that contradicts the document is worded as one
/// that fails the operation's output schema is (choice 73): the kind, the
/// source and the delegate, what the answer gets wrong, where in the answer,
/// and the registration to look at. A source named by <key> could not be
/// read (exit 2); a bare pull skips it, as unreadable (exit 4).
#[test]
fn a_delegate_answer_that_contradicts_the_document_names_where() {
    let s = Session::new();
    let put = |additions: Value, added: Value| {
        let result =
            json!({"additions":additions,"report":{"exhaustive":true,"added":added,"existing":[]}});
        let doc = json!({"openbindings":"0.2.0","operations":{},"sources":{"d":{"kind":"delegate@1","data":{"result":result}}}});
        s.put("doc", &doc.to_string());
    };
    let head = "delegate@1 could not read source d through delegate d_test: its openbindings.source-puller.pullSource answer";
    let hint = "hint: ask the owner of d_test to correct its openbindings.source-puller.pullSource answer\n";
    // The report names a binding the additions do not hold.
    put(
        json!({}),
        json!([{"binding":"ghost.d","operation":"ghost"}]),
    );
    let original = s.text("doc");
    let named = s.cmd(&["pull", "doc", "d"]).code(2);
    let why = "does not report each binding it adds exactly once (at /report/added/0)";
    assert_eq!(named.stderr, format!("error: {head} {why}\n{hint}"));
    assert_eq!(s.text("doc"), original);
    let bare = s.cmd(&["pull", "doc", "--check"]).code(4);
    assert_eq!(bare.stderr, "");
    assert_eq!(
        bare.stdout,
        format!("d   delegate@1   skipped: {head} {why}\nchecked nothing; 1 source skipped\n")
    );
    let j = s.cmd(&["pull", "doc", "-F", "json"]).code(4).json();
    assert_eq!(j["sources"][0]["skipped"], "unreadable");
    assert_eq!(j["sources"][0]["message"], format!("{head} {why}"));
    // A binding of another source, located at its report row.
    put(
        json!({"operations":{"op":{}},"bindings":{"op.x":{"operation":"op","source":"x"}}}),
        json!([{"binding":"op.x","operation":"op"}]),
    );
    assert_eq!(
        s.cmd(&["pull", "doc", "d"]).code(2).stderr,
        format!(
            "error: {head} adds a binding that does not name source d (at /report/added/0)\n{hint}"
        )
    );
    // Additions under which the document would break a rule it met: a
    // refusal, as the pull page's exit 3 row says ("a result that would
    // break a rule"), worded as ob's guard words any such change, and never
    // skipped by a bare pull.
    put(
        json!({"operations":{"op":{"input":{"type":"nonsense"}}},"bindings":{"op.d":{"operation":"op","source":"d"}}}),
        json!([{"binding":"op.d","operation":"op"}]),
    );
    let original = s.text("doc");
    let broken = s.cmd(&["pull", "doc", "d"]).code(3);
    let head = "error: the pull of source d introduces";
    let hint = "hint: ob delegate list shows registration d_test\n";
    let met = "a rule the document met, so nothing was written";
    assert_eq!(
        broken.stderr,
        format!(
            "{head} a violation of OBI-10, {met}\n  doc after the pull: OBI-10: the value of the type keyword does not satisfy the JSON Schema 2020-12 meta-schema (at /operations/op/input/type)\n{hint}"
        )
    );
    assert_eq!(s.text("doc"), original);
    s.cmd(&["pull", "doc", "--check"]).code(3);
    assert_eq!(s.text("doc"), original);
    // Every finding that caused it follows (R7), and every rule's: a
    // delegate author sees where (e2e9-delegate F7). A finding's hint
    // follows it, and -q prints none.
    put(
        json!({"operations":{"op":{"input":{"$ref":"#/schemas/Nope"},"tagz":1,"output":{"$ref":"#/schemas/Tsk"}}},"schemas":{"Task":{}},"bindings":{"op.d":{"operation":"op","source":"d"}}}),
        json!([{"binding":"op.d","operation":"op"}]),
    );
    let r = s.cmd(&["pull", "doc", "d", "--check"]).code(3);
    let head = format!(
        "{head} violations of OBI-02, OBI-12, rules the document met, so nothing was written\n"
    );
    let at = "  doc after the pull: ";
    let (nope, tsk, tagz) = (
        "OBI-12: \"#/schemas/Nope\" identifies no schema (at /operations/op/input/$ref)\n",
        "OBI-12: \"#/schemas/Tsk\" identifies no schema (at /operations/op/output/$ref)\n",
        "OBI-02: \"tagz\" is not a field OpenBindings defines for an operation (at /operations/op/tagz)\n",
    );
    assert_eq!(
        r.stderr,
        format!(
            "{head}{at}{nope}{at}{tsk}hint: did you mean #/schemas/Task?\n{at}{tagz}hint: did you mean tags?\nhint: a field of your own is an extension, named with x- (spec §12), such as /operations/op/x-tagz\n{hint}"
        )
    );
    let r = s.cmd(&["pull", "doc", "d", "--check", "-q"]).code(3);
    assert_eq!(r.stderr, format!("{head}{at}{nope}{at}{tsk}{at}{tagz}"));
}

/// R11, choice 76: a check with -q prints nothing on either stream and
/// answers through the exit status; an error keeps its line and details,
/// since it is no answer, without its hint; and without --check there is
/// no question whose answer the status would be, so -q is refused.
#[test]
fn a_quiet_check_answers_through_the_exit_status() {
    let s = Session::new();
    let check = |status: i32, args: &[&str], stderr: &str| {
        for format in [&[][..], &["-F", "json"]] {
            let r = s
                .cmd(&[&["pull", "doc", "--check", "-q"], args, format].concat())
                .code(status);
            assert!(r.stdout.is_empty());
            if matches!(status, 2 | 3) && !format.is_empty() {
                let report: Value = serde_json::from_str(&r.stderr).unwrap();
                let code = if status == 3 {
                    "ERR_REFUSED"
                } else {
                    "ERR_USAGE"
                };
                assert_eq!(report["code"], code);
                assert_eq!(report["mayHaveTakenEffect"], false);
                let mut text = stderr
                    .trim_end()
                    .strip_prefix("error: ")
                    .unwrap()
                    .split("\n  ");
                assert_eq!(report["message"], text.next().unwrap());
                let details = text.collect::<Vec<_>>();
                if !details.is_empty() {
                    assert_eq!(report["details"], json!(details));
                }
            } else {
                assert_eq!(r.stderr, stderr);
            }
        }
    };
    s.put_result(
        json!({"added":[],"exhaustive":true,"existing":[{"binding":"b","status":"current"}]}),
        json!({}),
    );
    check(0, &[], "");
    check(
        2,
        &["nosuch"],
        "error: no source named \"nosuch\" in doc; it has 1 source\n  s\n",
    );
    // The did-you-mean is a hint, and -q prints none.
    check(2, &["ss"], "error: no source named \"ss\" in doc\n");
    s.put_result(
        json!({"added":[],"exhaustive":true,"existing":[{"binding":"b","status":"stale","change":"non-breaking","proposal":{"data":1}}]}),
        json!({}),
    );
    check(1, &[], "");
    s.put_result(
        json!({"added":[],"exhaustive":true,"existing":[{"binding":"b","status":"unassessed","reasonCode":"limit","message":"not read"}]}),
        json!({}),
    );
    check(4, &[], "");
    // A skipped source, and one whose pull executes, which nothing confirms.
    s.put(
        "doc",
        &json!({"openbindings":"0.2.0","operations":{},"sources":{"e":{"kind":"empty@1"},"x":{"kind":"exec@1","data":null}}})
            .to_string(),
    );
    check(4, &[], "");
    check(4, &["--yes"], "");
    check(0, &["x", "--yes"], "");
    check(
        3,
        &["x"],
        "error: execution was not confirmed; nothing was written\n",
    );
    let before = s.text("doc");
    for args in [&[][..], &["--dry-run"], &["--apply"]] {
        let r = s.cmd(&[&["pull", "doc", "-q"], args].concat()).code(2);
        assert_eq!(
            (r.stdout.as_str(), r.stderr.as_str()),
            (
                "",
                "error: ob source pull takes -q only with --check\nhint: ob source pull --help shows the syntax\n"
            )
        );
    }
    assert_eq!(s.text("doc"), before);
}
/// -q answers nothing for the user: a pull that executes still asks, saying
/// what it runs, and so does one that needs context; nothing else prints.
#[test]
fn a_quiet_check_still_asks_what_it_must() {
    let s = Session::new();
    s.put(
        "doc",
        &json!({"openbindings":"0.2.0","operations":{},"sources":{"e":{"kind":"exec@1","data":null},"p":{"kind":"private@1","data":null}}})
            .to_string(),
    );
    terminal(&s, "quiet");
}
/// A document with the source x of a kind that can start programs, the program that its
/// pull starts, and what else its data has. The pull adds an operation.
fn with_program(program: &[&str], more: Value) -> (Session, Value) {
    let s = Session::with_kind(kinds::STARTS_KIND);
    let write = "import sys\nopen('ran', 'a').write(sys.argv[1] + '\\n')\n";
    s.put("run.py", write);
    let added = json!({"additions":{"operations":{"new":{}},"bindings":{"new.x":{"operation":"new","source":"x"}}},
        "report":{"added":[{"binding":"new.x","operation":"new"}],"existing":[],"exhaustive":true}});
    let mut data = json!({"program": program, "result": added});
    if program.is_empty() {
        data.as_object_mut().unwrap().remove("program");
    }
    for (name, value) in more.as_object().unwrap() {
        data[name] = value.clone();
    }
    let doc = json!({"openbindings":"0.2.0","operations":{},"sources":{"x":{"kind":kinds::STARTS_KIND,"data":data}}});
    s.put("doc", &doc.to_string());
    (s, doc)
}
/// What a person sees before the pull of x starts Python with these words.
fn program_shown(s: &Session, words: &str) -> String {
    format!(
        "the pull of source x runs a program on this computer:\n  {} {words}\n  in {}\n  with all of ob's environment variables\n  with no input\n",
        programs::python().display(),
        programs::real(s.dir.path()).display()
    )
}
/// The report of a pull that nobody confirmed, on the last line of what ob said. Before it
/// comes only what was shown and the hint, which ob also gives in words unless -q is there.
fn refused_in_json(said: &str, shown: &str) -> Value {
    let report = said.lines().last().unwrap();
    let hint = "hint: give --yes to confirm the disclosed execution";
    assert_eq!(said, format!("{shown}{hint}\n{report}\n"));
    serde_json::from_str(report).unwrap()
}
/// The programs that ob allowed, and those that ran.
fn started(s: &Session) -> [Vec<String>; 2] {
    ["starts", "ran"].map(|file| {
        let all = fs::read_to_string(s.path(file)).unwrap_or_default();
        all.lines().map(Into::into).collect()
    })
}
/// ob asks about the exact program and not about the kind, also for a file of the
/// person's own, and starts none without a yes. A call of the same file asks nothing.
#[test]
fn a_pull_shows_the_program_that_it_starts_and_needs_a_yes() {
    let refusal = "error: execution was not confirmed; nothing was written\nhint: give --yes to confirm the disclosed execution\n";
    let report = json!({"formatVersion":1,"code":"ERR_REFUSED","message":"execution was not confirmed; nothing was written","mayHaveTakenEffect":false,"source":"x","hints":["give --yes to confirm the disclosed execution"]});
    let (s, _) = with_program(&["run.py", "one"], json!({"insists":true}));
    let shown = program_shown(&s, "run.py one");
    let before = s.text("doc");
    let r = s.cmd(&["pull", "doc", "x"]).code(3);
    assert_eq!(r.stderr, format!("{shown}{refusal}"));
    // A check starts it as well, and -q leaves only the refusal.
    let r = s.cmd(&["pull", "doc", "x", "--check", "-q"]).code(3);
    assert_eq!(r.stderr, refusal.split_inclusive('\n').next().unwrap());
    let r = s.cmd(&["pull", "doc", "x", "-F", "json"]).code(3);
    assert!(r.stdout.is_empty());
    assert_eq!(refused_in_json(&r.stderr, &shown), report);
    let r = s
        .cmd(&["pull", "doc", "x", "--check", "-q", "-F", "json"])
        .code(3);
    assert_eq!(serde_json::from_str::<Value>(&r.stderr).unwrap(), report);
    assert_eq!(started(&s), [vec![], Vec::<String>::new()]);
    assert_eq!(s.text("doc"), before);

    let r = s.cmd(&["pull", "doc", "x", "--yes"]).code(0);
    let rest = r.stderr.strip_prefix(&shown).unwrap();
    assert!(rest.starts_with("x   exec@3   read in full\n"), "{rest}");
    // What was shown is what ran, once.
    let file = programs::python().display().to_string();
    let ran = [vec![format!("{file} run.py one")], vec!["one".to_owned()]];
    assert_eq!(started(&s), ran);
    assert!(s.doc()["operations"].get("new").is_some());
}
#[test]
fn a_pull_of_a_source_that_starts_no_program_asks_nothing() {
    let (s, _) = with_program(&[], json!({}));
    let r = s.cmd(&["pull", "doc", "x"]).code(0);
    assert!(
        r.stderr.starts_with("x   exec@3   read in full\n"),
        "{}",
        r.stderr
    );
    assert!(s.doc()["operations"].get("new").is_some());
}
#[test]
fn a_pull_of_every_source_skips_the_one_whose_program_may_not_run() {
    let (s, mut doc) = with_program(&["run.py", "one"], json!({}));
    doc["sources"]["t"] = json!({"kind":"test@1","data":{"result":{"additions":{"operations":{"other":{}},"bindings":{"other.t":{"operation":"other","source":"t"}}},"report":{"added":[{"binding":"other.t","operation":"other"}],"existing":[],"exhaustive":true}}}});
    s.put("doc", &doc.to_string());
    let r = s.cmd(&["pull", "doc", "-F", "json"]).code(4);
    let sources = r.json()["sources"].clone();
    let skipped = sources
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["source"] == "x");
    assert_eq!(
        skipped.unwrap()["message"],
        "execution was not confirmed; source x was not run"
    );
    let operations = &s.doc()["operations"];
    assert!(operations.get("other").is_some() && operations.get("new").is_none());
    assert_eq!(started(&s)[0], Vec::<String>::new());
}
/// A document whose source x ob pulls once more in the same command, after it applied the
/// proposal. That time the kind starts the program with the words `after`.
fn with_program_again(program: &[&str], after: &[&str]) -> Session {
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"binding":"b","status":"current","references":["schemas/Free"]},
        {"schema":"Free","status":"stale","change":"non-breaking","proposal":{"schema":{"type":"string"}}}],
        "omitted":[{"status":"conflict","item":"operations/p","existing":"schemas/Free","offered":{"type":"string"},"reasonCode":"c","message":"another shape"}]});
    let settled = json!({"added":[],"exhaustive":true,"existing":[
        {"binding":"b","status":"current","references":["schemas/Free"]},
        {"schema":"Free","status":"current"}]});
    let more = json!({"result":{"additions":{},"report":report},
        "settled":{"additions":{},"report":settled},
        "after":after});
    let (s, mut doc) = with_program(program, more);
    doc["operations"] = json!({"op":{}});
    doc["schemas"] = json!({"Free":{"type":"integer"}});
    doc["bindings"] = json!({"b":{"source":"x","operation":"op"}});
    s.put("doc", &doc.to_string());
    s
}
const PULLS_TWICE: [&str; 5] = ["pull", "doc", "x", "--apply=schemas/Free", "--yes"];
/// It starts the same program without a word, and shows another one.
#[test]
fn a_pull_made_again_shows_a_program_only_if_it_is_another_one() {
    for (after, other) in [("one", false), ("two", true)] {
        let s = with_program_again(&["run.py", "one"], &["run.py", after]);
        let r = s.cmd(&PULLS_TWICE).code(0);
        assert_eq!(s.doc()["schemas"]["Free"]["type"], "string");
        assert_eq!(started(&s)[1], ["one", after]);
        let mut shown = program_shown(&s, "run.py one");
        if other {
            shown += &program_shown(&s, "run.py two");
        }
        let rest = r.stderr.strip_prefix(&shown);
        let rest = rest.unwrap_or_else(|| panic!("{}", r.stderr));
        assert!(!rest.contains("runs a program"), "{rest}");
    }
    // Another value of a variable is another program too, though nobody sees the value.
    for (second, shown) in [("NOTE=note-1", 1), ("NOTE=note-2", 2)] {
        let [first, after] = ["NOTE=note-1", second].map(|note| [note, "run.py", "one"]);
        let s = with_program_again(&first, &after);
        let r = s.cmd(&PULLS_TWICE).code(0);
        let names = r.stderr.matches("environment variables: NOTE").count();
        assert_eq!(names, shown, "{}", r.stderr);
        assert!(!r.stderr.contains("note-"), "{}", r.stderr);
        assert_eq!(started(&s)[1], ["one", "one"]);
    }
}
/// What such a pull leaves open is closed before ob goes on.
#[test]
fn a_pull_waits_for_what_it_closes() {
    let (s, _) = with_program(&[], json!({"closes":true}));
    s.cmd(&["pull", "doc", "x"]).code(0);
    assert!(s.path("closes").exists());
    assert!(s.doc()["operations"].get("new").is_some());
}
/// Sends ob a signal once its program waits. ob ends by it and takes the program along.
#[cfg(unix)]
fn end_by_signal(s: &Session, args: &[&str], signal: &str, number: i32) {
    use std::{
        os::unix::process::ExitStatusExt,
        thread::sleep,
        time::{Duration, Instant},
    };
    let wait = "import os, time\nopen('new', 'w').write(str(os.getpid()))\nos.rename('new', 'pid')\ntime.sleep(60)\n";
    s.put("wait.py", wait);
    let ob = s.command(args).spawn().unwrap();
    let begun = Instant::now();
    while !s.path("pid").exists() {
        assert!(begun.elapsed().as_secs() < 120);
        sleep(Duration::from_millis(5));
    }
    assert!(programs::send(signal, &ob.id().to_string()));
    let sent = Instant::now();
    let ended = ob.wait_with_output().unwrap();
    // The program would end by itself after a minute.
    assert!(sent.elapsed().as_secs() < 30);
    assert_eq!(ended.status.signal(), Some(number), "{ended:?}");
    let pid = s.text("pid");
    assert!(!programs::runs(s.dir.path(), &pid), "{pid} still runs");
}
/// A signal ends ob in a pull as it did before, and the program that the pull started
/// with it, also in a later pull of the same command. Unix only: Windows ends the
/// program with ob.
#[cfg(unix)]
#[test]
fn a_signal_in_a_pull_ends_its_program_too() {
    let waits = ["wait.py"];
    for (first, signal, number) in [
        (&waits[..], "INT", 2),
        (&waits[..], "TERM", 15),
        (&["run.py", "one"][..], "INT", 2),
    ] {
        let s = with_program_again(first, &waits);
        end_by_signal(&s, &PULLS_TWICE, signal, number);
    }
    // What the pull left open is closed then as well.
    let (s, _) = with_program(&waits, json!({"closes":true}));
    end_by_signal(&s, &["pull", "doc", "x", "--yes"], "INT", 2);
    assert!(s.path("closes").exists());
}
#[test]
fn a_person_is_asked_once_about_the_program_of_a_pull() {
    let (s, _) = with_program(&["run.py", "one"], json!({"insists":true}));
    let before = s.text("doc");
    terminal(&s, "no-program");
    assert_eq!(started(&s)[0], Vec::<String>::new());
    assert_eq!(s.text("doc"), before);
    terminal(&s, "program");
    assert_eq!(started(&s)[1], ["one"]);
    assert_ne!(s.text("doc"), before);
}
/// A kind may start two programs at once. After a no to one there is no question for the
/// other.
#[test]
fn a_no_is_one_for_every_program_that_a_pull_starts() {
    let both = ["run.py", "one", "&", "run.py", "two"];
    let (s, _) = with_program(&both, json!({}));
    terminal(&s, "no-program");
    assert_eq!(started(&s)[0], Vec::<String>::new());
    // Each has a question of its own.
    terminal(&s, "programs");
    let mut ran = started(&s)[1].clone();
    ran.sort();
    assert_eq!(ran, ["one", "two"]);
}
/// Context pasted for --context - at a terminal is not echoed, and one line
/// says what is read (R10; choice 77, item 22).
#[test]
fn context_pasted_for_a_source_add_is_not_echoed() {
    let s = Session::new();
    s.put("doc", EMPTY);
    terminal(&s, "paste");
    assert!(s.text("doc").contains("private@1"));
}
#[test]
fn fixtures_expose_only_the_registered_sdk_roles() {
    let r = kinds::registry();
    assert!(r.get("example.mcp@1").is_none());
    let p = r.get("invoke@1").unwrap();
    assert_eq!(p.origin(), "d_invoke");
    assert!(p.invoker().is_some());
    assert!(p.puller().is_none());
    assert!(r.get("empty@1").unwrap().invoker().is_none());
}

fn terminal(s: &Session, mode: &str) {
    let py = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/terminal.py");
    let output = Command::new(programs::python())
        .arg(py)
        .arg(programs::support(programs::TERMINAL))
        .arg(std::env::current_exe().unwrap())
        .arg(mode)
        .env(task_fixture::KIND_ENV, s.kind)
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
fn context_record(dir: &Path) -> PathBuf {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        // The directory also holds a lock and the covered/ notes.
        .find(|path| path.file_name().unwrap().len() == 64 && path.is_file())
        .unwrap()
}
#[test]
fn terminal_context_keeps_exact_scope_and_private_permissions() {
    let s = Session::new();
    s.put("doc", EMPTY);
    terminal(&s, "context");
    let dir = s.path("config/contexts");
    let record = context_record(&dir);
    // tests/install.rs has the like for Windows.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(&record)), (0o700, 0o600));
    }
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
    // A source renamed in the editor is another entry: the stored context
    // stays with the entry it was stored for and is never handed to the new
    // one (choice 71), so the pull asks for context and, without a
    // terminal, stops.
    let mut renamed = s.doc();
    let entry = renamed["sources"]["p"].take();
    renamed["sources"] = json!({ "new": entry });
    s.put("doc", &renamed.to_string());
    s.cmd(&["pull", "doc", "new", "--check"]).code(3);
    assert!(record.exists());
    assert!(!s.text("doc").contains("test-secret"));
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
    // The record's own words, in every command that would use it (STYLE S4).
    let unread = format!(
        "error: cannot read the context stored for doc p: {} is open to other users\n\
         hint: chmod 600 {}\n",
        file.display(),
        file.display()
    );
    let r = s.cmd(&["pull", "doc", "p", "--check"]).code(2);
    assert_eq!(r.stderr, unread);
    // A replace with new data removes the old entry's context.
    s.put("ctx", r#"{"token":"test-secret"}"#);
    let r = s
        .cmd(&[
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
        ])
        .code(3);
    assert!(r.stdout.is_empty());
    assert!(r.stderr.ends_with(&unread), "{}", r.stderr);
    assert_eq!(s.text("doc"), before);
}

#[test]
fn version_one_schemas_validate_each_report() {
    use openbindings::{ExternalSchema, ExternalSchemas, JsonValue, ValueOutcome};
    let s = Session::new();
    s.put("doc", EMPTY);
    let names = ["common", "source-edit", "source-add", "source-pull"];
    let uri = |name: &str| format!("https://example.invalid/reports/1/{name}.json");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("schemas/reports/1");
    let resources = ExternalSchemas::new(names.iter().map(|name| ExternalSchema {
        uri: uri(name),
        document: JsonValue::parse(fs::read(root.join(format!("{name}.json"))).unwrap()).unwrap(),
    }))
    .unwrap();
    for (name, args) in [
        (
            "source-add",
            vec!["add", "doc", "s", "--kind", "test@1", "--data", "null"],
        ),
        ("source-pull", vec!["pull", "doc", "s"]),
        ("source-pull", vec!["pull", "doc", "s", "--check"]),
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
            "\napplied 1 proposal (1 breaking)\nwarning: example one of op: the pull changed the schema for its input value, which now fails the input schema\n  doc:1:"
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
            .starts_with("error: the pull introduces a violation of OBI-"),
        "{}",
        r.stderr
    );
    assert!(
        r.stderr.contains(
            ", a rule the document met, so nothing was written\n  doc after the pull: OBI-"
        )
    );
    assert_eq!(s.doc(), d);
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
fn an_added_source_follows_the_document_layout() {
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
    // Carrying the author's annotations settles both entries on the next pull.
    s.cmd(&["pull", "doc", "s", "--check"]).code(0);
    s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
    assert_eq!(s.doc(), d);
}

#[test]
fn applying_a_type_change_keeps_author_notes_and_the_proposed_format() {
    let s = Session::new();
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"binding":"b","status":"current"},
        {"schema":"S","status":"stale","change":"breaking","proposal":{"schema":{
            "type":"object","properties":{
                "id":{"type":"string","format":"uuid"},
                "data":{"type":"object","contentEncoding":"base16"},
                "unchanged":{"type":"string","contentEncoding":"base64"},
                "same":{"type":["null","string"]},
                "nullable":{"type":["null","string"]}, "numeric":{"type":"number"},
                "implicit":{"anyOf":[{"type":"integer"}]}
            }
        }}}
    ]});
    s.put_result(report, json!({}));
    let mut document = s.doc();
    document["schemas"] = json!({"S":{"type":"object","properties":{
        "id":{"type":"integer","format":"int64","title":"Record ID"},
        "data":{"type":"string","contentEncoding":"base64","contentMediaType":"image/png","contentSchema":{"type":"string"},"description":"Record payload"},
        "unchanged":{"type":"string","contentEncoding":"base64"},
        "same":{"type":["string","null"],"contentEncoding":"base64"},
        "nullable":{"type":"string","format":"uuid"},"numeric":{"type":"integer","format":"double"},
        "implicit":{"const":"a","format":"uuid"}
    }}});
    s.put("doc", &document.to_string());
    let result = s
        .cmd(&["pull", "doc", "s", "--apply=schemas/S", "-Fjson"])
        .code(0);
    assert_eq!(
        result.json()["sources"][0]["droppedAnnotations"],
        json!([
            {"entry":"schemas/S","pointer":"/schemas/S/properties/data","keyword":"contentEncoding"},
            {"entry":"schemas/S","pointer":"/schemas/S/properties/data","keyword":"contentMediaType"},
            {"entry":"schemas/S","pointer":"/schemas/S/properties/data","keyword":"contentSchema"},
            {"entry":"schemas/S","pointer":"/schemas/S/properties/id","keyword":"format"},
            {"entry":"schemas/S","pointer":"/schemas/S/properties/same","keyword":"contentEncoding"}
        ])
    );
    assert_eq!(
        s.doc()["schemas"]["S"]["properties"],
        json!({
            "id":{"type":"string","format":"uuid","title":"Record ID"},
            "data":{"type":"object","contentEncoding":"base16","description":"Record payload"},
            "unchanged":{"type":"string","contentEncoding":"base64"},
            "same":{"type":["null","string"]},
            "nullable":{"type":["null","string"],"format":"uuid"},"numeric":{"type":"number","format":"double"},
            "implicit":{"anyOf":[{"type":"integer"}],"format":"uuid"}
        })
    );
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
        "warning: schemas/Item is contested by a, z; pull a with --apply=schemas/Item, which leaves the other stale\n"
    ) && r.stderr.contains(
        "warning: bindings/ba is contested by a, z; pull one source with --apply=bindings/ba, which leaves the other stale\n"
    ));
    assert_eq!(s.text("doc"), before);
    // Pulled alone, a's dangerous schema proposal on an operation others
    // rely on is held back by --apply (choice 74) and applied when named,
    // with a warning for each operation it changes.
    let r = s.cmd(&["pull", "doc", "a", "--apply"]).code(0);
    assert!(r.stderr.ends_with("\nhint: ob source pull doc a --apply=schemas/Item applies this dangerous change to op\n"), "{}", r.stderr);
    assert_eq!(s.doc()["schemas"]["Item"], json!({"type":"integer"}));
    // ba's proposal was applied, so a puller now finds ba current.
    let mut d = s.doc();
    d["sources"]["a"]["data"]["result"]["report"]["existing"][1] =
        json!({"binding":"ba","status":"current"});
    s.put("doc", &d.to_string());
    let r = s.cmd(&["pull", "doc", "a", "--apply=schemas/Item"]).code(0);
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
        json!([stale[0].clone(), {"binding":"ba","status":"current","references":["schemas/Item"]}]),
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
        .cmd(&["pull", "doc", "--apply=schemas/Item", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(j["sources"][0]["contested"], json!([]));
    assert_eq!(s.doc()["schemas"]["Item"], json!({"type":"string"}));
    let mut outside = agreeing.clone();
    outside["operations"]["other"] = json!({});
    outside["bindings"]["bz"]["operation"] = json!("other");
    s.put("doc", &outside.to_string());
    let j = s
        .cmd(&["pull", "doc", "--apply=schemas/Item", "-F", "json"])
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
        "error: test@1 could not read source s: the description server refused the request\nhint: ob kind test@1 shows what the kind reads. Correct the source data or contact its publisher\n"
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
        "error: test@1 could not check the source: no route\\u001b[2J\nhint: ob kind test@1 shows what the kind reads. Correct the source data or contact its publisher\n"
    );
    // A built-in kind's code can be one it computes, such as its prefix
    // and a code its implementation gives, and ends the error line (S4).
    let r = s
        .cmd(&[
            "add",
            "doc",
            "n",
            "--kind",
            "test@1",
            "--data",
            r#"{"fail":"the description is too large","code":"source-limit"}"#,
        ])
        .code(2);
    assert_eq!(
        r.stderr,
        "error: test@1 could not check the source: the description is too large (test.source-limit)\nhint: ob kind test@1 shows what the kind reads. Correct the source data or contact its publisher\n"
    );
    let coded = json!({"openbindings":"0.2.0","operations":{},"sources":{"s":{"kind":"test@1","data":{"fail":"the index moved","code":"moved"}}}});
    s.put("doc", &coded.to_string());
    let r = s.cmd(&["pull", "doc", "s"]).code(2);
    assert_eq!(
        r.stderr,
        "error: test@1 could not read source s: the index moved (test.moved)\nhint: ob kind test@1 shows what the kind reads. Correct the source data or contact its publisher\n"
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
        "error: source s already exists\nhint: give --replace to replace this source\n"
    );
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
        "fixture.openapi@1",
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
            "fixture.openapi@1",
            "--data",
            r#"{"artifact":{}}"#,
        ])
        .code(3);
    assert_eq!(
        r.stderr,
        "error: source api already exists\nhint: give --replace to replace this source\n"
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
            "fixture.openapi@1",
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
    // One the author wrote in the editor stays.
    add(artifact, &[]);
    let mut written = s.doc();
    written["sources"]["api"]["description"] = json!("Our tasks service");
    s.put("doc", &written.to_string());
    let r = add(fetch, &[]);
    assert_eq!(
        s.doc()["sources"]["api"]["description"],
        "Our tasks service",
        "{}",
        r.stderr
    );
    assert!(
        r.stderr
            .starts_with("replaced source api (fixture.openapi@1, Our tasks service, 9 KB)\n")
    );
    // Choice 79 (e2e10-evaluator seam 3): ob cannot tell a kept description
    // that differs from the one the kind derives now from one the kind
    // derived from earlier data, so it keeps it and says so, naming both, and
    // removing it takes the kind's.
    let warning = "warning: source api keeps its description \"Our tasks service\", though fixture.openapi@1 now derives \"Task Manager Admin API 2.0.0\"\n\
                   hint: to take the kind's, remove the description of source api in your editor and run the add again\n";
    assert!(r.stderr.contains(&format!("\n{warning}")), "{}", r.stderr);
    assert_eq!(add(fetch, &[]).stderr, format!("no change\n{warning}"));
    assert_eq!(
        add(fetch, &["--dry-run"]).stderr,
        format!(
            "no change\n{}",
            warning.replacen(" keeps ", " would keep ", 1)
        )
    );
    assert_eq!(
        add(fetch, &["-F", "json"]).json()["warnings"][0]["message"],
        "source api keeps its description \"Our tasks service\", though fixture.openapi@1 now derives \"Task Manager Admin API 2.0.0\""
    );
    let mut written = s.doc();
    (written["sources"]["api"].as_object_mut().unwrap()).remove("description");
    s.put("doc", &written.to_string());
    let r = add(fetch, &[]);
    assert_eq!(
        s.doc()["sources"]["api"]["description"],
        "Task Manager Admin API 2.0.0",
        "{}",
        r.stderr
    );
    assert!(!r.stderr.contains("warning:"), "{}", r.stderr);
}
#[test]
fn a_kind_named_without_its_prefix_or_version_is_suggested() {
    // e2e2-newcomer: --kind openapi gave no did-you-mean. e2e3-newcomer: and
    // said "for check" of a kind this ob knows nothing of.
    let s = Session::new();
    s.put("doc", EMPTY);
    for (typed, meant) in [("openapi", "fixture.openapi@1"), ("test@2", "test@1")] {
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
        "error: this ob supports no kind named \"unheard.of@9\"; nothing was written\nhint: write the entry in your editor, unchecked; this ob cannot check its data\n"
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
            "fixture.openapi@1",
            "--data",
            r#"{"fetch":7}"#,
        ])
        .code(2);
    assert_eq!(
        r.stderr.lines().next(),
        Some("error: fixture.openapi@1: source data does not satisfy the kind's schema")
    );
    assert!(r.stderr.contains("\n  at /"), "{}", r.stderr);
    assert!(
        r.stderr
            .ends_with("hint: ob kind fixture.openapi@1 shows the source-data schema\n")
    );
}
#[test]
fn output_reaches_a_terminal_in_the_order_written() {
    let s = Session::new();
    s.put("tasks.obi.json", s.sample());
    let merged = s.merged(&["pull", "tasks.obi.json", "--check"]);
    assert_eq!(
        merged,
        format!(
            "httpApi     fixture.openapi@1   read in full\n{STALE_CREATE}{STALE_COMPLETE}  current     bindings/listTasks.http\n  would add   operations/deleteTask, bindings/deleteTask.httpApi\nmcpServer   example.mcp@1   skipped: this ob does not support example.mcp@1 for pull\nfound 2 stale entries; a pull would add 1 operation and 1 binding; 1 source skipped\nhint: ob source pull tasks.obi.json httpApi applies the additions\n{APPLY_CREATE}{APPLY_OTHERS}"
        )
    );
    let merged = s.merged(&["pull", "tasks.obi.json", "httpApi", "--dry-run"]);
    assert!(
        merged.starts_with("httpApi   fixture.openapi@1   read in full\n"),
        "{merged}"
    );
    let summary = merged.find("would add 1 operation and 1 binding").unwrap();
    let diff = merged
        .find("--- tasks.obi.json\n+++ tasks.obi.json\n@@")
        .unwrap();
    assert!(summary < diff, "{merged}");
}

#[test]
fn a_non_openapi_check_gets_the_data_as_written_and_can_shrink_it() {
    let s = Session::new();
    let raw = r#"{"capture":[1,2,3]}"#;
    s.put("doc", EMPTY);
    s.cmd(&["add", "doc", "s", "--kind", "layout@1", "--data", raw])
        .code(0);
    let seen = s.doc()["sources"]["s"]["description"]
        .as_str()
        .unwrap()
        .to_owned();
    let written = openbindings::Document::parse(s.text("doc")).unwrap();
    assert_eq!(seen, written.value().at("/sources/s/data").unwrap().text());
    assert_ne!(seen, raw);

    let base = format!(
        "{{\"openbindings\":\"0.2.0\",\"operations\":{{}}}}{}",
        " ".repeat(openbindings_cli::document_limits::BYTES - 120)
    );
    s.put("doc", &base);
    s.put(
        "data.json",
        &json!({"padding": "x".repeat(500)}).to_string(),
    );
    s.cmd(&[
        "add",
        "doc",
        "s",
        "--kind",
        "layout@1",
        "--data",
        "@data.json",
    ])
    .code(3);
    assert!(s.text("doc") == base);
    s.put(
        "data.json",
        &json!({"padding": "x".repeat(500), "returns": 0}).to_string(),
    );
    s.cmd(&[
        "add",
        "doc",
        "s",
        "--kind",
        "layout@1",
        "--data",
        "@data.json",
    ])
    .code(0);
    assert_eq!(s.doc()["sources"]["s"]["data"], 0);
}

#[test]
fn raw_schema_names_and_escaped_conflict_pointers_have_the_same_reach() {
    let s = Session::new();
    for (key, token, unrelated) in [("K/Def", "K~1Def", "K"), ("K~1Def", "K~01Def", "K~1Def")] {
        let stale = json!({"schema":key,"status":"stale","change":"dangerous","proposal":{"schema":{"type":"string"}}});
        s.put_result(
            json!({"added":[],"exhaustive":true,"existing":[
                {"binding":"b","status":"current"}, stale
            ]}),
            json!({}),
        );
        let mut doc = s.doc();
        doc["schemas"] = json!({"K":true,"K/Def":{"type":"integer"},"K~1Def":{"type":"integer"}});
        doc["sources"]["s"]["x-ob-pull"]["keptSchemas"] = json!({(key):"legacy"});
        let reference = |token: &str| json!({"$ref":format!("#/schemas/{token}")});
        doc["operations"]["op"]["input"] = reference(unrelated);
        s.put("doc", &doc.to_string());
        s.cmd(&["pull", "doc", "s", "--check"]).code(0);
        doc["operations"]["op"]["input"] = reference(token);
        s.put("doc", &doc.to_string());
        s.cmd(&["pull", "doc", "s", "--check"]).code(1);

        // A second source only contests this proposal if its binding reads the same schema.
        doc["operations"]["other"] = json!({"input":reference(token)});
        doc["bindings"]["peer"] = json!({"source":"t","operation":"other"});
        doc["sources"]["t"] = json!({"kind":"test@1","data":{"result":{"additions":{},
        "report":{"added":[],"exhaustive":true,"existing":[
            {"binding":"peer","status":"current"},{"schema":key,"status":"current"}
        ]}}}});
        for (read, contests) in [(token, true), (unrelated, false)] {
            doc["operations"]["other"]["input"] = reference(read);
            s.put("doc", &doc.to_string());
            let r = s.cmd(&["pull", "doc", "--check"]).code(1);
            assert_eq!(r.stderr.contains("is contested"), contests, "{}", r.stderr);
        }

        doc["sources"]["s"]["data"]["result"]["report"]["omitted"] = json!([{
            "status":"conflict","item":"operations/new","existing":format!("schemas/{token}"),
            "offered":{"type":"string"},"reasonCode":"c","message":"another shape"
        }]);
        s.put("doc", &doc.to_string());
        let r = s.cmd(&["pull", "doc", "s", "--add", "new.s"]).code(2);
        let option = format!("--apply=schemas/{key}");
        assert!(
            r.stderr
                .contains(&format!("until {} settles", crate::text::shell(&option))),
            "{}",
            r.stderr
        );
        assert_eq!(s.doc(), doc);
    }
}

#[test]
fn a_named_apply_hint_quotes_the_entire_argument_and_applies_the_raw_key() {
    let s = Session::new();
    for key in ["customer's notes", "customer\0notes"] {
        let doc = json!({"openbindings":"0.2.0",
            "operations":{"read":{"output":{"type":"string"}}},
            "bindings":{(key):{"source":"s","operation":"read"}},
            "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":{
                "added":[],"exhaustive":true,"existing":[{"binding":key,"status":"stale",
                    "change":"breaking","proposal":{"output":{"type":"integer"}}}]
            }}}}}
        });
        s.put("doc", &doc.to_string());
        let checked = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
        assert_eq!(s.doc(), doc);
        if key.contains('\0') {
            assert!(
                checked.stderr.contains("in your editor"),
                "{}",
                checked.stderr
            );
            assert!(!checked.stderr.contains("--apply=bindings/customer"));
            continue;
        }
        let quoted = if cfg!(windows) {
            "'--apply=bindings/customer''s notes'"
        } else {
            r"'--apply=bindings/customer'\''s notes'"
        };
        assert!(
            checked
                .stderr
                .contains(&format!("ob source pull doc s {quoted} ")),
            "{}",
            checked.stderr
        );
        s.cmd(&["pull", "doc", "s", &format!("--apply=bindings/{key}")])
            .code(0);
        assert_eq!(
            s.doc()["operations"]["read"]["output"],
            json!({"type":"integer"})
        );
    }
}

#[test]
fn shared_schema_legacy_records_stay_with_each_source_and_do_not_hide_drift() {
    let s = Session::new();
    let source = |value: Value| json!({"kind":"test@1","data":{"result":{"additions":{},"report":{"added":[],"exhaustive":true,"existing":[{"schema":"Item","status":"stale","change":"dangerous","proposal":{"schema":value}}]}}}});
    let mut doc = json!({"openbindings":"0.2.0","operations":{"op":{"input":{"$ref":"#/schemas/Item"}}},"bindings":{"schemas":{"operation":"op","source":"a"},"other":{"operation":"op","source":"b"}},"schemas":{"Item":{"type":"integer"}},"sources":{"a":source(json!(true)),"b":source(json!(false))}});
    doc["sources"]["a"]["data"]["result"]["report"]["existing"].as_array_mut().unwrap().push(
        json!({"binding":"schemas","status":"stale","change":"non-breaking","proposal":{"data":{"changed":true}}}),
    );
    doc["sources"]["b"]["data"]["result"]["report"]["existing"]
        .as_array_mut()
        .unwrap()
        .push(json!({"binding":"other","status":"current"}));
    doc["sources"]["a"]["x-ob-pull"] =
        json!({"kept":{"schemas":"original"},"keptSchemas":{"Item":"first"}});
    doc["sources"]["b"]["x-ob-pull"] = json!({"keptSchemas":{"Item":"second"}});
    s.put("doc", &doc.to_string());
    let check = s.cmd(&["pull", "doc", "--check", "-Fjson"]).code(1).json();
    for (i, key) in ["a", "b"].iter().copied().enumerate() {
        let row = &check["sources"][i];
        assert_eq!(row["source"], key);
        assert_eq!(
            row["report"]["existing"],
            doc["sources"][key]["data"]["result"]["report"]["existing"]
        );
        assert!(row.get("kept").is_none());
    }
    s.cmd(&["pull", "doc", "a", "--apply=bindings/schemas"])
        .code(0);
    let saved = s.doc();
    assert_eq!(saved["sources"], doc["sources"]);
    assert_eq!(saved["schemas"], doc["schemas"]);
    assert_eq!(
        saved["bindings"]["schemas"]["data"],
        json!({"changed":true})
    );
}

const PREFIX_HINT: &str = "\n    ob source pull doc s --prefix '<prefix>'\n  with --dry-run it lists the prefixed keys. With --add '<binding>' it takes only the additions you name\n";

#[test]
fn replacement_check_uses_the_sources_checked_data() {
    let s = Session::new();
    s.put(
        "doc",
        r#"{"openbindings":"0.2.0","sources":{"s":{"kind":"test@1","data":1}}}"#,
    );
    let before = s.text("doc");
    for (status, data, change) in [
        (0, r#"{"returns":1}"#, "no-change"),
        (1, r#"{"returns":2}"#, "changed"),
    ] {
        let checked = s
            .cmd(&[
                "add",
                "doc",
                "s",
                "--kind",
                "test@1",
                "--data",
                data,
                "--replace",
                "--check",
                "-Fjson",
            ])
            .code(status)
            .json();
        assert_eq!(checked["change"], change);
        assert_eq!(checked["applied"], false);
        assert_eq!(s.text("doc"), before);
    }
}

#[test]
fn replacement_check_warns_about_proposed_data_without_a_file_location() {
    let s = Session::new();
    s.put("doc", EMPTY);
    s.cmd(&[
        "add",
        "doc",
        "two",
        "--kind",
        "typed@1",
        "--data",
        r#"{"path":"p"}"#,
    ])
    .code(0);
    let before = s.text("doc");
    let replace = [
        "add",
        "doc",
        "two",
        "--kind",
        "typed@1",
        "--data",
        r#"{"path":"p","returns":{"path":42}}"#,
        "--replace",
    ];
    let message = "sources/two: the source add would write source data that fails typed@1's schema";
    let detail = "42 is not a string (at /sources/two/data/path)";
    let checked = s.cmd(&[&replace[..], &["--check"]].concat()).code(1);
    assert_eq!(checked.stderr, format!("warning: {message}\n  {detail}\n"));
    let checked = s
        .cmd(&[&replace[..], &["--check", "-Fjson"]].concat())
        .code(1)
        .json();
    let dry = s
        .cmd(&[&replace[..], &["--dry-run", "-Fjson"]].concat())
        .code(0)
        .json();
    assert_eq!(
        checked["warnings"],
        json!([{"message":message,"details":[detail]}])
    );
    assert_eq!(checked["warnings"], dry["warnings"]);
    assert_eq!(s.text("doc"), before);
}

/// A test@1 source whose exhaustive pull reports these existing entries.
fn reporting(existing: Value) -> Value {
    json!({"kind":"test@1","data":{"result":{"additions":{},"report":{"added":[],"exhaustive":true,"existing":existing}}}})
}

/// A stale row for `entry` (`bindings/<key>` or `schemas/<key>`).
fn proposing(entry: &str, proposal: Value) -> Value {
    let (map, key) = entry.split_once('/').unwrap();
    let noun = if map == "bindings" {
        "binding"
    } else {
        "schema"
    };
    json!({(noun):key,"status":"stale","change":"non-breaking","proposal":proposal})
}

/// The document with each value set at its pointer.
fn with_values(doc: &Value, values: &[(&str, Value)]) -> Value {
    let mut doc = doc.clone();
    for (pointer, value) in values {
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        doc.pointer_mut(parent).unwrap()[key] = value.clone();
    }
    doc
}

/// What a pull report says its run applied, or would apply, in every source.
fn applied_entries(report: &Value) -> Vec<String> {
    let mut entries: Vec<String> = (report["sources"].as_array().unwrap().iter())
        .flat_map(|source| {
            source["appliedProposals"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .map(|entry| entry.as_str().unwrap().to_owned())
        .collect();
    entries.sort();
    entries
}

/// `apply` is refused whole, dry or not: it names the records, each entry
/// of `named` and the named route, and leaves every byte.
fn refuses_the_whole_write(s: &Session, apply: &[&str], named: &[&str]) {
    let original = s.text("doc");
    for extra in [&[][..], &["--dry-run"], &["--dry-run", "-F", "json"]] {
        let r = s.cmd(&[apply, extra].concat()).code(3);
        for part in [&["legacy x-ob-pull", "--apply=<entry>"][..], named].concat() {
            assert!(
                r.stderr.contains(part),
                "{apply:?} {extra:?} {part}: {}",
                r.stderr
            );
        }
        assert_eq!(s.text("doc"), original, "{apply:?} {extra:?}");
    }
}

/// Source a's pinned and source t's shared both realize held; t's
/// neighbour realizes free, which nothing a record names reaches. a's own
/// mine, reported current beside a's rows, realizes own, whose input is
/// Item, so Item is within what a binds and no other source's.
fn two_sources(a: Value, t: Value) -> Value {
    let mut a = a;
    a.as_array_mut().unwrap().push(current("mine"));
    json!({"openbindings":"0.2.0",
        "operations":{"held":{},"free":{},"own":{"input":{"$ref":"#/schemas/Item"}}},
        "schemas":{"Item":{"type":"integer"}},
        "sources":{"a":reporting(a),"t":reporting(t)},
        "bindings":{"pinned":{"source":"a","operation":"held"},
            "shared":{"source":"t","operation":"held"},
            "neighbour":{"source":"t","operation":"free"},
            "mine":{"source":"a","operation":"own"}}})
}

/// `pull doc`, then `keys`, then `rest`.
fn pulling<'a>(keys: &[&'a str], rest: &[&'a str]) -> Vec<&'a str> {
    [&["pull", "doc"][..], keys, rest].concat()
}

fn current(binding: &str) -> Value {
    json!({"binding":binding,"status":"current"})
}

/// A legacy x-ob-pull record holds back only the bulk writes that meet what
/// it names: the entry itself, or the operation a kept binding realizes,
/// whichever source proposes it. A record naming nothing the run writes, or
/// nothing the document has, lets plain --apply write, whichever sources
/// it selects. A plain --apply that takes a protected proposal is refused
/// whole; named, the proposal applies, with or beside it, and the record
/// stays as written.
#[test]
fn a_legacy_record_holds_back_only_the_bulk_writes_that_meet_it() {
    let s = Session::new();
    let neighbour = proposing(
        "bindings/neighbour",
        json!({"data":{"v":2},"input":{"type":"string"}}),
    );
    let free = [
        ("/bindings/neighbour/data", json!({"v":2})),
        ("/operations/free/input", json!({"type":"string"})),
    ];
    let pinned = json!({"kept":{"pinned":"sha256:original"}});
    let item = json!({"keptSchemas":{"Item":"saved"}});
    for legacy in [
        json!({}),
        json!({"kept":{},"keptSchemas":{}}),
        json!({"kept":{"renamed":"sha256:original"},"keptSchemas":{"Gone":"saved"}}),
        pinned.clone(),
        item.clone(),
    ] {
        let t = json!([current("shared"), neighbour.clone()]);
        let mut doc = two_sources(json!([current("pinned")]), t);
        doc["sources"]["a"]["x-ob-pull"] = legacy;
        for run in [
            &["pull", "doc", "--apply"][..],
            &["pull", "doc", "t", "--apply"],
            &["pull", "doc", "t", "a", "--apply"],
        ] {
            s.put("doc", &doc.to_string());
            let dry = s
                .cmd(&[run, &["--dry-run", "-F", "json"]].concat())
                .code(0)
                .json();
            assert_eq!(
                applied_entries(&dry),
                ["bindings/neighbour"],
                "{doc} {run:?}"
            );
            let applied = s.cmd(run).code(0);
            assert!(
                !applied.stderr.contains("legacy x-ob-pull"),
                "{}",
                applied.stderr
            );
            assert_eq!(s.doc(), with_values(&doc, &free), "{doc} {run:?}");
        }
    }
    let output = proposing("bindings/shared", json!({"output":{"type":"string"}}));
    let both_orders: &[&[&str]] = &[&["a", "t"], &["t", "a"], &[]];
    // Pulled too, a's current pinned contests t's change to held, so that
    // case pulls t alone; a's record is read all the same.
    let t_alone: &[&[&str]] = &[&["t"]];
    for (legacy, a, t, runs, entry, write) in [
        (
            pinned.clone(),
            json!([proposing("bindings/pinned", json!({"data":{"v":1}}))]),
            json!([current("shared"), neighbour.clone()]),
            both_orders,
            "bindings/pinned",
            ("/bindings/pinned/data", json!({"v":1})),
        ),
        (
            item,
            json!([
                current("pinned"),
                proposing("schemas/Item", json!({"schema":true}))
            ]),
            json!([current("shared"), neighbour.clone()]),
            both_orders,
            "schemas/Item",
            ("/schemas/Item", json!(true)),
        ),
        (
            pinned,
            json!([current("pinned")]),
            json!([output, neighbour]),
            t_alone,
            "bindings/shared",
            ("/operations/held/output", json!({"type":"string"})),
        ),
    ] {
        let control = two_sources(a, t);
        let mut doc = control.clone();
        doc["sources"]["a"]["x-ob-pull"] = legacy;
        let both = [&[write.clone()][..], &free].concat();
        let mut entries = vec![entry, "bindings/neighbour"];
        entries.sort();
        let run = runs[0];
        // Without the record a plain --apply takes both proposals.
        s.put("doc", &control.to_string());
        let dry = s
            .cmd(&pulling(run, &["--apply", "--dry-run", "-F", "json"]))
            .code(0)
            .json();
        assert_eq!(applied_entries(&dry), entries, "{control}");
        s.cmd(&pulling(run, &["--apply"])).code(0);
        assert_eq!(s.doc(), with_values(&control, &both), "{control}");
        // With it, the plan is refused whole in each source order, and
        // the independent proposal is not named.
        s.put("doc", &doc.to_string());
        for keys in runs {
            refuses_the_whole_write(&s, &pulling(keys, &["--apply"]), &[entry]);
        }
        let refused = s.cmd(&pulling(run, &["--apply"])).code(3);
        assert!(
            !refused.stderr.contains("bindings/neighbour"),
            "{}",
            refused.stderr
        );
        // Without a, its own proposal is not in the run.
        if run.contains(&"a") {
            s.cmd(&["pull", "doc", "t", "--apply"]).code(0);
            assert_eq!(s.doc(), with_values(&doc, &free), "{entry}");
        }
        let named = format!("--apply={entry}");
        let named = named.as_str();
        for args in [
            pulling(run, &["--apply", named]),
            pulling(run, &[named, "--apply"]),
        ] {
            s.put("doc", &doc.to_string());
            s.cmd(&args).code(0);
            assert_eq!(s.doc(), with_values(&doc, &both), "{args:?}");
        }
        s.put("doc", &doc.to_string());
        let alone = s.cmd(&pulling(run, &[named, "-F", "json"])).code(0).json();
        assert_eq!(applied_entries(&alone), [entry]);
        assert_eq!(s.doc(), with_values(&doc, &[write]), "{entry}");
        // A check lists both. Without the record it offers plain --apply;
        // with it, the same sources with the entry named, never plain --apply.
        let shown: String = run.iter().map(|key| format!(" {key}")).collect();
        for (text, bulk, hint) in [
            (
                &control,
                true,
                format!(
                    "hint: ob source pull doc{shown} --apply applies every proposal, --apply=<entry> the named ones\n"
                ),
            ),
            (
                &doc,
                false,
                format!(
                    "hint: ob source pull doc{shown} --apply {named} pulls the same sources again and applies eligible proposals and additions. Review the named entries before accepting them.\n"
                ),
            ),
        ] {
            let text = text.to_string();
            s.put("doc", &text);
            let check = s.cmd(&pulling(run, &["--check"])).code(1);
            for listed in [entry, "bindings/neighbour"] {
                assert!(check.stdout.contains(listed), "{listed}: {}", check.stdout);
            }
            assert!(check.stderr.contains(&hint), "{hint}{}", check.stderr);
            assert_eq!(
                check.stderr.contains("--apply applies"),
                bulk,
                "{}",
                check.stderr
            );
            assert_eq!(s.text("doc"), text);
        }
    }
}

/// What a kept binding relies on is read before and after the bulk edits,
/// across sources: a schema its operation's input refers to now, or will
/// once another source's proposal points it there. A schema only an
/// unrelated operation refers to is written beside them.
#[test]
fn a_legacy_record_follows_references_before_and_after_the_bulk_edits() {
    let s = Session::new();
    let widened = json!({"type":["integer","string"]});
    let t = json!([
        proposing("bindings/shared", json!({"input":{"$ref":"#/schemas/B"}})),
        proposing("schemas/A", json!({"schema":widened.clone()})),
        proposing("schemas/B", json!({"schema":widened.clone()})),
        proposing("schemas/C", json!({"schema":widened.clone()})),
        current("neighbour")
    ]);
    let mut control = two_sources(json!([current("pinned")]), t);
    control["operations"]["held"]["input"] = json!({"$ref":"#/schemas/A"});
    control["operations"]["free"]["input"] = json!({"$ref":"#/schemas/C"});
    for schema in ["A", "B", "C"] {
        control["schemas"][schema] = json!({"type":"integer"});
    }
    let related = [
        ("/operations/held/input", json!({"$ref":"#/schemas/B"})),
        ("/schemas/A", widened.clone()),
        ("/schemas/B", widened.clone()),
    ];
    let all = [&related[..], &[("/schemas/C", widened)]].concat();
    // Pulled too, a's current pinned would contest t's changes to held, so
    // t is pulled alone; a's record is read all the same.
    s.put("doc", &control.to_string());
    s.cmd(&["pull", "doc", "t", "--apply"]).code(0);
    assert_eq!(s.doc(), with_values(&control, &all));
    let mut doc = control.clone();
    doc["sources"]["a"]["x-ob-pull"] = json!({"kept":{"pinned":"sha256:original"}});
    s.put("doc", &doc.to_string());
    for (named, refused) in [
        (&[][..], &["bindings/shared", "schemas/A", "schemas/B"][..]),
        (
            &["--apply=bindings/shared"][..],
            &["schemas/A", "schemas/B"][..],
        ),
        // B is reached only once shared's proposal points held at it.
        (
            &["--apply=bindings/shared", "--apply=schemas/A"][..],
            &["schemas/B"][..],
        ),
    ] {
        let apply = [&["pull", "doc", "t", "--apply"][..], named].concat();
        refuses_the_whole_write(&s, &apply, refused);
        let r = s.cmd(&apply).code(3);
        assert!(!r.stderr.contains("schemas/C"), "{}", r.stderr);
    }
    // Named alone they apply and leave C; beside plain --apply, C too.
    let every = [
        "--apply=bindings/shared",
        "--apply=schemas/A",
        "--apply=schemas/B",
    ];
    s.cmd(&[&["pull", "doc", "t"][..], &every].concat()).code(0);
    assert_eq!(s.doc(), with_values(&doc, &related));
    s.put("doc", &doc.to_string());
    s.cmd(&[&["pull", "doc", "t", "--apply"][..], &every].concat())
        .code(0);
    assert_eq!(s.doc(), with_values(&doc, &all));
}

#[test]
fn a_stale_binding_and_an_ambiguous_proposed_schema_are_both_reported() {
    let s = Session::new();
    s.put_result(
        json!({"added":[],"exhaustive":true,"existing":[
            {"binding":"b","status":"stale","change":"breaking","proposal":{"output":{"$ref":"#/schemas/S"}}},
            {"schema":"S","status":"current"}
        ]}),
        json!({}),
    );
    let mut doc = s.doc();
    doc["schemas"]["S"] = json!({"type":"integer"});
    doc["sources"]["s"]["x-ob-pull"] = json!({"kept":{"b":"original"}});
    s.put("doc", &doc.to_string());
    s.cmd(&["pull", "doc", "s", "--check"]).code(1);

    let mut ambiguous = s.doc();
    ambiguous["sources"]["s"]["data"]["result"]["report"]["existing"][1] = json!({
        "schema":"S","status":"unassessed","reasonCode":"openbindings.openapi.schema-reference-ambiguous",
        "message":"The source schema corresponds to multiple names in the document."
    });
    s.put("doc", &ambiguous.to_string());
    let check = s
        .cmd(&["pull", "doc", "s", "--check", "-Fjson"])
        .code(1)
        .json();
    let source = &check["sources"][0];
    assert!(source.get("kept").is_none());
    assert_eq!(
        source["report"]["existing"],
        ambiguous["sources"]["s"]["data"]["result"]["report"]["existing"]
    );
    let note = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    assert!(
        note.stdout.contains("stale        bindings/b"),
        "{}",
        note.stdout
    );
    assert!(
        note.stdout
            .contains("openbindings.openapi.schema-reference-ambiguous"),
        "{}",
        note.stdout
    );
    assert_eq!(s.doc(), ambiguous);
}

#[test]
fn retired_keep_selectors_are_rejected_without_writing_either_source() {
    let s = Session::new();
    let source = |row| json!({"kind":"test@1","data":{"result":{"additions":{},"report":{"added":[],"exhaustive":true,"existing":[row]}}}});
    let doc = json!({"openbindings":"0.2.0","operations":{},"schemas":{"Item":{"type":"integer"}},"sources":{
        "a":source(json!({"schema":"Item","status":"stale","change":"non-breaking","proposal":{"schema":true}})),
        "b":source(json!({"schema":"Item","status":"unmatched"}))
    }}).to_string();
    s.put("doc", &doc);
    for flag in ["--keep=schemas/Item", "--keep=bindings/b"] {
        let refused = s.cmd(&["pull", "doc", flag]).code(2);
        assert!(refused.stderr.contains("--keep"), "{}", refused.stderr);
    }
    assert_eq!(s.text("doc"), doc);
}

#[test]
fn an_incomplete_pull_preserves_legacy_schema_data_missing_from_its_report() {
    let s = Session::new();
    let incomplete = json!({"added":[],"exhaustive":false,"limitation":{"code":"limited","message":"Only part of the source was read."},"existing":[{"binding":"b","status":"current"}]});
    s.put_result(incomplete, json!({}));
    let mut doc = s.doc();
    doc["schemas"] = json!({"Item":{"type":"integer"}});
    doc["sources"]["s"]["x-ob-pull"] = json!({"keptSchemas":{"Item":"saved"}});
    s.put("doc", &doc.to_string());
    let before = s.text("doc");
    let result = s.cmd(&["pull", "doc", "s"]).code(0);
    assert!(!result.stderr.contains("no longer reports"));
    assert_eq!(s.text("doc"), before);
}
const CONFLICT_HINTS: &str = "hint: if it is the same operation, make its schemas equal to the source's in your editor and pull again; if not, give yours another key\nhint: ob source pull doc s --check -F json shows the schemas the source offers, as offered\n";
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
        "s   test@1   read in full\n  stale       bindings/b: new binding data (proposal, non-breaking)\n  current     schemas/S\nno change; 1 proposal left as it is\nhint: ob source pull doc s --apply applies every proposal, --apply=<entry> the named ones\n"
    );
    let report = json!({"added":[],"exhaustive":true,
        "existing":[{"binding":"b","status":"unmatched","message":"target removed","reasonCode":"gone"}],
        "omitted":[{"status":"conflict","item":"operations/op","existing":"operations/op","offered":{"input":{"type":"string"}},"reasonCode":"c","message":"different contract"}]});
    s.put_result(report, json!({}));
    assert_eq!(
        s.cmd(&["pull", "doc", "s"]).code(0).stderr,
        // A conflict is a row, as the help says, and its remedy a next
        // step (e2e3-provider C3). It is counted, never "nothing to add"
        // (e2e2-contracts). The row says which schemas differ, and the
        // remedies are the editor's, never a binding written by hand
        // (item 27).
        format!(
            "s   test@1   read in full\n  unmatched   bindings/b: target removed (gone)\n  conflict    operations/op (input schema differs): different contract\nno change; 1 unmatched binding left; 1 conflict left out\nhint: if the target moved, edit the data of bindings/b to name its new target, then run ob source pull doc s --check\nhint: a pull with --prefix writes every remaining addition of source s under prefixed keys (1 operation and the schemas it needs):{PREFIX_HINT}{CONFLICT_HINTS}hint: ob source pull doc s --dry-run --prune previews removal of 1 unmatched binding\n"
        )
    );
    let r = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    assert_eq!(
        (r.stdout.as_str(), r.stderr),
        (
            "s   test@1   read in full\n  unmatched   bindings/b: target removed (gone)\n  conflict    operations/op (input schema differs): different contract\nfound 1 unmatched binding and 1 conflict\n",
            format!(
                "hint: if the target moved, edit the data of bindings/b to name its new target, then run ob source pull doc s --check\nhint: a pull with --prefix writes every remaining addition of source s under prefixed keys (1 operation and the schemas it needs):{PREFIX_HINT}{CONFLICT_HINTS}hint: ob source pull doc s --dry-run --prune previews removal of 1 unmatched binding\n"
            )
        )
    );
}
#[test]
fn a_check_fails_on_a_conflict_and_every_summary_counts_it() {
    // e2e2-contracts: a conflict alone left a pull saying "nothing to add"
    // and a --check exiting 0, so a CI gate could not catch it.
    let s = Session::new();
    let report = json!({"added":[],"exhaustive":true,
        "existing":[{"binding":"b","status":"current"}],
        "omitted":[{"status":"conflict","item":"operations/op","existing":"operations/op","offered":{"input":{"type":"string"},"output":{"type":"string"}},"reasonCode":"c","message":"The source offers different input or output schemas under an existing name."}]});
    s.put_result(report, json!({}));
    let r = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    assert!(r.stdout.ends_with("\nfound 1 conflict\n"), "{}", r.stdout);
    assert!(
        r.stdout.contains(
            "\n  conflict    operations/op (input and output schemas differ): The source offers"
        ),
        "{}",
        r.stdout
    );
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

/// Decision panel 2026-12-02, item 68 (AL-015): a check fails on a conflict
/// that meets what the document binds from the source, an operation a
/// binding of it realizes or what that operation's schemas reach, however the
/// conflict names it; one outside that is an offer the document never took,
/// counted apart on the closing line, and fails nothing. A run that writes
/// leaves every conflict out alike.
#[test]
fn a_check_fails_only_on_conflicts_that_meet_what_the_document_binds() {
    let s = Session::new();
    let conflict = |item: &str, existing: &str| json!({"status":"conflict","item":item,"existing":existing,"offered":{"type":"string"},"reasonCode":"c","message":"another shape"});
    // As in round 1's fulfillment document: the carrier's Zone, which only
    // what another source binds reaches, against the Zone that operations of
    // s the document never bound need.
    let check = |omitted: Value, reached: bool| {
        let report = json!({"added":[],"exhaustive":true,
            "existing":[{"binding":"b","status":"current"}],"omitted":omitted});
        s.put_result(report, json!({}));
        let mut d = s.doc();
        d["schemas"] = json!({"Zone":{"type":"object"},"Point":{"type":"object"}});
        d["operations"]["track"] = json!({"output":{"$ref":"#/schemas/Zone"}});
        d["operations"]["other"] = json!({"input":{"type":"integer"}});
        d["sources"]["t"] = json!({"kind":"other@1"});
        d["bindings"]["track.t"] = json!({"operation":"track","source":"t"});
        d["operations"]["op"] = json!({"input":{"$ref":"#/schemas/Point"}});
        if reached {
            d["schemas"]["Point"] = json!({"properties":{"zone":{"$ref":"#/schemas/Zone"}}});
        }
        s.put("doc", &d.to_string());
        s.cmd(&["pull", "doc", "s", "--check"])
    };
    let outside = json!([
        conflict("operations/getZone", "schemas/Zone"),
        conflict("operations/other", "operations/other"),
        conflict("operations/track", "operations/track/output")
    ]);
    let r = check(outside.clone(), false).code(0);
    assert!(
        r.stdout.ends_with(
            "\nfound nothing stale, unmatched or in conflict; 3 conflicts outside what the document binds\n"
        ),
        "{}",
        r.stdout
    );
    // The rows and their remedies stay, for an author who would take them,
    // each saying it is counted apart.
    assert!(
        r.stdout.contains(
            "\n  conflict    operations/getZone with schemas/Zone: another shape; outside what the document binds\n"
        ),
        "{}",
        r.stdout
    );
    assert!(
        r.stderr.contains(
            "hint: ob source pull doc s --check -F json shows the schemas the source offers"
        ),
        "{}",
        r.stderr
    );
    // A passing check still says what it compared.
    assert!(
        r.stderr.contains("hint: the check compared s's bindings"),
        "{}",
        r.stderr
    );
    // Zone reached from what b realizes, through Point.
    let r = check(outside, true).code(1);
    assert!(
        r.stdout
            .ends_with("\nfound 1 conflict; 2 conflicts outside what the document binds\n"),
        "{}",
        r.stdout
    );
    assert!(
        r.stdout
            .contains("\n  conflict    operations/getZone with schemas/Zone: another shape\n"),
        "{}",
        r.stdout
    );
    // An operation b realizes, met as an identifier's place, as an operation
    // the item's names also identify, or through what two entries read alike
    // differ in.
    for met in [
        conflict("operations/x", "operations/op/input"),
        json!({"status":"conflict","item":"operations/x","existing":"operations/other","alsoIdentifies":["operations/op"],"offered":{},"reasonCode":"c","message":"two operations"}),
        json!({"status":"conflict","item":"operations/x","existing":"operations/other","through":["operations/op/input"],"offered":{},"reasonCode":"c","message":"through"}),
    ] {
        let r = check(json!([met]), false).code(1);
        assert!(r.stdout.ends_with("\nfound 1 conflict\n"), "{}", r.stdout);
    }
    // The identifier is what both would declare, so the row names it.
    let mut met = conflict("operations/x", "operations/op/input");
    met["identifier"] = json!("urn:point");
    let r = check(json!([met]), false).code(1);
    let row = "  conflict    operations/x with operations/op/input over the identifier urn:point";
    assert!(r.stdout.contains(row), "{}", r.stdout);
    let r = s.cmd(&["pull", "doc", "s", "--dry-run"]).code(0);
    assert!(
        r.stderr.contains("\nno change; 1 conflict left out\n"),
        "{}",
        r.stderr
    );
}

/// Choice 77 (item 15; e2e9-agent step 5): which of an operation's schemas a
/// conflict over it offers differently is in the report, as in the row, for
/// each such conflict, by the operation it meets.
#[test]
fn a_report_says_which_schemas_a_conflict_over_an_operation_differs_in() {
    let s = Session::new();
    let conflict = |item: &str, existing: &str, offered: Value| json!({"status":"conflict","item":item,"existing":existing,"offered":offered,"reasonCode":"c","message":"another shape"});
    let report = json!({"added":[],"exhaustive":true,
        "existing":[{"binding":"b","status":"current"}],
        "omitted":[
            conflict("operations/x","operations/op",json!({"input":{"type":"string"},"output":{"type":"string"}})),
            {"status":"excluded","item":"operations/hook","rule":"r","reasonCode":"e","message":"not callable"},
            conflict("schemas/S","schemas/S",json!({"type":"string"})),
            conflict("operations/two","operations/two",json!({"input":{"type":"string"},"aliases":["op"]})),
            conflict("operations/y","operations/two/input",json!({"type":"integer"})),
            conflict("operations/z","operations/op",json!({"output":false}))]});
    s.put_result(report, json!({}));
    let mut d = s.doc();
    d["operations"]["two"] = json!({"input":{"type":"string","title":"mine"}});
    d["schemas"] = json!({"S":{"type":"integer"}});
    s.put("doc", &d.to_string());
    for (args, code) in [(&["--check"][..], 1), (&[], 0), (&["--dry-run"], 0)] {
        let r = s
            .cmd(&[&["pull", "doc", "s", "-F", "json"], args].concat())
            .code(code);
        assert_eq!(
            r.json()["sources"][0]["differs"],
            json!([
                {"entry":"operations/op","slots":["input","output"]},
                {"entry":"operations/two","slots":[]},
                {"entry":"operations/op","slots":["output"]}])
        );
    }
    let r = s.cmd(&["pull", "doc", "s"]).code(0);
    assert!(
        r.stderr
            .contains("operations/x with operations/op (input and output schemas differ): ")
            && r.stderr
                .contains("operations/z with operations/op (output schema differs): "),
        "{}",
        r.stderr
    );
    s.put_result(
        json!({"added":[],"exhaustive":true,"existing":[{"binding":"b","status":"current"}]}),
        json!({}),
    );
    let r = s.cmd(&["pull", "doc", "s", "-F", "json"]).code(0);
    assert_eq!(r.json()["sources"][0]["differs"], json!([]));
}

/// A key is any nonempty string, and so is a prefix. The label of what the document
/// holds writes a tilde in a key as ~0 and a slash as ~1. An item has its key as it is.
#[test]
fn keys_with_slashes_and_tildes_are_the_same_keys_in_every_label() {
    let s = Session::new();
    let conflict = |item: &str, existing: &str| {
        json!({"status":"conflict","item":item,"existing":existing,
            "offered":{"input":{"type":"string"}},"reasonCode":"c","message":"another shape"})
    };
    let both = "sources s and t both pull with the prefix billing/; use --prefix to give one of them another prefix";
    let run = |key: &str, omitted: Value, owned: &str| {
        s.put_result(
            json!({"added":[],"exhaustive":true,
                "existing":[{"binding":"b","status":"current"}],"omitted":[omitted]}),
            json!({}),
        );
        let mut d = s.doc();
        for operation in [key, "other"] {
            d["operations"][operation] = json!({"input":{"type":"integer"}});
        }
        d["operations"]["uses"] = json!({"input":{"$ref":"#/schemas/T~1x~0y"}});
        d["schemas"] = json!({"T/x~y":{"type":"integer"}});
        for source in ["s", "t"] {
            d["sources"][source]["kind"] = json!("test@1");
            d["sources"][source]["x-ob-pull"] = json!({"prefix":"billing/"});
        }
        d["bindings"]["t"] = json!({"source":"t","operation":owned});
        s.put("doc", &d.to_string());
        s.cmd(&["pull", "doc", "s", "--dry-run"]).code(0).stderr
    };
    // The item is the entry that it meets, so the entry is not named twice.
    let key = "billing/a~b";
    let met = "operations/billing~1a~0b";
    let said = run(key, conflict("operations/billing/a~b", met), key);
    assert!(
        said.contains("operations/billing/a~b (input schema differs): "),
        "{said}"
    );
    assert!(!said.contains(met), "{said}");
    assert!(said.contains(both), "{said}");
    // Only a binding of the other source to that operation is a reason for the hint.
    let said = run(key, conflict("operations/billing/a~b", met), "other");
    assert!(!said.contains(both), "{said}");
    // An operation whose key ends in /input is another thing than an input.
    let slot = conflict("operations/other/input", "operations/other/input");
    let said = run("other/input", slot, "other/input");
    assert!(
        said.contains("operations/other/input with operations/other/input"),
        "{said}"
    );
    // The label of an input goes on after the key, and it is a part of that operation.
    let slot = conflict("operations/new", "operations/other/input");
    assert!(run(key, slot.clone(), "other").contains(both));
    assert!(!run("other/input", slot, "other/input").contains(both));
    // The operations that refer to a schema are found by its key.
    let schema = conflict("operations/new", "schemas/T~1x~0y");
    let said = run(key, schema, "uses");
    assert!(said.contains(both), "{said}");

    for prefix in ["billing/", "-billing", "~", " "] {
        s.put_result(
            json!({"added":[],"exhaustive":true,"existing":[{"binding":"b","status":"current"}]}),
            json!({}),
        );
        let option = format!("--prefix={prefix}");
        s.cmd(&["pull", "doc", "s", &option]).code(0);
        assert_eq!(s.doc()["sources"]["s"]["x-ob-pull"]["prefix"], prefix);
        s.cmd(&["pull", "doc", "s", "--check"]).code(0);
    }
    let before = s.text("doc");
    s.cmd(&["pull", "doc", "s", "--prefix="]).code(2);
    assert_eq!(s.text("doc"), before);
}

// Round two: STYLE.md (style-audit/INVENTORY.md) and the end-to-end reports.

#[test]
fn an_edit_refuses_a_read_only_document_as_every_edit_does() {
    let s = Session::new();
    let doc = json!({"openbindings":"0.2.0","operations":{"op":{}},"sources":{"s":{"kind":"x@1"}},"bindings":{"b":{"operation":"op","source":"s"}}}).to_string();
    s.put("doc", &doc);
    let read_only = |yes| {
        let mut permissions = fs::metadata(s.path("doc")).unwrap().permissions();
        permissions.set_readonly(yes);
        fs::set_permissions(s.path("doc"), permissions).unwrap();
    };
    read_only(true);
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
    assert_eq!(
        s.cmd(&["add", "doc", "t", "--kind", "empty@1"])
            .code(2)
            .stderr,
        "error: cannot write doc: it is read-only\nhint: make it writable or edit a writable copy\n"
    );
    assert_eq!(s.text("doc"), doc);
    // Windows removes no file that is read-only.
    read_only(false);
}

#[test]
fn refusals_name_the_entry_and_the_remedy() {
    let s = Session::new();
    let doc = json!({"openbindings":"0.2.0","operations":{"op":{}},"sources":{"s":{"kind":"x@1"},"t":{"kind":"x@1"}},"bindings":{"b":{"operation":"op","source":"s"},"c":{"operation":"op","source":"s"}}}).to_string();
    s.put("doc", &doc);
    // S3-3: a suggestion names something that exists, plain.
    assert_eq!(
        s.cmd(&["pull", "doc", "ss", "--check"]).code(2).stderr,
        "error: no source named \"ss\" in doc\nhint: did you mean s?\n"
    );
    assert_eq!(s.text("doc"), doc);
}

#[test]
fn add_errors_name_the_value_and_the_way_out() {
    let s = Session::new();
    s.put("doc", EMPTY);
    let kept = format!(
        "error: --kind is required without a terminal\nhint: ob source add doc x --kind '<kind>' --data '{{}}' --replace --context {} runs without a terminal\nhint: ob kind shows the kinds this ob supports and for what, and ob kind '<kind>' the data its sources take\n",
        at("c.json")
    );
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
            "error: --data file nope.json does not exist\nhint: give the path of an existing file\n",
        ),
        (
            vec!["add", "doc", "x", "--kind", "test@1", "--data", "{"],
            "error: --data is not JSON: expected a quoted object member name at byte 1\nhint: correct the JSON at the reported byte\n",
        ),
        // Round 17, item 9 (panel g16, Fable 6, Sol 7): what a terminal would
        // ask for, the hints give a script: the attempt with its options
        // kept, what it still needs, and where ob shows the kind's data.
        (
            vec!["add", "doc", "x"],
            "error: --from or --kind is required without a terminal\nhint: ob source add doc x --from '<file-or-url>' adds an OpenAPI 2.0, 3.0, 3.1 or 3.2 description, under the kind its edition selects\nhint: ob source add doc x --from '<file-or-url>' adds the Usage 7.7 file of a command-line program, under local.usage-7.7.r2\nhint: ob source add doc x --kind '<kind>' runs without a terminal for a kind whose sources carry no data\nhint: ob kind shows the kinds this ob supports and for what. If ob kind '<kind>' shows a source-data schema, add --data '<data>'\n",
        ),
        (
            vec![
                "add",
                "doc",
                "x",
                "--data",
                "{}",
                "--replace",
                "--context",
                "@c.json",
            ],
            &kept,
        ),
        (
            vec![
                "add",
                "doc",
                "x",
                "--kind",
                "test@1",
                "--dry-run",
                "-F",
                "json",
            ],
            "error: --data is required without a terminal\nhint: ob source add doc x --kind test@1 --data '<data>' --dry-run -F json runs without a terminal\nhint: ob kind test@1 shows the data its sources take\n",
        ),
        (
            vec!["add", "https://host/doc", "x", "--kind", "test@1"],
            "error: the document to change must be a path or -\nhint: ob source add --help shows the syntax\n",
        ),
        (
            vec!["pull", "HTTP://host/doc", "--check"],
            "error: the document to change must be a path or -\nhint: ob source pull --help shows the syntax\n",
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
            "error: --context file nope.json does not exist\nhint: give the path of an existing file\n",
        ),
    ] {
        let stderr = s.cmd(&args).code(2).stderr;
        if args.contains(&"-F") {
            let mut expected = expected.trim_end().split("\nhint: ");
            let message = expected.next().unwrap().strip_prefix("error: ").unwrap();
            let report: Value = serde_json::from_str(stderr.lines().last().unwrap()).unwrap();
            assert_eq!(report["code"], "ERR_USAGE");
            assert_eq!(report["message"], message);
            assert_eq!(report["hints"], json!(expected.collect::<Vec<_>>()));
        } else {
            assert_eq!(stderr, expected, "{args:?}");
        }
    }
    assert_eq!(s.text("doc"), EMPTY);
}

#[test]
fn add_without_a_kind_hints_a_command_for_sources_that_take_no_data() {
    let s = Session::new();
    s.put("doc", EMPTY);
    let missing_kind = s
        .cmd(&["add", "doc", "x", "--dry-run", "-F", "json"])
        .code(2);
    let report: Value = serde_json::from_str(missing_kind.stderr.lines().last().unwrap()).unwrap();
    assert_eq!(report["code"], "ERR_USAGE");
    assert_eq!(
        report["message"],
        "--from or --kind is required without a terminal"
    );
    assert_eq!(
        report["hints"],
        json!([
            "ob source add doc x --from '<file-or-url>' --dry-run -F json adds an OpenAPI 2.0, 3.0, 3.1 or 3.2 description, under the kind its edition selects",
            "ob source add doc x --from '<file-or-url>' --dry-run -F json adds the Usage 7.7 file of a command-line program, under local.usage-7.7.r2",
            "ob source add doc x --kind '<kind>' --dry-run -F json runs without a terminal for a kind whose sources carry no data",
            "ob kind shows the kinds this ob supports and for what. If ob kind '<kind>' shows a source-data schema, add --data '<data>'"
        ])
    );
    let no_data = s
        .cmd(&[
            "add",
            "doc",
            "x",
            "--kind",
            "empty@1",
            "--dry-run",
            "-F",
            "json",
        ])
        .code(0);
    assert_eq!(no_data.json()["added"], json!(["x"]));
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
            "warning: the context stored for source p would be removed; ob context list doc p shows it\n"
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

fn proposal_only_doc() -> Value {
    let additions = json!({"operations":{"new":{"output":{"$ref":"#/schemas/Public"}}},"schemas":{"Public":{"type":"string"},"Only":{"type":"integer"}},"bindings":{"b":{"operation":"new","source":"s"}}});
    let report = json!({"added":[{"binding":"b","operation":"new"}],"exhaustive":true,"existing":[{"binding":"existing","status":"stale","change":"non-breaking","proposal":{"output":{"$ref":"#/schemas/Only"}}}]});
    json!({"openbindings":"0.2.0","operations":{"old":{}},"sources":{"s":{"kind":"test@1","data":{"result":{"additions":additions,"report":report}}}},"bindings":{"existing":{"source":"s","operation":"old"}}})
}

#[test]
fn named_apply_updates_only_the_selected_binding_without_suppressing_future_drift() {
    let s = Session::new();
    let mut doc = json!({"openbindings":"0.2.0","operations":{},"sources":{},"bindings":{}});
    for (source, keys) in [("one", &["a", "b"][..]), ("two", &["c"][..])] {
        let mut existing = vec![];
        for key in keys {
            doc["operations"][key] = json!({});
            doc["bindings"][key] = json!({"operation":key,"source":source,"data":{"version":1}});
            existing.push(
                json!({"binding":key,"status":"stale","change":"non-breaking",
                "proposal":{"data":{"version":2}}}),
            );
        }
        doc["sources"][source] = json!({"kind":"test@1","data":{"result":{
            "additions":{},"report":{"added":[],"existing":existing,"exhaustive":true}
        }}});
    }
    s.put("doc", &doc.to_string());
    let check = s.cmd(&["pull", "doc", "--check"]).code(1);
    assert!(
        check.stdout.contains("found 3 stale entries"),
        "{}",
        check.stdout
    );
    assert!(!check.stderr.contains("--keep="));
    let apply = ["pull", "doc", "one", "--apply=bindings/b"];
    let dry = s.cmd(&[&apply[..], &["--dry-run"]].concat()).code(0);
    assert!(
        dry.stderr.contains("would apply 1 proposal"),
        "{}",
        dry.stderr
    );
    assert_eq!(s.doc(), doc);
    let source = &s
        .cmd(&[&apply[..], &["-F", "json"]].concat())
        .code(0)
        .json()["sources"][0];
    assert_eq!(source["appliedProposals"], json!(["bindings/b"]));
    assert!(source.get("kept").is_none());
    let mut stored = s.doc();
    assert_eq!(stored["bindings"]["a"], doc["bindings"]["a"]);
    assert_eq!(stored["bindings"]["b"]["data"], json!({"version":2}));
    assert_eq!(stored["sources"], doc["sources"]);
    // The next release proposes new data for both bindings.
    for entry in stored["sources"]["one"]["data"]["result"]["report"]["existing"]
        .as_array_mut()
        .unwrap()
    {
        entry["proposal"]["data"]["version"] = json!(3);
    }
    s.put("doc", &stored.to_string());
    let check = s.cmd(&["pull", "doc", "one", "--check"]).code(1);
    assert!(
        check.stdout.contains("found 2 stale entries"),
        "{}",
        check.stdout
    );
    assert!(!check.stderr.contains("--keep="));
}

#[test]
fn stale_proposals_can_have_independent_conflict_notices() {
    for mixed in [false, true] {
        let s = Session::new();
        let mut doc = proposal_only_doc();
        doc["sources"]["s"]["kind"] = json!("delegate@1");
        if mixed {
            doc["operations"]["other"] = json!({});
            doc["bindings"]["pending"] = json!({"operation":"other","source":"s"});
            doc["sources"]["s"]["data"]["result"]["report"]["existing"].as_array_mut().unwrap().push(json!({
                "binding":"pending","status":"unassessed","reasonCode":"delegate.unresolved","message":"No assessment available."
            }));
        }
        doc["sources"]["s"]["x-ob-pull"] = json!({"kept":{"existing":"old","pending":"old"}});
        let mut saved = doc;
        let notices = json!([{"code":"delegate.conflict","message":"The response conflicts with the output."}]);
        saved["sources"]["s"]["data"]["result"]["report"]["existing"][0]["notices"] =
            notices.clone();
        s.put("doc", &saved.to_string());
        let text = s.cmd(&["pull", "doc", "s", "--check"]).code(1).stdout;
        assert!(
            text.contains("The response conflicts with the output."),
            "{text}"
        );
        assert!(
            !text.contains("nothing stale, unmatched or in conflict"),
            "{text}"
        );
        let expected = if mixed {
            "stale        bindings/existing"
        } else {
            "stale       bindings/existing"
        };
        assert!(text.contains(expected), "{text}");
        assert_eq!(
            text.contains("unassessed   bindings/pending"),
            mixed,
            "{text}"
        );
        let result = s
            .cmd(&["pull", "doc", "s", "--check", "-Fjson"])
            .code(1)
            .json();
        assert!(result["sources"][0].get("kept").is_none());
        assert_eq!(
            result["sources"][0]["report"]["existing"][0]["notices"],
            notices
        );
        assert_eq!(s.doc(), saved);
    }
}
#[test]
fn legacy_data_cannot_suppress_changed_proposals_and_their_required_additions() {
    let s = Session::new();
    let mut doc = proposal_only_doc();
    let result = &mut doc["sources"]["s"]["data"]["result"];
    result["report"]["existing"][0]["proposal"]["data"] = json!({"x":125,"y":true});
    result["additions"]["schemas"]["Only"] = json!({"$ref":"#/schemas/Leaf"});
    result["additions"]["schemas"]["Leaf"] = json!({"type":"integer"});
    doc["sources"]["s"]["x-ob-pull"] = json!({"kept":{"existing":"old"}});
    s.put("doc", &doc.to_string());
    s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    assert!(s.doc().get("schemas").is_none());
    let result = &mut doc["sources"]["s"]["data"]["result"];
    result["report"]["existing"][0]["message"] = json!("New wording");
    result["report"]["existing"][0]["change"] = json!("dangerous");
    result["additions"]["schemas"]["Public"] = json!({"type":"boolean"});
    let spelled = doc
        .to_string()
        .replace(r#""x":125,"y":true"#, r#""y":true,"x":1.25e2"#);
    assert_ne!(spelled, doc.to_string());
    s.put("doc", &spelled);
    s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    assert_eq!(s.text("doc"), spelled);
    doc["sources"]["s"]["data"]["result"]["additions"]["schemas"]["Leaf"]["type"] = json!("string");
    s.put("doc", &doc.to_string());
    s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    s.cmd(&["pull", "doc", "s", "--apply"]).code(3);
    assert_eq!(s.doc(), doc);
    // Replay the same offers for an explicit apply.
    s.put("doc", &doc.to_string());
    s.cmd(&["pull", "doc", "s", "--apply=bindings/existing"])
        .code(0);
    let applied = s.doc();
    assert_eq!(
        applied["sources"]["s"]["x-ob-pull"],
        doc["sources"]["s"]["x-ob-pull"]
    );
    assert_eq!(applied["schemas"]["Leaf"]["type"], "string");
    assert_eq!(applied["schemas"]["Only"]["$ref"], "#/schemas/Leaf");
    assert_eq!(
        applied["bindings"]["existing"]["data"],
        json!({"x":125,"y":true})
    );
    s.put("doc", &doc.to_string());
    s.cmd(&["pull", "doc", "s"]).code(0);
    let written = s.doc();
    assert_eq!(written["bindings"]["existing"], doc["bindings"]["existing"]);
    assert!(written["bindings"]["b"].is_object());
    assert!(written["schemas"].get("Only").is_none());
    doc["sources"]["s"]["data"]["result"]["report"]["existing"][0] =
        json!({"binding":"existing","status":"current"});
    s.put("doc", &doc.to_string());
    s.cmd(&["pull", "doc", "s", "--check"]).code(0);
    assert_eq!(s.doc(), doc);
    s.cmd(&["pull", "doc", "s"]).code(0);
    assert_eq!(
        s.doc()["sources"]["s"]["x-ob-pull"],
        doc["sources"]["s"]["x-ob-pull"]
    );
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
        "s   test@1   read in full\n  stale       bindings/existing: declares old's output (proposal, non-breaking)\n  added       operations/new, bindings/b\n  added       schemas/Public\nadded 1 operation, 1 schema and 1 binding; 1 proposal left as it is\nhint: ob source pull doc s --apply applies every proposal, --apply=<entry> the named ones\n"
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
        r.stderr.contains(
            "  applied            bindings/existing: declares old's output (non-breaking)\n"
        ) && r.stderr.contains(
            "  a pull would add   operations/new, bindings/b\n  added              schemas/Only\n"
        ),
        "{}",
        r.stderr
    );
    let written = s.doc();
    assert_eq!(
        written["operations"],
        json!({"old":{"output":{"$ref":"#/schemas/Only"}}})
    );
    assert_eq!(written["schemas"], json!({"Only":{"type":"integer"}}));
    assert!(written["bindings"].get("b").is_none());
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
    // Item 5: a name for another part is suggested, never taken: the
    // proposal for a bare binding key, for a reference spelling, and for
    // the one binding of the operation named.
    for typed in ["existing", "#/bindings/existing", "bindings/old"] {
        assert_eq!(
            s.cmd(&["pull", "doc", "s", &format!("--apply={typed}")])
                .code(2)
                .stderr,
            format!(
                "error: no proposal named {}\nhint: did you mean bindings/existing?\n",
                serde_json::to_string(typed).unwrap()
            )
        );
    }
    s.put("doc", &doc);
    for (typed, hint) in [("new", "b"), ("bindings/new", "bindings/b")] {
        assert_eq!(
            s.cmd(&["pull", "doc", "s", "--add", typed]).code(2).stderr,
            format!("error: no added binding named \"new\"\nhint: did you mean {hint}?\n")
        );
    }
    assert_eq!(s.text("doc"), doc);
    s.put("doc", &proposal_only_doc().to_string());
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
    // A bare --apply takes no word, so the entry typed after it is read as a
    // source, which no entry can name; any other word is a source's name.
    for entry in ["schemas/Task", "bindings/existing", "sources/s"] {
        for args in [&[][..], &["s"]] {
            let r = s.cmd(&[&["pull", "doc"], args, &["--apply", entry]].concat());
            assert_eq!(
                r.code(2).stderr,
                format!(
                    "error: no source named \"{entry}\" in doc\nhint: did you mean --apply={entry}?\n"
                )
            );
        }
    }
    for args in [
        &["--apply", "operations/old"][..],
        &["--apply=schemas/Task", "schemas/Task"],
        &["schemas/Task"],
    ] {
        let r = s.cmd(&[&["pull", "doc"], args].concat()).code(2);
        assert!(
            r.stderr.ends_with(" in doc; it has 1 source\n  s\n"),
            "{}",
            r.stderr
        );
    }
    s.put("doc", EMPTY);
    assert_eq!(
        s.cmd(&["pull", "doc", "nosuch"]).code(2).stderr,
        "error: no source named \"nosuch\" in doc; it has no sources\nhint: add a source with ob source add, or choose a document that contains the source\n"
    );
    // Past a screenful, the command that lists them stands for the names
    // (A-P6 of e2e10; 'ob help documents', "Names").
    let keys: Vec<String> = (0..21).map(|n| format!("b{n:02}")).collect();
    let mut doc = json!({"openbindings":"0.2.0","operations":{"op":{}},"bindings":{}});
    let mut report = json!({"added":[],"exhaustive":true,"existing":[]});
    let mut additions = json!({"operations":{},"bindings":{}});
    for key in &keys {
        let (new, operation) = (format!("n{key}"), format!("o{key}"));
        doc["bindings"][key] = json!({"source":"s","operation":"op"});
        let existing =
            json!({"binding":key,"status":"stale","change":"non-breaking","proposal":{"data":1}});
        report["existing"].as_array_mut().unwrap().push(existing);
        additions["operations"][&operation] = json!({});
        additions["bindings"][&new] = json!({"source":"s","operation":operation});
        let added = json!({"binding":new,"operation":operation});
        report["added"].as_array_mut().unwrap().push(added);
    }
    doc["sources"] =
        json!({"s":{"kind":"test@1","data":{"result":{"report":report,"additions":additions}}}});
    s.put("doc", &doc.to_string());
    let hint = |keys: &str| format!("hint: ob source pull doc{keys} --check lists them\n");
    for (args, what, keys) in [
        (
            &["s", "--add", "absent"][..],
            "added binding named \"absent\"; the pull has 21 added bindings",
            " s",
        ),
        (
            &["s", "--apply=schemas/Unoffered"],
            "proposal named \"schemas/Unoffered\"; the pull has 21 proposals",
            " s",
        ),
        (
            &["--apply=schemas/Unoffered"],
            "proposal named \"schemas/Unoffered\"; the pull has 21 proposals",
            "",
        ),
    ] {
        assert_eq!(
            s.cmd(&[&["pull", "doc"], args].concat()).code(2).stderr,
            format!("error: no {what}\n{}", hint(keys))
        );
    }
    let r = s.stdin(&["pull", "-", "s", "--add", "absent"], &doc.to_string());
    assert!(
        r.stderr
            .ends_with("hint: ob source pull '<obi>' s --check lists them\n"),
        "{}",
        r.stderr
    );
    let listed = s.cmd(&["pull", "doc", "s", "--check"]).code(1).stdout;
    for (i, key) in keys.iter().enumerate() {
        assert!(listed.contains(&format!("bindings/{key}: ")));
        assert_eq!(listed.contains(&format!("bindings/n{key}\n")), i < 10);
    }
    assert!(listed.contains("and 11 more binding additions; -F json lists them all"));
    let full = s
        .cmd(&["pull", "doc", "s", "--check", "-F", "json"])
        .code(1)
        .stdout;
    for key in &keys {
        assert!(full.contains(&format!("\"n{key}\"")));
    }
    s.put_result(
        json!({"added":[],"exhaustive":true,"existing":[{"binding":"b","status":"current"}]}),
        json!({}),
    );
    assert_eq!(
        s.cmd(&["pull", "doc", "s", "--apply=bindings/nope"])
            .code(2)
            .stderr,
        "error: no proposal named \"bindings/nope\"; the pull has no proposals\nhint: run ob source pull doc s --check to inspect the pull before selecting an entry\n"
    );
}

/// R5: an --add whose result is already true is no change, as with a pull
/// that has nothing to add. Only a binding the report finds current is: one
/// that is stale, unmatched or unassessed is not what the source offers, and
/// a name the report does not list names nothing (panel g9, S2).
#[test]
fn an_add_of_a_binding_already_pulled_is_no_change() {
    let s = Session::new();
    let mut doc = selective_doc();
    let report = &mut doc["sources"]["s"]["data"]["result"]["report"];
    report["existing"] = json!([
        {"binding":"kept","status":"current"},
        {"binding":"drift","status":"stale","change":"non-breaking","proposal":{"data":1}},
        {"binding":"gone","status":"unmatched","reasonCode":"gone","message":"target removed"},
        {"binding":"unread","status":"unassessed","reasonCode":"limit","message":"not read"}
    ]);
    doc["bindings"] = json!({"kept":{"source":"s","operation":"old"},"drift":{"source":"s","operation":"old"},"gone":{"source":"s","operation":"old"},"unread":{"source":"s","operation":"old"}});
    let text = doc.to_string();
    s.put("doc", &text);
    for name in ["kept", "bindings/kept"] {
        let r = s.cmd(&["pull", "doc", "s", "--add", name]).code(0);
        assert!(
            r.stderr.contains("  current            bindings/kept\n")
                && r.stderr.contains("\nno change; 1 proposal left as it is;")
                && r.stderr.contains("; 1 unassessed entry left as it was"),
            "{}",
            r.stderr
        );
        assert_eq!(s.text("doc"), text);
    }
    let j = s
        .cmd(&["pull", "doc", "s", "--add", "kept", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(
        (&j["change"], &j["patch"]),
        (&json!("no-change"), &json!([]))
    );
    for name in ["drift", "gone", "unread", "httpApi"] {
        let r = s.cmd(&["pull", "doc", "s", "--add", name]).code(2);
        assert!(
            r.stderr
                .starts_with(&format!("error: no added binding named \"{name}\"")),
            "{}",
            r.stderr
        );
    }
    assert_eq!(
        s.cmd(&["pull", "doc", "s", "--add", "kept", "--add", "reus"])
            .code(2)
            .stderr,
        "error: no added binding named \"reus\"\nhint: did you mean reuse?\n"
    );
    assert_eq!(s.text("doc"), text);
    // Beside one, an addition is still applied, and only that one.
    s.cmd(&["pull", "doc", "s", "--add", "kept", "--add", "b"])
        .code(0);
    let d = s.doc();
    assert_eq!(
        d["bindings"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["b", "drift", "gone", "kept", "unread"]
    );
}

/// R5, choice 76: an --apply=<entry> the report finds current is already
/// true, a binding, a schema or the source entry, as a repeated --add is.
/// Any other name that names no proposal names nothing, an entry of the
/// document the report does not list included.
#[test]
fn an_apply_of_an_entry_the_report_finds_current_is_no_change() {
    let s = Session::new();
    let mut doc = proposal_only_doc();
    doc["schemas"] = json!({"Kept":{},"Local":{}});
    doc["bindings"]["kept"] = json!({"source":"s","operation":"old"});
    doc["bindings"]["gone"] = json!({"source":"s","operation":"old"});
    let result = &mut doc["sources"]["s"]["data"]["result"];
    result["additions"] = json!({"schemas":{"Only":{"type":"integer"}}});
    result["report"]["added"] = json!([]);
    let existing = result["report"]["existing"].as_array_mut().unwrap();
    existing.extend([
        json!({"binding":"kept","status":"current"}),
        json!({"schema":"Kept","status":"current"}),
        json!({"source":"s","status":"current"}),
        json!({"binding":"gone","status":"unmatched","reasonCode":"gone","message":"target removed"}),
    ]);
    let text = doc.to_string();
    s.put("doc", &text);
    for entry in ["bindings/kept", "schemas/Kept", "sources/s"] {
        let apply = format!("--apply={entry}");
        let r = s.cmd(&["pull", "doc", "s", &apply]).code(0);
        assert!(
            r.stderr.contains(&format!("  current     {entry}\n"))
                && r.stderr.contains("\nno change; 1 proposal left as it is;"),
            "{}",
            r.stderr
        );
        assert_eq!(s.text("doc"), text);
        let j = s
            .cmd(&["pull", "doc", "s", &apply, "-F", "json"])
            .code(0)
            .json();
        assert_eq!(
            (&j["change"], &j["sources"][0]["appliedProposals"]),
            (&json!("no-change"), &json!([]))
        );
    }
    for (name, stderr) in [
        (
            "schemas/Local",
            "; the pull has 1 proposal\n  bindings/existing\n",
        ),
        (
            "bindings/gone",
            "; the pull has 1 proposal\n  bindings/existing\nhint: if the target moved, edit the data of bindings/gone to name its new target, then run ob source pull doc s --check\n",
        ),
        (
            "bindings/existin",
            "\nhint: did you mean bindings/existing?\n",
        ),
    ] {
        assert_eq!(
            s.cmd(&["pull", "doc", "s", &format!("--apply={name}")])
                .code(2)
                .stderr,
            format!("error: no proposal named \"{name}\"{stderr}")
        );
    }
    assert_eq!(s.text("doc"), text);
    // Beside one, a proposal is still applied.
    let apply = [
        "pull",
        "doc",
        "s",
        "--apply=bindings/kept",
        "--apply=bindings/existing",
    ];
    let r = s.cmd(&apply).code(0);
    assert!(
        r.stderr.contains("\nadded 1 schema; applied 1 proposal;"),
        "{}",
        r.stderr
    );
}

/// Choice 76: data a pull writes that its kind's own schema rejects, an
/// added binding's, an applied proposal's or the source entry's, gets a
/// warning with each problem where the written document holds it, for a
/// built-in kind and a delegate's alike, and the exit status stays. Data
/// left out of a binding is missing where the kind gives a schema of it, as
/// ob validate --kinds judges it. A kind that gives no schema, or one that
/// gives no verdict on what the data is, says nothing of it.
#[test]
fn a_pull_warns_of_data_its_kinds_schema_rejects() {
    let s = Session::new();
    let doc = |kind: &str| {
        let additions = json!({"operations":{"a":{},"b":{},"c":{}},"bindings":{"a.s":{"operation":"a","source":"s","data":{}},"b.s":{"operation":"b","source":"s","data":{"col":"b"}},"c.s":{"operation":"c","source":"s"}}});
        let report = json!({"exhaustive":true,"added":[{"binding":"a.s","operation":"a"},{"binding":"b.s","operation":"b"},{"binding":"c.s","operation":"c"}],"existing":[
            {"binding":"held.s","status":"current"},
            {"binding":"old.s","status":"stale","change":"non-breaking","proposal":{"data":{"col":5}}},
            {"source":"s","status":"stale","change":"non-breaking","proposal":{"data":{"path":6}}}]});
        json!({"openbindings":"0.2.0","operations":{"old":{}},"sources":{"s":{"kind":kind,"data":{"path":"p","result":{"additions":additions,"report":report}}}},"bindings":{"held.s":{"operation":"old","source":"s","data":{"col":7}},"old.s":{"operation":"old","source":"s","data":{"col":"o"}}}})
    };
    for kind in ["typed@1", "typed@2"] {
        let put = || s.put("doc", &format!("{:#}\n", doc(kind)));
        let warnings = |verb: &str, located: bool| {
            let text = s.text("doc");
            let at = |member: &str, value: &str, message: &str, pointer: &str| {
                if !located {
                    return format!("  {message} (at {pointer})\n");
                }
                let (line, column) = text
                    .lines()
                    .enumerate()
                    .find_map(|(n, l)| {
                        Some((
                            n + 1,
                            l.find(&format!("{member}{value}"))? + member.len() + 1,
                        ))
                    })
                    .unwrap();
                format!("  doc:{line}:{column}: {message} (at {pointer})\n")
            };
            [
                format!("warning: bindings/old.s: the pull {verb} binding data that fails {kind}'s schema\n"),
                at("\"col\": ",
                    "5", "5 is not a string", "/bindings/old.s/data/col"),
                format!("warning: sources/s: the pull {verb} source data that fails {kind}'s schema\n"),
                at("\"path\": ",
                    "6", "6 is not a string", "/sources/s/data/path"),
                format!("warning: bindings/a.s: the pull {verb} binding data that fails {kind}'s schema\n"),
                at("\"data\": ",
                    "{}", "required property \"col\" is missing", "/bindings/a.s/data"),
                format!("warning: bindings/c.s: the pull {verb} no binding data, which {kind}'s schema asks for\n"),
                at("\"c.s\": ", "{", "binding data is missing", "/bindings/c.s"),
            ]
            .concat()
        };
        put();
        let r = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
        assert!(!r.stderr.contains("warning: "), "{}", r.stderr);
        // Only what the run writes: without --apply, the added bindings'.
        let r = s.cmd(&["pull", "doc", "s", "--dry-run"]).code(0);
        assert_eq!(r.stderr.matches("warning: ").count(), 2, "{}", r.stderr);
        let selected = [
            "pull",
            "doc",
            "s",
            "--apply=bindings/old.s",
            "--apply=sources/s",
            "--add",
            "a.s",
            "--add",
            "b.s",
            "--add",
            "c.s",
        ];
        let r = s.cmd(&[&selected[..], &["--dry-run"]].concat()).code(0);
        assert!(
            r.stderr.ends_with(&warnings("would write", false)),
            "{}",
            r.stderr
        );
        for format in [&[][..], &["-F", "json"]] {
            put();
            let r = s.cmd(&[&selected[..], format].concat()).code(0);
            assert!(r.stderr.ends_with(&warnings("wrote", true)), "{}", r.stderr);
        }
    }
    for (kind, missing) in [
        (
            "typed@3",
            "warning: bindings/c.s: the pull wrote no binding data, which typed@3's schema asks for\n  doc:1:",
        ),
        ("test@1", ""),
    ] {
        s.put("doc", &doc(kind).to_string());
        let r = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
        let warnings = r.stderr.matches("warning: ").count();
        assert_eq!(warnings, usize::from(!missing.is_empty()), "{}", r.stderr);
        assert!(r.stderr.contains(missing), "{}", r.stderr);
    }
}

/// Choice 77 (item 6; e2e9-delegate F4): data a check returns that fails the
/// kind's own schema gets the warning a pull gives what it writes, never a
/// refusal, and the summary names the delegate that checked the entry and the
/// JSON the provider. Data that is not what was given is the check's to
/// return, so nothing is said of it.
#[test]
fn an_add_warns_of_data_its_kinds_schema_rejects_and_names_who_checked_it() {
    let s = Session::new();
    let add = |kind: &str, data: &str, more: &[&str], code: i32| {
        let args = ["add", "doc", "two", "--kind", kind, "--data", data];
        s.cmd(&[&args[..], more].concat()).code(code)
    };
    let given = r#"{"path":"p","returns":{"path":42}}"#;
    for (kind, provider, by) in [
        ("typed@1", "built-in", ""),
        ("typed@2", "d_typed", ", checked by delegate d_typed"),
    ] {
        let summary = format!("source two ({kind}, 14 bytes{by})\n");
        let hint = "hint: ob source pull doc two pulls in what it offers\n";
        let warning = |verb: &str, at: &str| {
            format!(
                "warning: sources/two: the source add {verb} source data that fails {kind}'s schema\n  {at}42 is not a string (at /sources/two/data/path)\n"
            )
        };
        for format in [&[][..], &["-F", "json"]] {
            s.put("doc", EMPTY);
            let r = add(kind, given, &[&["--dry-run"], format].concat(), 0);
            assert_eq!(
                r.stderr,
                format!("would add {summary}{}", warning("would write", ""))
            );
            assert_eq!(s.text("doc"), EMPTY);
            let r = add(kind, given, format, 0);
            assert_eq!(
                r.stderr,
                format!("added {summary}{}{hint}", warning("wrote", "doc:5:51: "))
            );
            assert_eq!(s.doc()["sources"]["two"]["data"], json!({"path":42}));
            if !format.is_empty() {
                assert_eq!(r.json()["provider"], provider);
                let message = format!(
                    "sources/two: the source add wrote source data that fails {kind}'s schema"
                );
                assert_eq!(
                    r.json()["warnings"],
                    json!([{"message":message,"details":["doc:5:51: 42 is not a string (at /sources/two/data/path)"]}])
                );
            }
        }
        // An entry the document already holds writes nothing to warn of.
        let r = add(kind, given, &["-F", "json"], 0);
        assert_eq!(r.stderr, "no change\n");
        assert_eq!(r.json()["provider"], provider);
        let r = add(kind, r#"{"path":"p"}"#, &["--replace", "-F", "json"], 0);
        assert_eq!(
            r.stderr,
            format!(
                "replaced source two ({kind}, 15 bytes{by})\nhint: ob source pull doc two pulls in what it offers\n"
            )
        );
        assert_eq!(r.json()["provider"], provider);
        let r = add(kind, r#"{"path":"p"}"#, &["-F", "json"], 0);
        assert_eq!(r.stderr, "no change\n");
        assert_eq!(r.json()["provider"], provider);
    }
    // Data the check dropped, where the kind gives a schema of it, is
    // missing, as ob validate --kinds judges the same entry (B-P5 of e2e10).
    for kind in ["typed@1", "typed@2"] {
        s.put("doc", EMPTY);
        let by = if kind == "typed@2" {
            ", checked by delegate d_typed"
        } else {
            ""
        };
        let warning = |verb: &str, at: &str| {
            format!(
                "warning: sources/two: the source add {verb} no source data, which {kind}'s schema asks for\n  {at}source data is missing (at /sources/two)\n"
            )
        };
        let dropped = r#"{"path":"p","drops":true}"#;
        let r = add(kind, dropped, &["--dry-run"], 0);
        assert_eq!(
            r.stderr,
            format!(
                "would add source two ({kind}{by})\n{}",
                warning("would write", "")
            )
        );
        let r = add(kind, dropped, &["-F", "json"], 0);
        assert_eq!(
            r.stderr,
            format!(
                "added source two ({kind}{by})\n{}hint: ob source pull doc two pulls in what it offers\n",
                warning("wrote", "doc:5:12: ")
            )
        );
    }
    // A schema that gives no verdict on the data says nothing of it.
    s.put("doc", EMPTY);
    let r = add("test@1", r#"{"returns":7}"#, &[], 0);
    assert_eq!(
        r.stderr,
        "added source two (test@1, 1 bytes)\nhint: ob source pull doc two pulls in what it offers\n"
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
        "s   test@1   read in full\n  stale       bindings/b: new binding data (proposal, non-breaking)\n  unmatched   bindings/gone: target removed (g)\nno change; 1 proposal left as it is; 1 unmatched binding left\nhint: if the target moved, edit the data of bindings/gone to name its new target, then run ob source pull doc s --check\nhint: ob source pull doc s --apply applies every proposal, --apply=<entry> the named ones\nhint: ob source pull doc s --dry-run --prune previews removal of 1 unmatched binding\n"
    );
    assert_eq!(r.stdout, "");
    // e2e6-provider C5: the label column is three spaces past the longest
    // label the report prints, for every row of the report (STYLE S8).
    let r = s.cmd(&["pull", "doc", "s", "--prune", "--dry-run"]).code(0);
    assert_eq!(
        r.stderr,
        "s   test@1   read in full\n  stale         bindings/b: new binding data (proposal, non-breaking)\n  would prune   bindings/gone\nwould prune 1 binding; 1 proposal left as it is\nhint: ob source pull doc s --apply applies every proposal, --apply=<entry> the named ones\n"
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
        "s   test@1   read in full\n  applied     bindings/c: declares op's output (non-breaking)\n  stale       bindings/b: op's input: replaces the schema (proposal, breaking; op is also realized by c, x)\n  unmatched   bindings/d: gone (g)\npreflight for op through c: unknown whether context is newly required\napplied 1 proposal; 1 proposal left for --apply=<entry>; 1 unmatched binding left\nwarning: the proposal for bindings/c changed op's output, which b, x also realize; check that it still does\nhint: if the target moved, edit the data of bindings/d to name its new target, then run ob source pull doc s --check\nhint: ob source pull doc s --apply=bindings/b applies this breaking change to op\nhint: ob source pull doc s --dry-run --prune previews removal of 1 unmatched binding\n"
    );
}

/// The closing line says a bare --apply was given and held proposals back,
/// shared or contested, written or not; a run that did not ask for them, or
/// named others, left them as they are (STYLE S7; panel g9, S5).
#[test]
fn the_closing_line_says_what_a_bare_apply_held_back() {
    let s = Session::new();
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"binding":"b","status":"stale","change":"breaking","proposal":{"input":false}},
        {"binding":"c","status":"stale","change":"dangerous","proposal":{"input":false}}]});
    let doc = json!({"openbindings":"0.2.0",
        "operations":{"one":{"input":true,"aliases":["acme.one"]},"two":{"input":true,"aliases":["acme.two"]}},
        "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":report}}}},
        "bindings":{"b":{"source":"s","operation":"one"},"c":{"source":"s","operation":"two"}}});
    s.put("doc", &doc.to_string());
    let closing = |args: &[&str]| {
        let r = s.cmd(&[&["pull", "doc"], args].concat()).code(0);
        r.stderr
            .lines()
            .find(|line| line.contains(" left "))
            .unwrap_or_default()
            .to_owned()
    };
    let held = "no change; 2 proposals left for --apply=<entry>";
    assert_eq!(closing(&[]), "no change; 2 proposals left as they are");
    assert_eq!(closing(&["--apply"]), held);
    assert_eq!(closing(&["--apply", "--dry-run"]), held);
    assert_eq!(closing(&["--apply", "-F", "json"]), held);
    assert_eq!(
        closing(&["--apply=bindings/b", "--dry-run"]),
        "would apply 1 proposal (1 breaking); 1 proposal left as it is"
    );
    // Contested between the sources of one run.
    let source = |value: Value| json!({"kind":"test@1","data":{"result":{"additions":{},"report":{"added":[],"exhaustive":true,"existing":[{"schema":"Item","status":"stale","change":"non-breaking","proposal":{"schema":value}}]}}}});
    let doc = json!({"openbindings":"0.2.0","operations":{},"schemas":{"Item":{"type":"integer"}},"sources":{"a":source(json!(true)),"b":source(json!(false))}});
    s.put("doc", &doc.to_string());
    assert_eq!(closing(&["--apply"]), held);
    assert_eq!(closing(&[]), "no change; 2 proposals left as they are");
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
        r.stdout.ends_with("\nfound 2 stale entries\n"),
        "{}",
        r.stdout
    );
    assert_eq!(
        r.stderr,
        "hint: ob source pull doc s --apply=bindings/b applies this breaking change to op\nhint: ob source pull doc s --apply applies the other proposals, --apply=<entry> the named ones\n"
    );
    // A dry run leaves the proposal it names in the document, where the plain
    // --apply it hints would hold it back; a run that applies it does not
    // (B-P4 of e2e10).
    let hint = |what: &str| {
        format!(
            "hint: ob source pull doc s --apply applies {what}, --apply=<entry> the named ones\n"
        )
    };
    let named = ["pull", "doc", "s", "--apply=bindings/b"];
    let r = s.cmd(&[&named[..], &["--dry-run"]].concat()).code(0);
    assert!(
        r.stderr.ends_with(&hint("the other proposals")),
        "{}",
        r.stderr
    );
    assert!(!r.stderr.contains("--apply=bindings/b applies"));
    let r = s.cmd(&["pull", "doc", "s", "--apply", "--dry-run"]).code(0);
    assert!(
        r.stderr
            .contains("\nwould apply 1 proposal; 1 proposal left for --apply=<entry>\n"),
        "{}",
        r.stderr
    );
    let r = s
        .cmd(&["pull", "doc", "s", "--apply=bindings/c", "--dry-run"])
        .code(0);
    assert!(
        r.stderr.ends_with(
            "hint: ob source pull doc s --apply=bindings/b applies this breaking change to op\n"
        ),
        "{}",
        r.stderr
    );
    let r = s.cmd(&named).code(0);
    assert!(r.stderr.ends_with(&hint("every proposal")), "{}", r.stderr);
    s.put("doc", &doc.to_string());
    // With nothing else relying on op, --apply applies the breaking
    // proposal, and the row and the closing line still say it was breaking.
    let mut d = s.doc();
    d["bindings"].as_object_mut().unwrap().remove("x");
    s.put("doc", &d.to_string());
    let r = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    assert_eq!(
        r.stderr,
        "hint: ob source pull doc s --apply applies every proposal, --apply=<entry> the named ones\n"
    );
    assert_eq!(
        s.cmd(&["pull", "doc", "s", "--apply"]).code(0).stderr,
        "s   test@1   read in full\n  applied     bindings/b: op's input: replaces the schema (breaking)\n  applied     bindings/c: new binding data (non-breaking)\npreflight for op through b: unknown whether context is newly required\npreflight for op2 through c: unknown whether context is newly required\napplied 2 proposals (1 breaking)\n"
    );
    assert_eq!(s.doc()["operations"]["op"]["input"], false);
}

#[test]
fn plain_apply_also_leaves_a_dangerous_proposal_others_rely_on() {
    // Item 49 (choice 59 revised in choice 74): a dangerous change, the
    // Source Puller's class for one a caller may fail on and for one a kind
    // cannot classify, is held back as a breaking one is.
    let s = Session::new();
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"binding":"b","status":"stale","change":"dangerous","proposal":{"input":false}},
        {"binding":"c","status":"stale","change":"non-breaking","proposal":{"data":{"t":1}}}]});
    let doc = json!({"openbindings":"0.2.0",
        "operations":{"op":{"input":true},"op2":{}},
        "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":report}}},"z":{"kind":"other@1"}},
        "bindings":{"b":{"source":"s","operation":"op"},"c":{"source":"s","operation":"op2"},"x":{"source":"z","operation":"op"}},
        "dependencies":{"calls":{"operation":"op"}}});
    s.put("doc", &doc.to_string());
    let r = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
    assert_eq!(
        r.stderr,
        "s   test@1   read in full\n  applied     bindings/c: new binding data (non-breaking)\n  stale       bindings/b: op's input: replaces the schema (proposal, dangerous; op is also realized by x and is consumed by calls)\npreflight for op2 through c: unknown whether context is newly required\napplied 1 proposal; 1 proposal left for --apply=<entry>\nhint: ob source pull doc s --apply=bindings/b applies this dangerous change to op\n"
    );
    assert_eq!(s.doc()["operations"]["op"]["input"], true);
    s.put("doc", &doc.to_string());
    let r = s.cmd(&["pull", "doc", "s", "--apply", "-F", "json", "--dry-run"]);
    let report = r.code(0).json();
    assert_eq!(
        report["sources"][0]["affected"],
        json!([{"entry":"bindings/b","operation":"op","bindings":["x"],"dependencies":["calls"]}])
    );
    assert_eq!(
        report["sources"][0]["appliedProposals"],
        json!(["bindings/c"])
    );
    // Named, it is applied, with the warning naming what relies on op.
    let r = s.cmd(&["pull", "doc", "s", "--apply=bindings/b"]).code(0);
    assert_eq!(
        r.stderr,
        "s   test@1   read in full\n  applied     bindings/b: op's input: replaces the schema (dangerous)\n  stale       bindings/c: new binding data (proposal, non-breaking)\npreflight for op through b: unknown whether context is newly required\napplied 1 proposal (1 dangerous); 1 proposal left as it is\nwarning: the proposal for bindings/b changed op's input, which x also realizes and calls consumes; check that it still does\nhint: ob source pull doc s --apply applies every proposal, --apply=<entry> the named ones\n"
    );
    assert_eq!(s.doc()["operations"]["op"]["input"], false);
}

/// Choice 75 (item 43): an omitted item's warning gives the rule, when it has
/// one, before the kind's message, since a final parenthesis holds a code.
#[test]
fn an_omitted_items_warning_gives_the_rule_before_the_message() {
    let s = Session::new();
    s.put_result(
        json!({"added":[],"exhaustive":true,"existing":[{"binding":"b","status":"current"}],"omitted":[
            {"status":"excluded","item":"operations/hook","rule":"test@1 section 3","reasonCode":"e","message":"Hooks are not callable."},
            {"status":"excluded","rule":"test@1 section 4","reasonCode":"e","message":"Links are not callable."},
            {"status":"invalid","item":"schemas/S","reasonCode":"i","message":"S is malformed."},
            {"status":"implementation-unsupported","reasonCode":"u","message":"A protocol is not supported."}]}),
        json!({}),
    );
    let r = s.cmd(&["pull", "doc", "s"]).code(0);
    assert_eq!(
        r.stderr,
        "s   test@1   read in full\n  current     bindings/b\nno change; 4 omitted\nwarning: s: excluded operations/hook under test@1 section 3: Hooks are not callable.\nwarning: s: excluded under test@1 section 4: Links are not callable.\nwarning: s: invalid schemas/S: S is malformed.\nwarning: s: implementation-unsupported: A protocol is not supported.\n"
    );
}

/// Replay the OpenAPI puller's Path Item omission independently of its pin.
#[test]
fn check_relays_the_path_and_file_of_a_path_item_omission() {
    let s = Session::new();
    let message = r#"Pull could not read the Path Item at "/rates". The relative reference "shared.yaml#/paths/~1rates" at "/paths/~1rates/$ref" has no base (OA31-020)."#;
    let inventory = json!({"requiredResources":["shared.yaml"]});
    let omission = json!({"status":"implementation-unsupported",
        "reasonCode":"openbindings.openapi.path-item-resource-missing","message":message,
        "details":{"path":"/rates","target":"/paths/~1rates","declaration":"/paths/~1rates/$ref","inventory":inventory}});
    s.put_result(json!({"added":[],"exhaustive":false,"existing":[{"binding":"b","status":"current"}],
        "limitation":{"code":"openbindings.openapi.inventory-incomplete","message":"Incomplete inventory.","details":{"inventory":inventory}},
        "omitted":[omission]}), json!({}));
    let text = s.cmd(&["pull", "doc", "s", "--check"]).code(0);
    assert!(text.stderr.contains(message), "{}", text.stderr);
    let report = s
        .cmd(&["pull", "doc", "s", "--check", "-Fjson"])
        .code(0)
        .json();
    assert_eq!(report["sources"][0]["report"]["omitted"][0], omission);
}

/// Choice 77 (item 25; e2e9-delegate F20): an addition no added binding and
/// no proposal needs is not written, and the pull says so; one a selection
/// left, or only a proposal not applied needs, is not such a one.
#[test]
fn an_addition_nothing_needs_is_not_written_and_is_warned_of() {
    let s = Session::new();
    let report = |existing: Value| {
        json!({"exhaustive":true,"existing":existing,"added":[
        {"binding":"a.s","operation":"a","uses":["schemas/Used"]},{"binding":"c.s","operation":"c"}]})
    };
    let additions = json!({
        "operations":{"a":{"input":{"$ref":"#/schemas/In"}},"c":{"input":{"$ref":"#/schemas/Other"}},"lost":{"output":{"$ref":"#/schemas/Out"}}},
        "schemas":{"In":{"$ref":"#/schemas/Deep"},"Deep":{},"Used":{},"Other":{},"Out":{},"Data":{},"Slot":{"$ref":"#/schemas/Within"},"Within":{},"Second":{},"Entry":{}},
        "bindings":{"a.s":{"operation":"a","source":"s"},"c.s":{"operation":"c","source":"s"}}});
    let stale = |target: &str, key: &str, proposal: Value| json!({target:key,"status":"stale","change":"non-breaking","proposal":proposal});
    s.put_result(
        report(json!([
            stale(
                "binding",
                "b",
                json!({"data":1,"uses":["schemas/Data"],"input":{"$ref":"#/schemas/Slot"}})
            ),
            stale(
                "binding",
                "b2",
                json!({"input":{"$ref":"#/schemas/Second"}})
            ),
            stale(
                "schema",
                "Held",
                json!({"schema":{"items":{"$ref":"#/schemas/Entry"}}})
            )
        ])),
        additions.clone(),
    );
    let mut d = s.doc();
    d["bindings"]["b2"] = json!({"source":"s","operation":"op"});
    d["schemas"] = json!({"Held":{"type":"array"}});
    let doc = d.to_string();
    let needless = |done: &str| {
        ["operations/lost", "schemas/Out"].map(|label| {
            format!(
                "s returned {label}, which no added binding or proposal needs; it {done} written"
            )
        })
    };
    for (args, code, done) in [
        (&["--check"][..], 1, "would not be"),
        (&["--dry-run"], 0, "would not be"),
        (&[], 0, "was not"),
        (&["--add", "a.s"], 0, "was not"),
        (&["--apply=schemas/Held"], 0, "was not"),
    ] {
        s.put("doc", &doc);
        let r = s.cmd(&[&["pull", "doc", "s", "-F", "json"], args].concat());
        let r = r.code(code);
        let warned: Vec<_> = r
            .stderr
            .lines()
            .filter_map(|line| line.strip_prefix("warning: "))
            .filter(|line| line.contains(" needs; "))
            .collect();
        assert_eq!(warned, needless(done), "{args:?}");
        let warnings = r.json()["warnings"].clone();
        let messages: Vec<_> = warnings
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|w| w["message"].as_str().filter(|m| m.contains(" needs; ")))
            .collect();
        assert_eq!(messages, needless(done));
        let written = s.doc();
        assert!(written["operations"].get("lost").is_none());
        assert!(written["schemas"].get("Out").is_none());
    }
    assert!(s.doc()["schemas"].get("Entry").is_some());
    // A pull that leaves nothing needless says nothing.
    let mut whole = additions;
    whole["operations"].as_object_mut().unwrap().remove("lost");
    for schema in ["Out", "Data", "Slot", "Within", "Second", "Entry"] {
        whole["schemas"].as_object_mut().unwrap().remove(schema);
    }
    s.put_result(report(json!([{"binding":"b","status":"current"}])), whole);
    let r = s.cmd(&["pull", "doc", "s"]).code(0);
    assert!(!r.stderr.contains("warning: "), "{}", r.stderr);
}

/// Choice 77 (item 16; e2e9-migrator F1): the closing line counts what the
/// pulls could not represent, conflicts apart, in every mode; a check does
/// not fail on it.
#[test]
fn the_closing_line_counts_what_the_pulls_omitted() {
    let s = Session::new();
    s.put_result(
        json!({"added":[{"binding":"new.s","operation":"new"}],"exhaustive":true,"existing":[{"binding":"b","status":"current"}],"omitted":[
            {"status":"excluded","item":"operations/hook","rule":"r","reasonCode":"e","message":"not callable"},
            {"status":"implementation-unsupported","item":"operations/up","reasonCode":"u","message":"not supported"}]}),
        json!({"operations":{"new":{}},"bindings":{"new.s":{"operation":"new","source":"s"}}}),
    );
    let closing = |args: &[&str], code: i32| {
        let r = s.cmd(&[&["pull", "doc"], args].concat()).code(code);
        let lines = format!("{}{}", r.stdout, r.stderr);
        lines
            .lines()
            .find(|line| line.contains(" omitted"))
            .unwrap_or_default()
            .to_owned()
    };
    assert_eq!(
        closing(&["--check"], 0),
        "found nothing stale, unmatched or in conflict; a pull would add 1 operation and 1 binding; 2 omitted"
    );
    let mut d = s.doc();
    d["sources"]["z"] = json!({"kind":"other@1"});
    let omitted = &mut d["sources"]["s"]["data"]["result"]["report"]["omitted"];
    omitted.as_array_mut().unwrap().push(json!({"status":"conflict","item":"operations/op","existing":"operations/op","offered":{"input":false},"reasonCode":"c","message":"another shape"}));
    s.put("doc", &d.to_string());
    assert_eq!(
        closing(&["--check"], 1),
        "found 1 conflict; a pull would add 1 operation and 1 binding; 2 omitted; 1 source skipped"
    );
    let line = "add 1 operation and 1 binding; 1 conflict left out; 2 omitted; 1 source skipped";
    assert_eq!(closing(&["--dry-run"], 4), format!("would {line}"));
    assert_eq!(closing(&[], 4), line.replace("add ", "added "));
}

/// Choice 76: a pull's report, and an add's, carries each kind of warning the
/// run prints, in the order printed: the guard's, then a dry run's about
/// stored context (a_dry_run_says_what_stored_context_the_edit_would_remove),
/// then the pull's own. Cmd checks the entries against the lines.
#[test]
fn every_report_of_a_source_command_carries_its_warnings() {
    let s = Session::new();
    let found = |args: &[&str], code: i32| {
        let r = s.cmd(&[args, &["-F", "json"]].concat()).code(code);
        assert!(r.stdout.starts_with("{\n  \"formatVersion\": 1,"));
        crate::warnings::check(r.stdout.as_bytes(), r.stderr.as_bytes())
    };
    // What the source omits and loses, an example the pull makes fail, a
    // proposal others rely on, an annotation it has no place for and kind
    // data its kind's schema rejects.
    let added = json!({"binding":"n.s","operation":"n","lossy":[
        {"reasonCode":"l","message":"A part is left out."}]});
    let omitted = json!([
        {"status":"excluded","item":"operations/hook","rule":"test@1 section 3","reasonCode":"e","message":"Hooks are not callable."}]);
    let report = json!({"exhaustive":true,"added":[added],"omitted":omitted,"existing":[
        {"binding":"b","status":"stale","change":"breaking","proposal":{"input":{"type":"string"}}}]});
    let additions = json!({"operations":{"n":{}},"bindings":{"n.s":{"operation":"n","source":"s","data":{"col":5}}}});
    s.put_result(report, additions);
    let mut d = s.doc();
    d["sources"]["s"]["kind"] = json!("typed@1");
    d["operations"]["op"] = json!({"input":{"type":"integer","title":"mine","minimum":0,"examples":[1]},"examples":{"one":{"input":1}}});
    d["dependencies"] = json!({"d":{"operation":"op"}});
    s.put("doc", &d.to_string());
    let guard = "example one of op: the pull changed the schema for its input value, which now fails the input schema";
    let own = |verb: &str, wrote: &str| {
        [
            "s: excluded operations/hook under test@1 section 3: Hooks are not callable."
                .to_owned(),
            "s: bindings/n.s: A part is left out. (l)".to_owned(),
            format!(
                "the proposal for bindings/b {verb} op's input, which d consumes; check that it still does"
            ),
            format!("bindings/n.s: the pull {wrote} binding data that fails typed@1's schema"),
        ]
    };
    let pull = ["pull", "doc", "s", "--apply=bindings/b", "--add", "n.s"];
    let dry = found(&[&pull[..], &["--dry-run"]].concat(), 0);
    assert_eq!(dry[0], guard);
    assert_eq!(dry[1..], own("would change", "would write"));
    assert_eq!(found(&["pull", "doc", "s", "--check"], 1), own("", "")[..2]);
    let applied = found(&pull, 0);
    assert_eq!(applied[0], guard);
    assert_eq!(applied[1..], own("changed", "wrote"));
    // The guard's: a further violation of a rule the document already breaks.
    s.put("doc", r#"{"openbindings":"0.2.0","operations":{"":{}}}"#);
    let add = ["add", "doc", "", "--kind", "test@1", "--data", "{}"];
    let rules: Vec<_> = found(&add, 0)
        .iter()
        .map(|w| w.split(": ").nth(1).unwrap().to_owned())
        .collect();
    assert_eq!(rules, ["OBI-02", "OBI-04"]);
    // And that findings were left out, once there are more than the SDK
    // gives.
    let operations: String = (0..5000)
        .map(|n| format!(r#""o{n}":{{"bad":1}},"#))
        .collect();
    let many = format!(
        r#"{{"openbindings":"0.2.0","operations":{{{}}}}}"#,
        operations.trim_end_matches(',')
    );
    s.put("doc", &many);
    let add = ["add", "doc", "s", "--kind", "test@1", "--data", "{}"];
    assert_eq!(found(&add, 0), ["the SDK retained at most 4,096 findings"]);
}

/// Choice 75: the closing line counts the dangerous proposals applied beside
/// the breaking ones, and says neither where there is none.
#[test]
fn the_closing_line_counts_the_breaking_and_dangerous_proposals_applied() {
    let s = Session::new();
    for (classes, line) in [
        (
            ["breaking", "dangerous"],
            "applied 2 proposals (1 breaking, 1 dangerous)",
        ),
        (
            ["dangerous", "dangerous"],
            "applied 2 proposals (2 dangerous)",
        ),
        (
            ["non-breaking", "dangerous"],
            "applied 2 proposals (1 dangerous)",
        ),
        (["non-breaking", "non-breaking"], "applied 2 proposals"),
    ] {
        let existing: Vec<_> = ["b", "c"]
            .iter()
            .zip(classes)
            .map(|(key, class)| json!({"binding":key,"status":"stale","change":class,"proposal":{"data":{"t":1}}}))
            .collect();
        s.put_result(
            json!({"added":[],"exhaustive":true,"existing":existing}),
            json!({}),
        );
        let mut d = s.doc();
        d["bindings"]["c"] = json!({"source":"s","operation":"op"});
        s.put("doc", &d.to_string());
        let r = s.cmd(&["pull", "doc", "s", "--apply", "--dry-run"]).code(0);
        assert!(
            r.stderr
                .ends_with(&format!("\nwould {}\n", line.replace("applied", "apply"))),
            "{}",
            r.stderr
        );
        let r = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
        assert!(r.stderr.ends_with(&format!("\n{line}\n")), "{}", r.stderr);
    }
}

/// Item 14 of choice 75 (choice 59 revised; e2e8-newcomer F4): an alias is a
/// name others may know the operation by, so a dangerous or breaking
/// proposal on it waits for --apply=<entry>, and the row says which alias.
#[test]
fn plain_apply_leaves_a_dangerous_proposal_on_an_operation_that_carries_an_alias() {
    let s = Session::new();
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"binding":"b","status":"stale","change":"dangerous","proposal":{"input":false}},
        {"binding":"c","status":"stale","change":"non-breaking","proposal":{"output":{"type":"string"}}}]});
    let doc = json!({"openbindings":"0.2.0",
        "operations":{"createNote":{"input":true,"aliases":["acme.notes.createNote"]}},
        "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":report}}},"z":{"kind":"other@1"}},
        "bindings":{"b":{"source":"s","operation":"createNote"},"c":{"source":"s","operation":"createNote"}}});
    s.put("doc", &doc.to_string());
    // The non-breaking proposal on the same operation is applied, and its
    // warning names the other binding alone: its row would too (J11, whose
    // createTask carries an alias).
    let r = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
    assert_eq!(
        r.stderr,
        "s   test@1   read in full\n  applied     bindings/c: declares createNote's output (non-breaking)\n  stale       bindings/b: createNote's input: replaces the schema (proposal, dangerous; createNote is also realized by c and carries the alias acme.notes.createNote)\npreflight for createNote through c: unknown whether context is newly required\napplied 1 proposal; 1 proposal left for --apply=<entry>\nwarning: the proposal for bindings/c changed createNote's output, which b also realizes; check that it still does\nhint: ob source pull doc s --apply=bindings/b applies this dangerous change to createNote\n"
    );
    assert_eq!(s.doc()["operations"]["createNote"]["input"], true);
    let mut doc: Value = doc;
    doc["operations"]["createNote"]["aliases"] =
        json!(["acme.notes.createNote", "acme.notes.other"]);
    doc["bindings"].as_object_mut().unwrap().remove("c");
    doc["sources"]["s"]["data"]["result"]["report"]["existing"] =
        json!([{"binding":"b","status":"stale","change":"breaking","proposal":{"input":false}}]);
    s.put("doc", &doc.to_string());
    let r = s
        .cmd(&["pull", "doc", "s", "--apply", "--dry-run", "-F", "json"])
        .code(0);
    assert!(
        r.stderr.contains(
            " (proposal, breaking; createNote carries the aliases acme.notes.createNote, acme.notes.other)\nno change; 1 proposal left for --apply=<entry>\n"
        ),
        "{}",
        r.stderr
    );
    let j = r.json();
    assert_eq!(
        j["sources"][0]["affected"],
        json!([{"entry":"bindings/b","operation":"createNote","bindings":[],"dependencies":[],"aliases":["acme.notes.createNote","acme.notes.other"]}])
    );
    assert_eq!(j["sources"][0]["appliedProposals"], json!([]));
    // Named, it is applied, with a warning.
    let r = s.cmd(&["pull", "doc", "s", "--apply=bindings/b"]).code(0);
    assert_eq!(
        r.stderr,
        "s   test@1   read in full\n  applied     bindings/b: createNote's input: replaces the schema (breaking)\npreflight for createNote through b: unknown whether context is newly required\napplied 1 proposal (1 breaking)\nwarning: the proposal for bindings/b changed createNote's input, which the aliases acme.notes.createNote, acme.notes.other name; check that the change is right for createNote\n"
    );
    assert_eq!(s.doc()["operations"]["createNote"]["input"], false);
}

/// Item 14 of choice 75 (e2e8-contracts F2): an operation the source
/// realizes through no binding, such as one merged from a shared contract,
/// is not the source's to change, so a dangerous proposal on a schema it
/// reaches waits for --apply=<entry>, and the row says so.
#[test]
fn plain_apply_leaves_a_dangerous_proposal_on_an_operation_the_source_does_not_bind() {
    let s = Session::new();
    let result = |change: &str| {
        json!({"additions":{},"report":{"added":[],"exhaustive":true,"existing":[
        {"schema":"Token","status":"stale","change":change,"proposal":{"schema":{"type":"object"}}},
        {"binding":"b","status":"current"}]}})
    };
    let doc = |change: &str| {
        json!({"openbindings":"0.2.0",
        "operations":{"exchange":{"output":{"$ref":"#/schemas/Token"}},"signIn":{"output":{"$ref":"#/schemas/Token"}}},
        "schemas":{"Token":{"type":"string"}},
        "sources":{"httpApi":{"kind":"test@1","data":{"result":result(change)}}},
        "bindings":{"b":{"source":"httpApi","operation":"signIn"}}})
    };
    s.put("doc", &doc("dangerous").to_string());
    let r = s
        .cmd(&["pull", "doc", "httpApi", "--apply", "-F", "json"])
        .code(0);
    assert_eq!(
        r.stderr,
        "httpApi   test@1   read in full\n  stale       schemas/Token: type string becomes object (proposal, dangerous; compat: incompatible with the current exchange and signIn; exchange has no binding through httpApi)\n  current     bindings/b\nno change; 1 proposal left for --apply=<entry>\nhint: ob source pull doc httpApi --apply=schemas/Token applies this dangerous change to exchange, signIn\n"
    );
    assert_eq!(
        r.json()["sources"][0]["affected"],
        json!([
            {"entry":"schemas/Token","operation":"exchange","bindings":[],"dependencies":[],"bound":false},
            {"entry":"schemas/Token","operation":"signIn","bindings":[],"dependencies":[]}])
    );
    assert_eq!(s.doc()["schemas"]["Token"], json!({"type":"string"}));
    // Each reason the operation counts as shared is in the row, and in the
    // warning once the proposal is applied by name.
    let mut shared = doc("dangerous");
    shared["operations"]["exchange"]["aliases"] = json!(["acme.auth.exchange"]);
    shared["sources"]["z"] = json!({"kind":"other@1"});
    shared["bindings"]["x"] = json!({"source":"z","operation":"exchange"});
    shared["dependencies"] = json!({"calls":{"operation":"exchange"}});
    s.put("doc", &shared.to_string());
    let r = s.cmd(&["pull", "doc", "httpApi", "--check"]).code(1);
    assert!(
        r.stdout.contains("; exchange is also realized by x and is consumed by calls and carries the alias acme.auth.exchange and has no binding through httpApi)\n"),
        "{}",
        r.stdout
    );
    let r = s
        .cmd(&["pull", "doc", "httpApi", "--apply=schemas/Token"])
        .code(0);
    assert!(
        r.stderr.ends_with("\nwarning: the proposal for schemas/Token changed exchange's output, which x also realizes, calls consumes, the alias acme.auth.exchange names and no binding through httpApi realizes; check that the change is right for exchange\n"),
        "{}",
        r.stderr
    );
    assert_eq!(s.doc()["schemas"]["Token"], json!({"type":"object"}));
    // A non-breaking label cannot override an indeterminate output comparison.
    let mut undecided = doc("non-breaking");
    undecided["sources"]["httpApi"]["data"]["result"]["report"]["existing"][0]["proposal"]["schema"] =
        json!({"type":"string","pattern":"^t"});
    s.put("doc", &undecided.to_string());
    let r = s
        .cmd(&["pull", "doc", "httpApi", "--apply", "-F", "json"])
        .code(0);
    assert!(
        r.stderr
            .contains("output compatibility is indeterminate for exchange and signIn"),
        "{}",
        r.stderr
    );
    assert!(r.stderr.contains("--apply=schemas/Token"));
    assert_eq!(s.doc()["schemas"]["Token"], json!({"type":"string"}));
    s.cmd(&["pull", "doc", "httpApi", "--apply=schemas/Token"])
        .code(0);
    assert_eq!(s.doc()["schemas"]["Token"]["pattern"], "^t");
    assert_eq!(r.json()["sources"][0]["affected"][0]["bound"], false);
}

/// A document whose operation `get` returns `S<levels>`, each schema naming
/// the one below it twice, and a pull that proposes `after` for `S0`.
fn twice_named(levels: usize, twice: fn(&Value) -> Value, before: &Value, after: &Value) -> Value {
    let mut schemas = serde_json::Map::from_iter([("S0".to_owned(), before.clone())]);
    for level in 1..=levels {
        let below = json!({"$ref": format!("#/schemas/S{}", level - 1)});
        schemas.insert(format!("S{level}"), twice(&below));
    }
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"schema":"S0","status":"stale","change":"non-breaking","proposal":{"schema":after}},
        {"binding":"b","status":"current"}]});
    json!({"openbindings":"0.2.0",
        "operations":{"get":{"output":{"$ref":format!("#/schemas/S{levels}")}}},
        "schemas":schemas,
        "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":report}}}},
        "bindings":{"b":{"source":"s","operation":"get"}}})
}
/// A small document can name one schema along more paths than could ever be
/// walked. The pull compares each pair once, so it decides at 40 levels what
/// it decides at 4.
#[test]
fn a_pull_judges_a_schema_named_twice_at_each_of_forty_levels() {
    let variants: fn(&Value) -> Value = |s| json!({"anyOf":[s, s]});
    let members: fn(&Value) -> Value =
        |s| json!({"type":"object","properties":{"left":s,"right":s}});
    let recursive = |ty: &str| {
        json!({"type":"object","properties":{
            "next":{"$ref":"#/schemas/S0"},"value":{"type":ty}}})
    };
    let s = Session::new();
    for twice in [variants, members] {
        for (before, after) in [
            (json!({"type":"string"}), json!({"type":"integer"})),
            (json!({"type":["string","null"]}), json!({"type":"string"})),
            (recursive("string"), recursive("integer")),
        ] {
            let verdict = |levels| {
                s.put(
                    "doc",
                    &twice_named(levels, twice, &before, &after).to_string(),
                );
                let r = s
                    .cmd(&["pull", "doc", "s", "--check", "-F", "json"])
                    .code(1);
                assert!(!r.stderr.contains("fixed limit"), "{}", r.stderr);
                r.json()["sources"][0]["compatibility"].clone()
            };
            let expected = verdict(4);
            assert_eq!(expected[0].get("reason"), None);
            for levels in [16, 20, 40] {
                assert_eq!(verdict(levels), expected, "{levels}: {before} / {after}");
            }
        }
    }
}
/// Every proposal of a pull draws on one allowance. When it runs out, the
/// report names each operation it did not assess, a plain --apply leaves the
/// change, and the exit status says there is no verdict.
#[test]
fn a_pull_that_reaches_its_comparison_limit_says_what_it_did_not_assess() {
    let wide = |count: usize| {
        let each =
            |value: fn(usize) -> (String, Value)| Value::Object((0..count).map(value).collect());
        let existing: Vec<_> = (0..count)
            .flat_map(|n| {
                [
                    json!({"schema":format!("S{n:03}"),"status":"stale","change":"non-breaking",
                        "proposal":{"schema":{"type":"string","enum":["a","b"]}}}),
                    json!({"binding":format!("b{n:03}"),"status":"current"}),
                ]
            })
            .collect();
        json!({"openbindings":"0.2.0",
            "operations":each(|n| (format!("get{n:03}"), json!({"output":{"$ref":format!("#/schemas/S{n:03}")}}))),
            "schemas":each(|n| (format!("S{n:03}"), json!({"type":"string"}))),
            "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},
                "report":{"added":[],"exhaustive":true,"existing":existing}}}}},
            "bindings":each(|n| (format!("b{n:03}"), json!({"source":"s","operation":format!("get{n:03}")})))})
    };
    let mut s = Session::new();
    let doc = wide(200).to_string();
    s.put("doc", &doc);
    let verdicts = |r: &Reply| {
        let rows = r.json()["sources"][0]["compatibility"].clone();
        let rows = rows.as_array().unwrap().clone();
        assert_eq!(rows.len(), 200);
        let stopped = rows.iter().filter(|row| row["reason"] == "pull-work-limit");
        assert!(stopped.clone().all(|row| row["verdict"] == "indeterminate"));
        (
            rows.iter()
                .filter(|row| row["verdict"] == "compatible")
                .count(),
            stopped.count(),
        )
    };
    // ob's own limit is far above this pull.
    let r = s.cmd(&["pull", "doc", "s", "-F", "json"]).code(0);
    assert_eq!(verdicts(&r), (200, 0));
    assert!(!r.stderr.contains("not assessed"), "{}", r.stderr);

    // No proposal comes near this one, and together they pass it.
    s.steps = Some(20_000);
    let r = s.cmd(&["pull", "doc", "s", "-F", "json"]).code(4);
    let (compatible, stopped) = verdicts(&r);
    assert!(compatible > 10 && stopped > 10, "{compatible} {stopped}");
    assert_eq!(compatible + stopped, 200);
    let named = "(proposal, non-breaking; compatibility not assessed for get199)";
    assert!(r.stderr.contains(named), "{}", r.stderr);
    assert_eq!(
        r.stderr.matches("compatibility not assessed for").count(),
        stopped
    );
    assert!(
        r.stderr
            .contains("\nwarning: ob reached its fixed limit on all the comparing one pull does,"),
        "{}",
        r.stderr
    );
    assert!(!r.stderr.contains("on one comparison"), "{}", r.stderr);
    // Drift is still a definite no.
    s.cmd(&["pull", "doc", "s", "--check", "-q"]).code(1);
    // A plain --apply takes what was assessed and leaves the rest.
    let r = s
        .cmd(&["pull", "doc", "s", "--apply", "-F", "json"])
        .code(4);
    let after = s.doc();
    let changed = (0..200)
        .filter(|n| after["schemas"][format!("S{n:03}")].get("enum").is_some())
        .count();
    let applied = r.json()["sources"][0]["appliedProposals"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(changed, applied);
    assert_eq!(after["schemas"]["S199"], json!({"type":"string"}));
    // One it names is applied as its author decides.
    s.put("doc", &doc);
    s.cmd(&["pull", "doc", "s", "--apply=schemas/S199"]).code(4);
    assert!(s.doc()["schemas"]["S199"].get("enum").is_some());
    // The pull ob source add runs in the same write ends the add as it would
    // end by itself.
    let mut before = wide(200);
    let new = before["sources"]["s"]["data"].clone();
    before["sources"]["s"]["data"]["result"]["report"]["existing"]
        .as_array_mut()
        .unwrap()
        .pop();
    s.put("new.json", &new.to_string());
    let add = ["add", "doc", "s", "--kind", "test@1", "--data", "@new.json"];
    let add = [&add[..], &["--replace", "--pull"]].concat();
    for (steps, code) in [(Some(20_000), 4), (None, 0)] {
        s.steps = steps;
        s.put("doc", &before.to_string());
        let r = s.cmd(&add).code(code);
        assert_eq!(
            r.stderr.contains("ob reached its fixed limit on"),
            code == 4,
            "{}",
            r.stderr
        );
        assert_eq!(s.doc()["sources"]["s"]["data"], new);
        s.cmd(&["pull", "doc", "s"]).code(code);
    }
}
/// One comparison has a limit of its own, which a small pull can reach. The
/// report says it was that one. The variants differ only at their ends and
/// stand in opposite orders, as in tests/compare.rs.
#[test]
fn a_pull_says_when_one_comparison_reached_its_own_limit() {
    let mut variants: Vec<_> = (0..2_000)
        .map(|n| json!({"const": format!("{}{n}", "x".repeat(1_000))}))
        .collect();
    let before = json!({"anyOf": variants});
    variants.reverse();
    let doc = twice_named(1, |s| s.clone(), &before, &json!({"anyOf": variants}));
    let s = Session::new();
    s.put("doc", &doc.to_string());
    let r = s.cmd(&["pull", "doc", "s", "-F", "json"]).code(4);
    let compatibility = &r.json()["sources"][0]["compatibility"][0];
    assert_eq!(compatibility["reason"], "comparison-work-limit");
    assert_eq!(compatibility["verdict"], "indeterminate");
    assert!(
        r.stderr.contains(
            "\nwarning: ob reached its fixed limit on one comparison, so it did not assess"
        ),
        "{}",
        r.stderr
    );
    assert!(!r.stderr.contains("one pull does"), "{}", r.stderr);
}

/// Round 17, item 1b (panel g16, Astra 1): an operation whose input or output
/// refers to what a proposal writes, through another operation's input or
/// output or a schema, and to a place within either, is an operation the
/// proposal changes, so what relies on it holds the proposal back and its
/// row and JSON `affected` name it.
#[test]
fn a_proposal_changes_every_operation_that_reaches_what_it_writes() {
    let s = Session::new();
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"binding":"complete.s","status":"stale","change":"breaking","proposal":{"input":{"type":"object"}}},
        {"binding":"audit.s","status":"current"}]});
    let doc = json!({"openbindings":"0.2.0",
        "operations":{
            "complete":{"input":{"type":"integer"}},
            "queue":{"input":{"$ref":"#/operations/complete/input"}},
            "audit":{"output":{"$ref":"#/schemas/Entry"}},
            "list":{"output":{"type":"string"}}},
        "schemas":{"Entry":{"$ref":"#/operations/complete/input"}},
        "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":report}}}},
        "bindings":{"complete.s":{"source":"s","operation":"complete"},"audit.s":{"source":"s","operation":"audit"}},
        "dependencies":{"worker":{"operation":"queue"}}});
    s.put("doc", &doc.to_string());
    let r = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
    assert_eq!(
        r.stderr,
        "s   test@1   read in full\n  stale       bindings/complete.s: complete's input: type integer becomes object (proposal, breaking; compat: incompatible with the current complete, audit and queue; queue is consumed by worker and has no binding through s)\n  current     bindings/audit.s\nno change; 1 proposal left for --apply=<entry>\nhint: ob source pull doc s --apply=bindings/complete.s applies this breaking change to audit, queue\n"
    );
    assert_eq!(
        s.doc()["operations"]["complete"]["input"],
        json!({"type":"integer"})
    );
    let j = s
        .cmd(&["pull", "doc", "s", "--check", "-F", "json"])
        .code(1)
        .json();
    // audit's output needs explicit acceptance even without visible dependents.
    assert_eq!(
        j["sources"][0]["affected"],
        json!([
            {"entry":"bindings/complete.s","operation":"complete","bindings":[],"dependencies":[]},
            {"entry":"bindings/complete.s","operation":"audit","bindings":[],"dependencies":[]},
            {"entry":"bindings/complete.s","operation":"queue","bindings":[],"dependencies":["worker"],"bound":false}])
    );
    let r = s
        .cmd(&["pull", "doc", "s", "--apply=bindings/complete.s"])
        .code(0);
    assert!(
        r.stderr.ends_with("\nwarning: the proposal for bindings/complete.s changed queue's input, which worker consumes and no binding through s realizes; check that the change is right for queue\n"),
        "{}",
        r.stderr
    );
    // A schema proposal reaches an operation through another operation's
    // output, at a place within it.
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"schema":"Task","status":"stale","change":"dangerous","proposal":{"schema":{"type":"string"}}},
        {"binding":"get.s","status":"current"}]});
    let doc = json!({"openbindings":"0.2.0",
        "operations":{
            "get":{"output":{"anyOf":[{"$ref":"#/schemas/Task"},{"type":"null"}]}},
            "mirror":{"output":{"$ref":"#/operations/get/output/anyOf/0"}}},
        "schemas":{"Task":{"type":"integer"}},
        "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":report}}}},
        "bindings":{"get.s":{"source":"s","operation":"get"}},
        "dependencies":{"reader":{"operation":"mirror"}}});
    s.put("doc", &doc.to_string());
    let r = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
    assert!(
        r.stderr.contains("(proposal, dangerous; compat: incompatible with the current get and mirror; mirror is consumed by reader and has no binding through s)\n"),
        "{}",
        r.stderr
    );
    assert_eq!(s.doc()["schemas"]["Task"], json!({"type":"integer"}));
    // A proposal that removes what another operation's input refers to
    // removes that input's schema, so --apply leaves it, as it leaves the
    // removal of an operation's own input, rather than refusing the run.
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"binding":"complete.s","status":"stale","change":"non-breaking","proposal":{"remove":["input"]}}]});
    let doc = json!({"openbindings":"0.2.0",
        "operations":{
            "complete":{"input":{"type":"integer"}},
            "queue":{"input":{"$ref":"#/operations/complete/input"}}},
        "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":report}}}},
        "bindings":{"complete.s":{"source":"s","operation":"complete"}},
        "dependencies":{"worker":{"operation":"queue"}}});
    s.put("doc", &doc.to_string());
    assert_eq!(
        s.cmd(&["pull", "doc", "s", "--apply"]).code(0).stderr,
        "s   test@1   read in full\n  stale       bindings/complete.s: removes complete's input (proposal, non-breaking; queue is consumed by worker and has no binding through s)\nno change; 1 proposal left for --apply=<entry>\nhint: ob source pull doc s --apply=bindings/complete.s applies this removal of queue's input\n"
    );
}

/// Choice 77 (item 2; e2e9-delegate F1): what ob's own comparison finds
/// incompatible with an operation others rely on waits for --apply=<entry>,
/// whatever the kind calls it, and so does the removal of its input or
/// output, which the comparison gives no verdict on. The row and the closing
/// line say so. An unshared input alone retains the earlier bulk behavior.
#[test]
fn plain_apply_leaves_what_obs_comparison_finds_incompatible_whatever_the_kind_says() {
    let s = Session::new();
    let doc = |existing: Value, additions: Value| {
        json!({"openbindings":"0.2.0",
        "operations":{"report":{"input":{"type":"object","properties":{"day":{"type":"string"}}},"output":{"type":"string"},"aliases":["acme.report"]},"own":{"input":{"type":["string","integer"]}}},
        "schemas":{"Day":{"type":["string","integer"]}},
        "sources":{"s":{"kind":"test@1","data":{"result":{"additions":additions,"report":{"added":[],"exhaustive":true,"existing":existing}}}}},
        "bindings":{"b":{"source":"s","operation":"report"},"o":{"source":"s","operation":"own"}},
        "dependencies":{"cons":{"operation":"report"}}})
    };
    let tightened =
        json!({"type":"object","properties":{"day":{"type":"string"}},"required":["day"]});
    let stale = |binding: &str, proposal: Value| json!({"binding":binding,"status":"stale","message":"a small change","change":"non-breaking","proposal":proposal});
    let before = doc(
        json!([
            stale("b", json!({"input":tightened})),
            stale("o", json!({"input":{"type":"string"}})),
        ]),
        json!({}),
    );
    s.put("doc", &before.to_string());
    let row = "bindings/b: a small change (proposal, non-breaking; compat: incompatible with the current report; report is consumed by cons and carries the alias acme.report)\n";
    let hint = "hint: ob source pull doc s --apply=bindings/b applies this incompatible change to report\n";
    let r = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    assert!(r.stdout.contains(row), "{}", r.stdout);
    assert_eq!(
        r.stderr,
        format!(
            "{hint}hint: ob source pull doc s --apply applies the other proposals, --apply=<entry> the named ones\n"
        )
    );
    let r = s
        .cmd(&["pull", "doc", "s", "--apply", "-F", "json"])
        .code(0);
    assert_eq!(
        r.stderr,
        format!(
            "s   test@1   read in full\n  applied     bindings/o: a small change (non-breaking; compat: incompatible with the current own)\n  stale       {row}preflight for own through o: unknown whether context is newly required\napplied 1 proposal; 1 proposal left for --apply=<entry>\n{hint}"
        )
    );
    let source = &r.json()["sources"][0];
    assert_eq!(source["appliedProposals"], json!(["bindings/o"]));
    assert_eq!(source["report"]["existing"][0]["change"], "non-breaking");
    assert_eq!(
        source["compatibility"][0],
        json!({"entry":"bindings/b","operation":"report","checkedAs":["realized","consumed"],"verdict":"incompatible"})
    );
    assert_eq!(
        s.doc()["operations"]["report"],
        before["operations"]["report"]
    );
    s.put("doc", &before.to_string());
    let r = s.cmd(&["pull", "doc", "s", "--apply=bindings/b"]).code(0);
    assert!(
        r.stderr.contains("\napplied 1 proposal; 1 proposal left as it is\nwarning: the proposal for bindings/b changed report's input, which cons consumes and the alias acme.report names; check that the change is right for report\n"),
        "{}",
        r.stderr
    );
    assert_eq!(s.doc()["operations"]["report"]["input"], tightened);
    // The proposal is judged with what the pull adds, which it refers to.
    let referring = doc(
        json!([stale("b", json!({"input":{"$ref":"#/schemas/Tight"}})), {"binding":"o","status":"current"}]),
        json!({"schemas":{"Tight":{"type":"object","properties":{"day":{"$ref":"#/schemas/Tighter"}},"required":["day"]},"Tighter":{"type":"string"}}}),
    );
    for schemas in [true, false] {
        let mut referring = referring.clone();
        if !schemas {
            referring.as_object_mut().unwrap().remove("schemas");
        }
        s.put("doc", &referring.to_string());
        let r = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
        assert!(r.stderr.contains(row), "{}", r.stderr);
        assert_eq!(s.doc(), referring);
    }
    // A removal, in the row where the kind's message stands for ob's words.
    let removed = doc(
        json!([
            stale("b", json!({"remove":["input","output"]})),
            stale("o", json!({"remove":["input"]})),
        ]),
        json!({}),
    );
    s.put("doc", &removed.to_string());
    let r = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
    assert_eq!(
        r.stderr,
        "s   test@1   read in full\n  applied     bindings/o: a small change (non-breaking)\n  stale       bindings/b: a small change (proposal, non-breaking; removes report's input and output; report is consumed by cons and carries the alias acme.report)\npreflight for own through o: unknown whether context is newly required\napplied 1 proposal; 1 proposal left for --apply=<entry>\nhint: ob source pull doc s --apply=bindings/b applies this removal of report's input and output\n"
    );
    assert!(s.doc()["operations"]["own"].get("input").is_none());
    let mut unsaid = removed.clone();
    unsaid["sources"]["s"]["data"]["result"]["report"]["existing"] = json!([{"binding":"b","status":"stale","change":"non-breaking","proposal":{"remove":["output"]}}, {"binding":"o","status":"current"}]);
    s.put("doc", &unsaid.to_string());
    let r = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
    assert!(
        r.stderr.contains("bindings/b: removes report's output (proposal, non-breaking; report is consumed by cons and carries the alias acme.report)\n  current     bindings/o\nno change; 1 proposal left for --apply=<entry>\n"),
        "{}",
        r.stderr
    );
    s.cmd(&["pull", "doc", "s", "--apply=bindings/b"]).code(0);
    assert!(s.doc()["operations"]["report"].get("output").is_none());
    // Removing what the operation does not state removes nothing from it.
    let mut absent = unsaid.clone();
    absent["operations"]["report"]
        .as_object_mut()
        .unwrap()
        .remove("output");
    absent["sources"]["s"]["data"]["result"]["report"]["existing"][0]["proposal"] =
        json!({"data":{"t":1},"remove":["output"]});
    s.put("doc", &absent.to_string());
    let r = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
    assert!(r.stderr.contains("\napplied 1 proposal\n"), "{}", r.stderr);
}

/// Only the writing plan adds the binding that reaches the stale output schema.
#[test]
fn an_offered_binding_counts_as_bound_only_in_the_writing_plan() {
    let s = Session::new();
    let doc = json!({"openbindings":"0.2.0",
        "operations":{"exchange":{"output":{"$ref":"#/schemas/Token"}}},
        "schemas":{"Token":{"type":"string"}},
        "sources":{"s":{"kind":"test@1","data":{"result":{
            "additions":{"bindings":{"exchange.s":{"source":"s","operation":"exchange"}}},
            "report":{"added":[{"binding":"exchange.s","operation":"exchange","reused":true}],"exhaustive":true,"existing":[
                {"schema":"Token","status":"stale","change":"dangerous","proposal":{"schema":{"type":"object"}}}]}}}}}});
    s.put("doc", &doc.to_string());
    let affected =
        json!([{"entry":"schemas/Token","operation":"exchange","bindings":[],"dependencies":[]}]);
    let r = s
        .cmd(&["pull", "doc", "s", "--check", "-F", "json"])
        .code(0);
    let mut outside = affected.clone();
    outside[0]["bound"] = json!(false);
    assert_eq!(r.json()["sources"][0]["affected"], outside);
    let r = s
        .cmd(&["pull", "doc", "s", "--apply", "-F", "json"])
        .code(0);
    assert_eq!(r.json()["sources"][0]["affected"], affected);
    // The new binding is present. This cannot authorize the incompatible output.
    assert_eq!(s.doc()["bindings"]["exchange.s"]["operation"], "exchange");
    assert_eq!(s.doc()["schemas"]["Token"], json!({"type":"string"}));
    assert!(r.stderr.contains("--apply=schemas/Token"));
    s.put("doc", &doc.to_string());
    s.cmd(&["pull", "doc", "s", "--apply", "--apply=schemas/Token"])
        .code(0);
    assert_eq!(s.doc()["schemas"]["Token"], json!({"type":"object"}));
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
    // The report is the check's result, on standard output (item 30); the
    // hint's route is a re-add's dry run (panel g16, Opus 2).
    assert_eq!(
        (r.stdout.as_str(), r.stderr.as_str()),
        (
            "s   test@1   read in full\n  current     bindings/b\nfound nothing stale, unmatched or in conflict\n",
            "hint: the check compared s's bindings with the source data the document holds; to see whether other data, such as a newer copy of a description, changes the source, re-add it with --dry-run:\n    ob source add '<obi>' s --kind test@1 --replace --data '<data>' --dry-run\n"
        )
    );
}

/// e2e8-ci F3: the hint's route is a re-add, which ob source add refuses
/// for a kind whose check this ob cannot run, so a passing check of such a
/// kind gives no hint.
#[test]
fn a_passing_check_offers_no_re_add_that_source_add_refuses() {
    let s = Session::new();
    s.put(
        "doc",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"s":{"kind":"pull@1","data":{}}}}"#,
    );
    let r = s.cmd(&["pull", "doc", "s", "--check"]).code(0);
    assert_eq!(
        (r.stdout.as_str(), r.stderr.as_str()),
        (
            "s   pull@1   read in full, through delegate d_pull\nfound nothing stale, unmatched or in conflict\n",
            ""
        )
    );
    let r = s
        .cmd(&[
            "add",
            "doc",
            "s",
            "--kind",
            "pull@1",
            "--replace",
            "--data",
            "{}",
        ])
        .code(3);
    assert!(
        r.stderr.starts_with(
            "error: delegate d_pull, whose descriptor ob consults for pull@1, does not check it, but adding a source needs the kind's check; nothing was written\n"
        ),
        "{}",
        r.stderr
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
            .filter_map(|m| m.name.as_str().map(std::borrow::Cow::into_owned))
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

// Round eleven: the ninth end-to-end round (FIXQUEUE-R11.md, section b).

#[test]
fn a_contested_entry_is_warned_of_once_and_the_apply_hint_leaves_it() {
    // e2e9-operator F3: --apply "applies every proposal" was printed beside a
    // contested one, which it leaves, and each source warned of the contest.
    let s = Session::new();
    let source = |schema: &str, binding: &str| {
        json!({"kind":"test@1","data":{"result":{"additions":{},"report":{"added":[],"exhaustive":true,"existing":[
            {"schema":"Item","status":"stale","change":"non-breaking","proposal":{"schema":{"type":schema}}},
            {"binding":binding,"references":["schemas/Item"],"status":"stale","change":"non-breaking","proposal":{"data":{"t":1}}}]}}}})
    };
    let mut doc = json!({"openbindings":"0.2.0","operations":{"op":{}},"schemas":{"Item":{"type":"integer"}},
        "sources":{"a":source("string","ba"),"b":source("boolean","bb")},
        "bindings":{"ba":{"source":"a","operation":"op"},"bb":{"source":"b","operation":"op"}}});
    // Only a has a proposal left; the command names b too, which contests
    // one of a's, so it takes no side.
    doc["sources"]["b"]["data"]["result"]["report"]["existing"][1] =
        json!({"binding":"bb","references":["schemas/Item"],"status":"current"});
    doc["sources"]["b"]["x-ob-pull"] = json!({"prefix":"b."});
    s.put("doc", &doc.to_string());
    let r = s.cmd(&["pull", "doc", "--check"]).code(1);
    assert_eq!(
        r.stderr,
        "warning: schemas/Item is contested by a, b; pull a or b with --apply=schemas/Item, which leaves the other stale\nhint: to settle schemas/Item, give each source's schema a name of its own in your editor\nhint: ob source pull doc a b --apply applies the other proposals, --apply=<entry> the named ones\n"
    );
    let j = s
        .cmd(&["pull", "doc", "--check", "-F", "json"])
        .code(1)
        .json();
    assert_eq!(j["warnings"].as_array().unwrap().len(), 1);
    for row in j["sources"].as_array().unwrap() {
        assert_eq!(
            row["contested"],
            json!([{"entry":"schemas/Item","sources":["a","b"]}])
        );
    }
    // Choice 77 (item 23; e2e9-operator F4): choosing one source's shape
    // moves the drift to each that differs, and separate names settle it.
    let mut three = doc.clone();
    three["sources"]["c"] = source("null", "bc");
    three["sources"]["c"]["data"]["result"]["report"]["existing"][1] =
        json!({"binding":"bc","status":"current","references":["schemas/Item"]});
    three["bindings"]["bc"] = json!({"source":"c","operation":"op"});
    s.put("doc", &three.to_string());
    let r = s.cmd(&["pull", "doc"]).code(0);
    assert!(
        r.stderr.contains("\nwarning: schemas/Item is contested by a, b, c; pull a or b or c with --apply=schemas/Item, which leaves each that differs stale\nhint: to settle schemas/Item, give each source's schema a name of its own in your editor\n"),
        "{}",
        r.stderr
    );
    three["sources"]["c"]["data"]["result"]["report"]["existing"][1] =
        json!({"binding":"bc","status":"current"});
    s.put("doc", &three.to_string());
    let r = s.cmd(&["pull", "doc", "--apply=schemas/Item"]).code(0);
    assert!(
        r.stderr
            .contains("schemas/Item is contested by a, b; pull a or b with --apply=schemas/Item"),
        "{}",
        r.stderr
    );
    assert!(!r.stderr.contains("pull doc c --keep=schemas/Item"));
    assert_eq!(s.doc(), three);
    // Two proposals of one source leave no source to choose.
    let mut own = doc.clone();
    own["sources"].as_object_mut().unwrap().remove("b");
    own["bindings"]["bb"]["source"] = json!("a");
    own["sources"]["a"]["data"]["result"]["report"]["existing"] = json!([
        {"binding":"ba","status":"stale","change":"non-breaking","proposal":{"input":{"type":"string"}}},
        {"binding":"bb","status":"stale","change":"non-breaking","proposal":{"input":{"type":"integer"}}}]);
    s.put("doc", &own.to_string());
    let r = s.cmd(&["pull", "doc", "--apply=bindings/ba"]).code(0);
    assert_eq!(s.doc(), own);
    assert!(
        r.stderr.ends_with("\nno change; 2 proposals left as they are\nwarning: bindings/ba is contested by another proposal of a; make the change you choose in your editor\nwarning: bindings/bb is contested by another proposal of a; make the change you choose in your editor\n"),
        "{}",
        r.stderr
    );
    s.put("doc", &doc.to_string());
    // The command does what its hint says.
    let r = s.cmd(&["pull", "doc", "a", "b", "--apply"]).code(0);
    assert!(
        r.stderr
            .contains("\napplied 1 proposal; 2 proposals left for --apply=<entry>\n"),
        "{}",
        r.stderr
    );
    assert_eq!(s.doc()["schemas"]["Item"], json!({"type":"integer"}));
    assert_eq!(s.doc()["bindings"]["ba"]["data"], json!({"t":1}));
    // Sources that contest no entry keep the hint they had.
    doc["sources"]["b"]["data"]["result"]["report"]["existing"] =
        json!([{"binding":"bb","references":["schemas/Item"],"status":"current"}]);
    doc["sources"]["a"]["data"]["result"]["report"]["existing"][0] =
        json!({"schema":"Item","status":"current"});
    s.put("doc", &doc.to_string());
    let r = s.cmd(&["pull", "doc"]).code(0);
    assert!(
        r.stderr.ends_with("\nno change; 1 proposal left as it is\nhint: ob source pull doc a --apply applies every proposal, --apply=<entry> the named ones\n"),
        "{}",
        r.stderr
    );
}

#[test]
fn one_command_is_hinted_once_whatever_asks_for_it() {
    // e2e9-migrator F11: one --apply=<entry> was hinted once for each
    // conflict that waited on it, and again as a proposal held back.
    let s = Session::new();
    let conflict = |item: &str, schema: &str| json!({"status":"conflict","item":item,"existing":format!("schemas/{schema}"),"offered":{"type":"string"},"reasonCode":"c","message":"another shape"});
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"binding":"b","status":"current","references":["schemas/Free"]},
        {"schema":"Held","status":"stale","change":"dangerous","proposal":{"schema":{"type":"string"}}},
        {"schema":"Free","status":"stale","change":"non-breaking","proposal":{"schema":{"type":"string"}}}],
        "omitted":[conflict("operations/v","Held"),conflict("operations/w","Held"),conflict("operations/x","Held"),
            conflict("operations/y","Held"),conflict("operations/z","Held"),conflict("operations/z","Held"),
            conflict("operations/p","Free"),conflict("operations/q","Free"),
            conflict("operations/m","Own"),conflict("operations/n","Own")]});
    let doc = json!({"openbindings":"0.2.0",
        "operations":{"op":{"input":{"$ref":"#/schemas/Held"}}},
        "schemas":{"Held":{"type":"integer"},"Free":{"type":"integer"},"Own":{"type":"integer"}},
        "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":report}}}},
        "bindings":{"b":{"source":"s","operation":"op"}},
        "dependencies":{"d":{"operation":"op"}}});
    s.put("doc", &doc.to_string());
    let r = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    assert_eq!(
        r.stderr,
        format!(
            "hint: a pull with --prefix writes every remaining addition of source s under prefixed keys (9 operations and the schemas they need):{PREFIX_HINT}hint: ob source pull doc s --apply=schemas/Held applies this dangerous change to op, which operations/v, operations/w, operations/x and 2 more need; run a second pull for any additions (plain --apply applies eligible proposals and additions in one run)\n\
         hint: ob source pull doc s --apply=schemas/Free applies the proposal operations/p and operations/q need; run a second pull for any additions (plain --apply applies eligible proposals and additions in one run)\n\
         hint: ob source pull doc s --check -F json shows the schemas the source offers, as offered\n\
         hint: ob source pull doc s --apply applies the other proposals, --apply=<entry> the named ones\n"
        )
    );
}

#[test]
fn a_proposal_of_what_the_document_holds_contradicts_the_source_puller() {
    // e2e9-delegate F5: a stale entry whose proposal equals the document was
    // "applied 1 proposal (1 breaking)" on every run, the document unchanged.
    // Each member of a proposal appears where the puller would write it
    // differently, so the answer is refused, naming the entry.
    let s = Session::new();
    let held = json!({"openbindings":"0.2.0",
        "operations":{"op":{"input":{"type":"string","description":"mine"}}},
        "schemas":{"S":{"type":"integer"}},
        "sources":{"s":{"kind":"test@1"},"ok":{"kind":"test@1","data":{}}},
        "bindings":{"c":{"source":"s","operation":"op","data":{"n":1.0}},"b":{"source":"s","operation":"op"}}});
    let same = [
        // As JSON values, whatever their spelling; and what it removes.
        json!({"binding":"c","status":"stale","change":"breaking","proposal":{"data":{"n":1}}}),
        json!({"binding":"b","status":"stale","change":"breaking","proposal":{"remove":["output"]}}),
        json!({"schema":"S","status":"stale","change":"breaking","proposal":{"schema":{"type":"integer"}}}),
    ];
    for stale in same {
        let entry = match stale.get("schema") {
            Some(key) => format!("schemas/{}", key.as_str().unwrap()),
            None => format!("bindings/{}", stale["binding"].as_str().unwrap()),
        };
        let mut existing = vec![
            json!({"binding":"c","status":"current"}),
            json!({"binding":"b","status":"current"}),
        ];
        existing.retain(|row| row["binding"] != stale["binding"]);
        existing.push(stale);
        let at = existing.len() - 1;
        let mut doc = held.clone();
        doc["sources"]["s"]["data"] = json!({"result":{"additions":{},"report":{"added":[],"exhaustive":true,"existing":existing}}});
        s.put("doc", &doc.to_string());
        let before = s.text("doc");
        let why = format!(
            "test@1 could not read source s: its pull result proposes for {entry} what the document already holds (at /report/existing/{at})"
        );
        for option in [vec!["--check"], vec!["--apply"], vec![]] {
            let mut args = vec!["pull", "doc", "s"];
            args.extend(option);
            let r = s.cmd(&args).code(2);
            assert_eq!(
                (r.stdout.as_str(), r.stderr),
                (
                    "",
                    format!(
                        "error: {why}\nhint: check the source with ob validate --kinds and report the result to the kind provider\n"
                    )
                )
            );
        }
        // A pull of every source skips it, as any it cannot read.
        let r = s.cmd(&["pull", "doc", "--apply"]).code(4);
        assert!(
            r.stderr
                .contains(&format!("s    test@1   skipped: {why}\n")),
            "{}",
            r.stderr
        );
        assert_eq!(s.text("doc"), before);
    }
    // A proposal that changes one thing is one, whatever else it repeats.
    let mut doc = held.clone();
    doc["sources"]["s"]["data"] = json!({"result":{"additions":{},"report":{"added":[],"exhaustive":true,"existing":[
        {"binding":"b","status":"current"},
        {"binding":"c","status":"stale","change":"breaking","proposal":{"data":{"n":1},"input":{"type":"number"}}}]}}});
    s.put("doc", &doc.to_string());
    s.cmd(&["pull", "doc", "s", "--check"]).code(1);
}

#[test]
fn a_kind_explains_its_findings_and_a_delegate_groups_by_code() {
    let s = Session::with_kind("ledger@1");
    s.put("doc", EMPTY);
    let rejected = s
        .cmd(&[
            "add",
            "doc",
            "s",
            "--kind",
            "ledger@1",
            "--data",
            r#"{"reject":true}"#,
        ])
        .code(2);
    assert!(
        rejected
            .stderr
            .contains("ledger@1 rejected the source: the account list is incomplete (BAD_SOURCE)")
    );
    assert!(
        rejected
            .stderr
            .contains("hint: ob source pull doc s --check")
    );
    let report = json!({"exhaustive":true,"existing":[{"binding":"b","status":"current"}],
        "added":[{"binding":"n.s","operation":"n","lossy":[{"reasonCode":"ledger.field","message":"first"}]},
                 {"binding":"m.s","operation":"m","lossy":[{"reasonCode":"ledger.field","message":"second"}]}]});
    let additions = json!({"operations":{"n":{},"m":{}},"bindings":{"n.s":{"operation":"n","source":"s"},
        "m.s":{"operation":"m","source":"s"}}});
    s.put_result(report, additions);
    let mut doc = s.doc();
    for (kind, heading) in [
        ("ledger@1", "2 bindings lost a field (ledger.field)"),
        (
            "delegate@1",
            "2 bindings have notices, including: first (ledger.field)",
        ),
    ] {
        doc["sources"]["s"]["kind"] = json!(kind);
        s.put("doc", &doc.to_string());
        let note = s.cmd(&["pull", "doc", "s", "--check"]).code(0).stderr;
        assert!(
            note.contains(&format!(
                "warning: s: {heading}\n  bindings/n.s: first\n  bindings/m.s: second\n"
            )),
            "{note}"
        );
        assert_eq!(
            note.contains("hint: ob source pull doc s --check shows proposals"),
            kind == "ledger@1",
            "{note}"
        );
    }
}

#[test]
fn a_delegates_words_for_a_partial_read_follow_obs_after_a_colon() {
    // e2e9-delegate C11: the delegate's words ran into ob's, "read in part:
    // only first page, through delegate d_test" (STYLE S4).
    let s = Session::new();
    let limitation = json!({"code":"partial","message":"only first page"});
    let doc = |kind: &str| json!({"openbindings":"0.2.0","operations":{},"sources":{"d":{"kind":kind,"data":{"result":{"additions":{},"report":{"added":[],"exhaustive":false,"limitation":limitation}}}}}});
    s.put("doc", &doc("delegate@1").to_string());
    assert_eq!(
        s.cmd(&["pull", "doc", "d"]).code(0).stderr,
        "d   delegate@1   read in part, through delegate d_test: only first page\nno change\n"
    );
    s.put("doc", &doc("test@1").to_string());
    assert_eq!(
        s.cmd(&["pull", "doc", "d"]).code(0).stderr,
        "d   test@1   read in part: only first page\nno change\n"
    );
}

#[test]
fn an_add_names_what_a_kinds_check_or_schema_gets_wrong() {
    // e2e9-delegate F6: "could not check the source", "cannot prepare the
    // kind's data schema" and "could not determine whether ..." named no
    // cause, kind or delegate.
    let s = Session::new();
    s.put("doc", EMPTY);
    let add = |kind: &str, code: i32| {
        s.cmd(&[
            "add",
            "doc",
            "s",
            "--kind",
            kind,
            "--data",
            r#"{"mismatch":1}"#,
        ])
        .code(code)
        .stderr
    };
    assert_eq!(
        add("delegate@1", 2),
        "error: delegate@1 could not check the source through delegate d_test: its openbindings.kind-descriptor.checkSource answer names another kind\nhint: ask the owner of d_test to correct its openbindings.kind-descriptor.checkSource answer\n"
    );
    assert_eq!(
        add("test@1", 2),
        "error: test@1 could not check the source: its check result names another kind\nhint: check the source with ob validate --kinds and report the result to the kind provider\n"
    );
    assert_eq!(
        add("odd@1", 3),
        "error: cannot check the data against odd@1's source-data schema through delegate d_odd: the schema is not one ob can use: schema preparation failed: invalid external schema; nothing was written\nhint: ask the owner of d_odd to correct its source-data schema\n"
    );
    assert_eq!(
        add("odd@2", 3),
        "error: cannot check the data against odd@2's source-data schema through delegate d_odd: the schema gives no verdict; nothing was written\nhint: ask the owner of d_odd to correct its source-data schema\n"
    );
    assert_eq!(
        add("typed@3", 3),
        "error: cannot check the data against typed@3's source-data schema: the schema gives no verdict; nothing was written\nhint: ask the kind's publisher to correct its source-data schema\n"
    );
    assert_eq!(s.text("doc"), EMPTY);
}

#[test]
fn an_add_says_what_the_kinds_description_supports() {
    // e2e9-delegate F9: a delegate listing a check its description lacks was
    // "supported only for check and pull", for want of a check.
    let s = Session::new();
    s.put("doc", EMPTY);
    assert_eq!(
        s.cmd(&["add", "doc", "s", "--kind", "odd@3", "--data", "{}"])
            .code(3)
            .stderr,
        "error: delegate d_odd, whose descriptor ob consults for odd@3, does not check it, but adding a source needs the kind's check; nothing was written\nhint: write it in your editor, unchecked; ob validate --kinds checks its data\n"
    );
}

#[test]
fn a_source_key_that_breaks_the_name_grammar_is_refused_first() {
    // e2e9-writer 13: it was refused by the guard, after every question, a
    // fetch, and any check that executes.
    let s = Session::new();
    s.put("doc", EMPTY);
    let refusal = "error: \"\" breaks the name grammar (OBI-04); nothing was written\nhint: supply a nonempty source key\n";
    for args in [
        vec!["--kind", "nope@1"],
        vec!["--kind", "test@1", "--data", r#"{"fail":"asked"}"#],
        vec!["--kind", "exec@1", "--data", "null"],
        vec!["--kind", "test@1", "--data", "null", "--dry-run"],
    ] {
        let mut command = vec!["add", "doc", ""];
        command.extend(args);
        assert_eq!(s.cmd(&command).code(3).stderr, refusal);
    }
    assert_eq!(s.text("doc"), EMPTY);
    // Where the document already breaks OBI-04, it is written, with the
    // guard's warning (R3).
    s.put("doc", r#"{"openbindings":"0.2.0","operations":{"":{}}}"#);
    let r = s
        .cmd(&["add", "doc", "", "--kind", "test@1", "--data", "null"])
        .code(0);
    assert!(
        r.stderr.contains("\nwarning: doc:") && r.stderr.contains(": OBI-04: "),
        "{}",
        r.stderr
    );
    assert!(s.doc()["sources"][""].is_object());
}

#[test]
fn an_answer_an_add_cannot_use_is_asked_for_again() {
    // e2e9-writer 1 and 13, e2e9-migrator F9: untitled alternatives were a
    // menu of "JSON value", and an answer ob could not use ended the command.
    let s = Session::new();
    s.put("doc", EMPTY);
    // Choice 77 (item 18): a document a person has is given as @FILE, longer
    // than a terminal's line, and read as --data @FILE is.
    let filler = "x".repeat(9000);
    s.put(
        "api.json",
        &format!(r#"{{"paths":{{"/a":1.50}},"filler":"{filler}"}}"#),
    );
    s.put("other.json", r#"{"x":1}"#);
    s.put("text", "openapi: 3.1.0\n");
    let limit = openbindings_cli::document_limits::BYTES;
    fs::File::create(s.path("big"))
        .unwrap()
        .set_len(limit as u64 + 1)
        .unwrap();
    terminal(&s, "again");
    assert_eq!(
        s.doc()["sources"]["api"],
        json!({"kind":"forms@1","data":{"artifact":{"paths":{"/a":serde_json::from_str::<Value>("1.50").unwrap()},"filler":filler},"note":"@x","secret":7}})
    );
    assert!(s.text("doc").contains("1.50"), "{}", s.text("doc"));
}

#[test]
fn context_an_add_asks_for_is_asked_as_invoke_asks() {
    let s = Session::new();
    s.put("doc", EMPTY);
    terminal(&s, "whole");
    assert_eq!(
        s.doc()["sources"]["p"],
        json!({"kind":"alts@1","data":null})
    );
}

// Round fifteen: the rename fixes (choice 78; FIXQUEUE-R15.md).

#[test]
fn an_apply_warns_of_each_schema_it_leaves_with_no_references() {
    let s = Session::new();
    let to = |name: &str| json!({"$ref":format!("#/schemas/{name}")});
    let stale = |binding: &str, output: Value| json!({"binding":binding,"status":"stale","change":"non-breaking","proposal":{"output":output}});
    let report = json!({"added":[],"exhaustive":true,"existing":[
        stale("b", json!({"anyOf":[to("New"),{"type":"null"}]})),
        {"schema":"Holder","status":"stale","change":"non-breaking","proposal":{"schema":{"properties":{"a":to("New"),"c":{"type":"string"}}}}},
        stale("p1", to("New")), stale("p2", to("New")), stale("p3", to("Other")), stale("p4", to("New")),
    ]});
    let mut doc = json!({"openbindings":"0.2.0",
        "operations":{"op":{"output":{"anyOf":[to("Renamed"),{"type":"null"}]}},"q1":{"output":to("Several")},"q2":{"output":to("Several")},"q3":{"output":to("Several/properties/x")},"q4":{"output":to("Several")}},
        "schemas":{"Holder":{"properties":{"a":to("Renamed"),"c":to("Inlined")}},"Inlined":{"type":"string"},"Renamed":{},"Several":{"properties":{"x":{}}},"Unused":{}},
        "sources":{"s":{"kind":"test@1","data":{"result":{"report":report,"additions":{"schemas":{"New":{},"Other":{}}}}}}},
        "bindings":{"b":{"source":"s","operation":"op"}}});
    for n in 1..5 {
        doc["bindings"][format!("p{n}")] = json!({"source":"s","operation":format!("q{n}")});
    }
    let put = || s.put("doc", &doc.to_string());
    put();
    let warnings = |has: &str, applied: &str| {
        format!(
            "\nwarning: schemas/Inlined {has} no references left: schemas/Holder, {applied}, no longer names it\nwarning: schemas/Renamed {has} no references left: bindings/b and schemas/Holder, {applied}, name schemas/New\nwarning: schemas/Several {has} no references left: bindings/p1, bindings/p2, bindings/p3 and 1 more, {applied}, name schemas/New and schemas/Other\n"
        )
    };
    // Its rows say what moves, so a check says no more.
    let r = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
    assert!(!r.stderr.contains("no references left"), "{}", r.stderr);
    assert!(
        r.stdout.contains("  stale       bindings/b: op's output: changes anyOf: $ref #/schemas/Renamed becomes #/schemas/New (proposal, non-breaking)\n"),
        "{}",
        r.stdout
    );
    // After the closing line, once a schema, in document order.
    // Three output references have indeterminate comparisons. Verify
    // the full warnings only when all three proposals are accepted.
    let bulk = s.cmd(&["pull", "doc", "s", "--apply", "--dry-run"]).code(0);
    assert!(bulk.stderr.contains("3 proposals left for --apply=<entry>"));
    assert!(
        !bulk
            .stderr
            .contains("schemas/Several would have no references left")
    );
    let all = [
        "pull",
        "doc",
        "s",
        "--apply",
        "--apply=bindings/p1",
        "--apply=bindings/p2",
        "--apply=bindings/p4",
    ];
    let r = s.cmd(&[&all[..], &["--dry-run"]].concat()).code(0);
    let closing = "would add 2 schemas; would apply 6 proposals";
    assert!(
        r.stderr.ends_with(&format!(
            "{closing}{}",
            warnings("would have", "as proposed")
        )),
        "{}",
        r.stderr
    );
    // One that keeps a reference, or that had none, is not warned of.
    let r = s
        .cmd(&["pull", "doc", "s", "--apply=bindings/b", "--dry-run"])
        .code(0);
    assert!(!r.stderr.contains("references left"), "{}", r.stderr);
    let r = s.cmd(&all).code(0);
    assert!(
        r.stderr.ends_with(&warnings("has", "as applied")),
        "{}",
        r.stderr
    );
    put();
    let j = s.cmd(&[&all[..], &["-F", "json"]].concat()).code(0).json();
    let messages: String = j["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| format!("\nwarning: {}", w["message"].as_str().unwrap()))
        .collect();
    assert_eq!(messages + "\n", warnings("has", "as applied"));
}

#[test]
fn the_contested_hint_names_the_operations_to_split() {
    let s = Session::new();
    let to = |name: &str| json!({"$ref":format!("#/schemas/{name}")});
    let source = |schemas: &[&str], shape: &str, bindings: &[&str], added: &[(&str, &str)]| {
        let mut existing: Vec<_> = schemas
            .iter()
            .map(|name| json!({"schema":name,"status":"stale","change":"non-breaking","proposal":{"schema":{"type":shape}}}))
            .collect();
        existing.extend(
            bindings
                .iter()
                .map(|b| json!({"binding":b,"status":"current"})),
        );
        let rows: Vec<_> = added
            .iter()
            .map(|(b, op)| json!({"binding":b,"operation":op,"reused":true}))
            .collect();
        json!({"kind":"test@1","data":{"result":{"additions":{"bindings":{}},"report":{"added":rows,"exhaustive":true,"existing":existing}}}})
    };
    let hint = |schemas: &str, split: &str| {
        format!(
            "\nhint: to settle {schemas}, give each source's schema a name of its own in your editor{split}\n"
        )
    };
    let said = |doc: &Value, args: &[&str], code: i32| {
        s.put("doc", &doc.to_string());
        let r = s.cmd(&[&["pull", "doc"], args].concat()).code(code);
        r.stderr
    };
    // listOrders reaches Order through Page; getUser reaches neither, and
    // getOrder is bound through one source alone.
    let mut doc = json!({"openbindings":"0.2.0",
        "operations":{"listOrders":{"output":to("Page")},"getOrder":{"output":to("Order")},"getUser":{"output":to("User")}},
        "schemas":{"Item":{"type":"integer"},"Order":{"type":"integer"},"Page":{"items":to("Order")},"User":{}},
        "sources":{"a":source(&["Order"], "string", &["la", "ga", "ua"], &[]),"b":source(&["Order"], "boolean", &["lb", "ub"], &[])},
        "bindings":{"la":{"source":"a","operation":"listOrders"},"lb":{"source":"b","operation":"listOrders"},"ga":{"source":"a","operation":"getOrder"},"ua":{"source":"a","operation":"getUser"},"ub":{"source":"b","operation":"getUser"}}});
    let both = hint(
        "schemas/Order",
        ", and split listOrders, which both bind. Use --prefix when first pulling a source to keep its names separate",
    );
    for (args, code) in [
        (&["--check"][..], 1),
        (&[], 0),
        (&["--apply", "--dry-run"], 0),
    ] {
        let stderr = said(&doc, args, code);
        assert!(stderr.contains(&both), "{stderr}");
    }
    // A check judges the stored bindings. A writing pull adds gb.
    let mut reused = doc.clone();
    reused["sources"]["b"] = source(&["Order"], "boolean", &["lb", "ub"], &[("gb", "getOrder")]);
    reused["sources"]["b"]["data"]["result"]["additions"]["bindings"]["gb"] =
        json!({"source":"b","operation":"getOrder"});
    let split = hint(
        "schemas/Order",
        ", and split getOrder and listOrders, which both bind. Use --prefix when first pulling a source to keep its names separate",
    );
    let offered = both.replace(
        "separate\n",
        "separate. Offered additions: bindings/gb would reuse operations/getOrder\n",
    );
    for (args, code, hint) in [
        (&["--check"][..], 1, &offered),
        (&["--dry-run"], 0, &offered),
        (&[], 0, &split),
    ] {
        let stderr = said(&reused, args, code);
        assert!(stderr.contains(hint), "{stderr}");
    }
    // A source can report the held schema current while its only binding
    // that would reach the schema is still an offer.
    let mut current_offer = reused.clone();
    current_offer["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("lb");
    current_offer["sources"]["b"]["data"]["result"]["report"]["existing"] =
        json!([{"schema":"Order","status":"current"},{"binding":"ub","status":"current"}]);
    let stderr = said(&current_offer, &["--check"], 1);
    assert!(!stderr.contains("is contested"), "{stderr}");
    // An operation bound through one of them has nothing to split.
    let mut apart = doc.clone();
    apart["operations"]["listB"] = json!({"output":to("Order")});
    apart["bindings"]["lb"]["operation"] = json!("listB");
    let stderr = said(&apart, &["--check"], 1);
    assert!(stderr.contains(&hint("schemas/Order", "")), "{stderr}");
    apart["bindings"]["lb"]["operation"] = json!("getUser");
    let stderr = said(&apart, &["--check"], 1);
    assert!(
        !stderr.contains("is contested") && !stderr.contains("to settle"),
        "{stderr}"
    );
    assert!(
        stderr.contains("ob source pull doc a --apply=schemas/Order"),
        "{stderr}"
    );
    // More than two sources, and more than one schema, in one hint.
    doc["sources"]["c"] = source(&["Order", "Item"], "null", &["ic"], &[]);
    doc["sources"]["a"]["data"]["result"]["report"]["existing"]
        .as_array_mut()
        .unwrap()
        .push(json!({"schema":"Item","status":"stale","change":"non-breaking","proposal":{"schema":{"type":"string"}}}));
    for n in 1..4 {
        doc["operations"][format!("item{n}")] = json!({"input":to("Item")});
        doc["bindings"][format!("a{n}")] = json!({"source":"a","operation":format!("item{n}")});
        doc["bindings"][format!("c{n}")] = json!({"source":"c","operation":format!("item{n}")});
        for (source, binding) in [("a", format!("a{n}")), ("c", format!("c{n}"))] {
            doc["sources"][source]["data"]["result"]["report"]["existing"]
                .as_array_mut()
                .unwrap()
                .push(json!({"binding":binding,"status":"current"}));
        }
    }
    doc["bindings"]["ic"] = json!({"source":"c","operation":"getUser"});
    let stderr = said(&doc, &["--check"], 1);
    let several = hint(
        "schemas/Order and schemas/Item",
        ", and split item1, item2, item3 and 1 more, which several sources bind. Use --prefix when first pulling a source to keep its names separate",
    );
    assert!(stderr.contains(&several), "{stderr}");
    assert_eq!(stderr.matches("to settle").count(), 1, "{stderr}");
}

#[test]
fn an_add_a_conflict_holds_back_says_it_comes_in_a_second_run() {
    // Choice 79 (e2e10-migrator 11): an --add of a binding the pull holds
    // back as a conflict said only that no added binding has the name.
    let s = Session::new();
    let conflict = |item: &str, schema: &str| json!({"status":"conflict","item":item,"existing":format!("schemas/{schema}"),"offered":{"type":"string"},"reasonCode":"c","message":"another shape"});
    let report = json!({"added":[{"binding":"new.s","operation":"new"}],"exhaustive":true,"existing":[
        {"binding":"b","status":"current"},
        {"schema":"Held","status":"stale","change":"dangerous","proposal":{"schema":{"type":"string"}}}],
        "omitted":[conflict("operations/v","Held"),conflict("operations/w","Held"),conflict("operations/w","Held"),
            conflict("schemas/Held","Held"),conflict("operations/m","Own")]});
    let doc = json!({"openbindings":"0.2.0",
        "operations":{"op":{"input":{"$ref":"#/schemas/Held"}}},
        "schemas":{"Held":{"type":"integer"},"Own":{"type":"integer"}},
        "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{"operations":{"new":{}},"bindings":{"new.s":{"operation":"new","source":"s"}}},"report":report}}}},
        "bindings":{"b":{"source":"s","operation":"op"}}});
    s.put("doc", &doc.to_string());
    let before = s.text("doc");
    for typed in ["v.s", "bindings/v.s"] {
        let r = s
            .cmd(&["pull", "doc", "s", "--add", typed, "--apply=schemas/Held"])
            .code(2);
        assert_eq!(
            r.stderr,
            "error: no added binding named \"v.s\"; the pull has 1 added binding\n  new.s\n\
             hint: conflicts hold back v and w until --apply=schemas/Held settles them; --add their bindings in a second run\n\
             hint: a conflict holds back m, which ob source pull doc s --check shows how to settle; --add its binding in a second run\n"
        );
    }
    assert_eq!(s.text("doc"), before);
    // With no conflict, the refusal is as it was.
    let mut plain = doc.clone();
    plain["sources"]["s"]["data"]["result"]["report"]
        .as_object_mut()
        .unwrap()
        .remove("omitted");
    s.put("doc", &plain.to_string());
    assert_eq!(
        s.cmd(&["pull", "doc", "s", "--add", "v.s"]).code(2).stderr,
        "error: no added binding named \"v.s\"; the pull has 1 added binding\n  new.s\n"
    );
}

#[test]
fn operations_that_share_a_reason_share_one_clause_of_a_row() {
    // Choice 79 (e2e10-integrator 6): a schema four operations reach printed
    // each operation's reasons in turn, a row of 400 characters.
    let s = Session::new();
    let report = json!({"added":[],"exhaustive":true,"existing":[
        {"schema":"Item","status":"stale","change":"dangerous","proposal":{"schema":{"type":"string"}}}]});
    let mut doc = json!({"openbindings":"0.2.0","operations":{},"schemas":{"Item":{"type":"integer"}},
        "sources":{"stock":{"kind":"test@1","data":{"result":{"additions":{},"report":report}}},"orders":{"kind":"other@1"}},
        "bindings":{},"dependencies":{"calls":{"operation":"listOrders"}}});
    for op in ["createOrder", "getOrder", "listOrders", "cancelOrder"] {
        doc["operations"][op] = json!({"input":{"$ref":"#/schemas/Item"}});
        doc["bindings"][format!("{op}.orders")] = json!({"source":"orders","operation":op});
    }
    s.put("doc", &doc.to_string());
    let r = s.cmd(&["pull", "doc", "stock", "--check"]).code(0);
    assert!(
        r.stdout.contains(
            "  stale       schemas/Item: type integer becomes string (proposal, dangerous; compat: incompatible with the current cancelOrder, createOrder, getOrder and listOrders; cancelOrder, createOrder, getOrder and 1 more are also realized through orders and have no binding through stock; listOrders is consumed by calls); outside what the document binds\n"
        ),
        "{}",
        r.stdout
    );
    // JSON keeps each operation's own.
    let j = s
        .cmd(&["pull", "doc", "stock", "--check", "-F", "json"])
        .code(0)
        .json();
    let affected = j["sources"][0]["affected"].as_array().unwrap();
    assert_eq!(affected.len(), 4);
    assert_eq!(
        affected[0],
        json!({"entry":"schemas/Item","operation":"cancelOrder","bindings":["cancelOrder.orders"],"dependencies":[],"bound":false})
    );
}

#[test]
fn a_source_entrys_proposal_waits_for_its_own_apply_whatever_its_class() {
    // Choice 79 (security F9; panel r14 Opus p21): a bare --apply replaced
    // a source's data, what every binding of it is read against and the
    // next pull reads, and removed its stored context.
    let s = Session::new();
    for (change, proposal, does) in [
        ("non-breaking", json!({"data":{"path":"q"}}), "replaces"),
        ("dangerous", json!({"remove":["data"]}), "removes"),
    ] {
        let report = json!({"added":[],"exhaustive":true,"existing":[
            {"binding":"b","status":"stale","change":"non-breaking","proposal":{"data":{"n":2}}},
            {"source":"s","status":"stale","change":change,"proposal":proposal}]});
        s.put_result(report, json!({}));
        let before = s.doc();
        let r = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
        assert_eq!(
            r.stderr,
            format!(
                "s   test@1   read in full\n  applied     bindings/b: new binding data (non-breaking)\n  stale       sources/s: {} (proposal, {change}; only --apply=sources/s applies it)\npreflight for op through b: unknown whether context is newly required\napplied 1 proposal; 1 proposal left for --apply=<entry>\nhint: ob source pull doc s --apply=sources/s {does} the data of source s\n",
                if does == "replaces" {
                    "new source data"
                } else {
                    "removes the source data"
                }
            )
        );
        let after = s.doc();
        assert_eq!(after["sources"], before["sources"]);
        s.put("doc", &before.to_string());
        s.cmd(&["pull", "doc", "s", "--apply=sources/s"]).code(0);
        assert_ne!(s.doc()["sources"], before["sources"]);
        // Beside --apply it comes with the rest in one run (choice 80).
        s.put("doc", &before.to_string());
        let r = s
            .cmd(&["pull", "doc", "s", "--apply", "--apply=sources/s"])
            .code(0);
        assert!(r.stderr.contains("\napplied 2 proposals"), "{}", r.stderr);
        assert!(!r.stderr.contains("left for"), "{}", r.stderr);
        let after = s.doc();
        assert_ne!(after["sources"], before["sources"]);
        assert_ne!(after["bindings"], before["bindings"]);
    }
}

#[test]
fn the_json_report_names_the_additions_the_run_wrote() {
    // Choice 79 (e2e10-agent F6): which additions --add wrote was only in
    // the patch, the report's added being the puller's whole list.
    let s = Session::new();
    let additions = json!({"operations":{"one":{},"two":{}},"bindings":{"one.s":{"operation":"one","source":"s"},"two.s":{"operation":"two","source":"s"}}});
    let report = json!({"added":[{"binding":"one.s","operation":"one"},{"binding":"two.s","operation":"two"}],"exhaustive":true,"existing":[{"binding":"held.s","status":"current"}]});
    let doc = json!({"openbindings":"0.2.0","operations":{"held":{}},"bindings":{"held.s":{"source":"s","operation":"held"}},"sources":{"s":{"kind":"test@1","data":{"result":{"additions":additions,"report":report}}}}}).to_string();
    for (args, wrote) in [
        (&["--add", "two.s"][..], json!(["two.s"])),
        (&["--apply=bindings/held.s"], json!([])),
        (&["--apply", "--apply=bindings/held.s"], json!([])),
        (&["--apply", "--prune"], json!([])),
        (&["--prune", "--add", "one.s"], json!(["one.s"])),
        (&["--dry-run"], json!(["one.s", "two.s"])),
        (&["--check"], json!([])),
        (&[], json!(["one.s", "two.s"])),
    ] {
        s.put("doc", &doc);
        let j = s
            .cmd(&[&["pull", "doc", "s", "-F", "json"][..], args].concat())
            .code(0)
            .json();
        assert_eq!(j["sources"][0]["appliedAdditions"], wrote, "{args:?}");
    }
}

#[test]
fn a_source_of_a_kind_close_to_a_supported_one_gets_its_did_you_mean() {
    // Choice 79 (e2e10-operator C13): ob kind acme.job@1 suggested the
    // close kind, and source pull of a document naming it did not.
    let s = Session::new();
    s.put(
        "doc",
        r#"{"openbindings":"0.2.0","operations":{},"sources":{"s":{"kind":"test@2"},"far":{"kind":"zzz.unknown@1"},"inv":{"kind":"invoke@1"}}}"#,
    );
    assert_eq!(
        s.cmd(&["pull", "doc", "s"]).code(3).stderr,
        "error: this ob does not support test@2 for pull; nothing was written\nhint: did you mean test@1?\n"
    );
    // Nothing close: the hint names ob kind; the kind itself, supported for
    // something else, is never its own suggestion.
    for key in ["far", "inv"] {
        let r = s.cmd(&["pull", "doc", key]).code(3);
        assert!(
            r.stderr
                .ends_with("\nhint: ob kind shows the kinds this ob supports, and for what\n"),
            "{}",
            r.stderr
        );
    }
    let r = s.cmd(&["pull", "doc"]).code(4);
    assert!(
        r.stderr
            .contains("s     test@2   skipped: this ob does not support test@2 for pull\n")
            && r.stderr
                .ends_with("\nhint: did you mean test@1 for source s?\n")
            && r.stderr.matches("hint: ").count() == 1,
        "{}",
        r.stderr
    );
}

#[test]
fn check_reports_offered_schema_and_declared_references_after_local_edits() {
    let s = Session::new();
    let mut doc = proposal_only_doc();
    let result = &mut doc["sources"]["s"]["data"]["result"];
    result["additions"] = json!({});
    result["report"]["added"] = json!([]);
    result["report"]["existing"] = json!([
        {"binding":"existing","status":"stale","change":"dangerous","proposal":{"output":{"$ref":"#/schemas/S"}},"references":["schemas/FromData"]},
        {"schema":"S","status":"stale","change":"dangerous","proposal":{"schema":{"$ref":"#/schemas/Offered"}}}
    ]);
    doc["bindings"]["existing"]["data"] = json!("kind-owned binding data");
    // The held and proposed S reach different schemas. The other schemas have
    // no existing row. They are identified by schema references or by the kind.
    doc["schemas"] = json!({"S":{"$ref":"#/schemas/Held"},"Held":{},"Offered":{},"FromData":{}});
    doc["sources"]["s"]["x-ob-pull"] = json!({"kept":{"existing":"old"}});
    for key in ["Held", "Offered", "FromData"] {
        let mut changed = doc.clone();
        changed["schemas"][key]["title"] = json!("edited");
        s.put("doc", &changed.to_string());
        let check = s
            .cmd(&["pull", "doc", "s", "--check", "-Fjson"])
            .code(1)
            .json();
        let row = &check["sources"][0];
        assert!(row.get("kept").is_none());
        assert_eq!(
            row["report"]["existing"],
            doc["sources"]["s"]["data"]["result"]["report"]["existing"]
        );
        assert_eq!(s.doc(), changed);
    }
}

#[test]
fn replacement_data_uses_the_current_additions_and_preserves_held_references() {
    let s = Session::new();
    let mut doc = json!({"openbindings":"0.2.0","operations":{"old":{}},
        "bindings":{"b":{"operation":"old","source":"s","data":"before"}},
        "schemas":{"Existing":{},"Unrelated":{}},
        "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{"schemas":{"Added":{}}},
            "report":{"exhaustive":true,"added":[],"existing":[{"binding":"b","status":"stale",
                "change":"dangerous","references":["schemas/Existing"],
                "proposal":{"data":"after","uses":["schemas/Added"]}}]}}}}}});
    doc["sources"]["s"]["x-ob-pull"] = json!({"kept":{"b":"old"}});
    let apply = |changed: &Value| {
        s.put("doc", &changed.to_string());
        let check = s
            .cmd(&["pull", "doc", "s", "--check", "-Fjson"])
            .code(1)
            .json();
        let row = &check["sources"][0];
        assert!(row.get("kept").is_none());
        assert_eq!(
            row["report"]["existing"],
            changed["sources"]["s"]["data"]["result"]["report"]["existing"]
        );
        s.cmd(&["pull", "doc", "s", "--apply=bindings/b"]).code(0);
        let written = s.doc();
        assert_eq!(written["sources"], changed["sources"]);
        assert_eq!(
            written["schemas"]["Existing"],
            changed["schemas"]["Existing"]
        );
        assert_eq!(
            written["schemas"]["Unrelated"],
            changed["schemas"]["Unrelated"]
        );
        written
    };
    for path in [
        "/schemas/Unrelated",
        "/schemas/Existing",
        "/sources/s/data/result/additions/schemas/Added",
    ] {
        let mut changed = doc.clone();
        *changed.pointer_mut(path).unwrap() = json!({"type":"integer"});
        let written = apply(&changed);
        assert_eq!(written["bindings"]["b"]["data"], "after");
        assert_eq!(
            written["schemas"]["Added"],
            changed["sources"]["s"]["data"]["result"]["additions"]["schemas"]["Added"]
        );
    }
    doc["sources"]["s"]["data"]["result"]["report"]["existing"][0]["proposal"] =
        json!({"remove":["data"]});
    doc["sources"]["s"]["data"]["result"]["additions"] = json!({});
    doc["schemas"]["Existing"] = json!({"type":"integer"});
    let removed = apply(&doc);
    assert!(removed["bindings"]["b"].get("data").is_none());
    assert_eq!(removed["schemas"], doc["schemas"]);
}

#[test]
fn an_unshared_output_uses_its_own_verdict_and_the_atomic_proposal_class() {
    let s = Session::new();
    for (class, proposal, held) in [
        ("non-breaking", json!({"output":{"type":"integer"}}), true),
        ("non-breaking", json!({"remove":["output"]}), true),
        (
            "dangerous",
            json!({"input":{"type":"integer"},"output":{"type":"string","maxLength":5}}),
            false,
        ),
        (
            "non-breaking",
            json!({"output":{"type":"string","maxLength":5}}),
            false,
        ),
        ("breaking", json!({"input":{"type":"integer"}}), false),
        (
            "breaking",
            json!({"input":{"type":"integer"},"output":{"type":"string","maxLength":5}}),
            true,
        ),
    ] {
        let doc = json!({"openbindings":"0.2.0",
            "operations":{"op":{"input":{"type":"string"},"output":{"type":"string"}}},
            "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":{
            "added":[],"exhaustive":true,"existing":[{"binding":"b","status":"stale","change":class,"proposal":proposal}]}}}}},
            "bindings":{"b":{"source":"s","operation":"op"}}});
        s.put("doc", &doc.to_string());
        let r = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
        assert_eq!(s.doc() == doc, held, "{class} {proposal} {}", r.stderr);
        if held {
            assert!(r.stderr.contains("--apply=bindings/b"), "{}", r.stderr);
            s.cmd(&["pull", "doc", "s", "--apply=bindings/b"]).code(0);
            assert_ne!(s.doc()["operations"], doc["operations"]);
        }
    }
}

#[test]
fn bulk_apply_must_check_the_combination_of_a_retarget_and_a_schema_change() {
    let s = Session::new();
    let binding = json!({"binding":"b","status":"stale","change":"non-breaking",
                         "proposal":{"output":{"$ref":"#/schemas/S"}}});
    let schema = json!({"schema":"S","status":"stale","change":"non-breaking",
                        "proposal":{"schema":{"type":"integer"}}});
    for entries in [json!([binding, schema]), json!([schema, binding])] {
        let doc = json!({"openbindings":"0.2.0",
            "operations":{"read":{"input":{"$ref":"#/schemas/S"},"output":{"type":"string"}}},
            "schemas":{"S":{"type":"string"}},
            "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":{
                "added":[],"exhaustive":true,"existing":entries}}}}},
            "bindings":{"b":{"source":"s","operation":"read"}}});
        s.put("doc", &doc.to_string());
        let check = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
        assert!(
            check
                .stdout
                .contains("resulting output compatibility for read is incompatible"),
            "{} {}",
            check.stdout,
            check.stderr
        );
        assert!(
            check.stderr.contains("--apply=schemas/S"),
            "{}",
            check.stderr
        );
        assert_eq!(s.doc(), doc);
        let r = s
            .cmd(&["pull", "doc", "s", "--apply", "-F", "json"])
            .code(0);
        assert_eq!(s.doc(), doc, "{} {}", r.stdout, r.stderr);
        assert!(r.stderr.contains("--apply=bindings/b"), "{}", r.stderr);
        assert!(r.stderr.contains("--apply=schemas/S"), "{}", r.stderr);
        let report = r.json();
        let review = report["sources"][0]["jointReview"].as_array().unwrap();
        assert_eq!(review.len(), 2);
        for name in ["bindings/b", "schemas/S"] {
            assert!(
                review.contains(&json!({"entry":name,"operation":"read","reason":"incompatible"}))
            );
        }
        s.cmd(&[
            "pull",
            "doc",
            "s",
            "--apply=bindings/b",
            "--apply=schemas/S",
        ])
        .code(0);
        assert_eq!(
            s.doc()["operations"]["read"]["output"],
            binding["proposal"]["output"]
        );
        assert_eq!(s.doc()["schemas"]["S"], schema["proposal"]["schema"]);
    }
}

#[test]
fn combined_checks_keep_safe_edits_and_require_acceptance_of_each_contributor() {
    let s = Session::new();
    let retarget = json!({"binding":"b","status":"stale","change":"non-breaking",
                          "proposal":{"output":{"$ref":"#/schemas/S"}}});
    let other = json!({"binding":"c","status":"stale","change":"non-breaking",
                      "proposal":{"output":{"type":"integer"}}});
    let hold = json!({"type":"string","pattern":"^t"});
    let ok = json!({"type":"string","maxLength":5});
    for (new, verdict) in [(hold, "indeterminate"), (ok, "compatible")] {
        let update = json!({"schema":"S","status":"stale","change":"non-breaking","proposal":{"schema":new}});
        let doc = json!({"openbindings":"0.2.0",
            "operations":{"read":{"input":{"$ref":"#/schemas/S"},"output":{"type":"string"}},"other":{"output":{"type":"number"}}},
            "schemas":{"S":{"type":"string"}},
            "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":{
                "added":[],"exhaustive":true,"existing":[retarget,update,other]}}}}},
            "bindings":{"b":{"source":"s","operation":"read"},"c":{"source":"s","operation":"other"}}});
        for named in ["", "bindings/b", "schemas/S"] {
            s.put("doc", &doc.to_string());
            let mut args = vec!["pull", "doc", "s", "--apply"];
            let flag = format!("--apply={named}");
            if !named.is_empty() {
                args.push(&flag);
            }
            let mut preview = args.clone();
            preview.push("--dry-run");
            let preview = s.cmd(&preview).code(0);
            assert_eq!(s.doc(), doc);
            let result = s.cmd(&args).code(0);
            let after = s.doc();
            assert_eq!(
                after["operations"]["other"]["output"], other["proposal"]["output"],
                "{}",
                result.stderr
            );
            for (key, path) in [
                ("bindings/b", "/operations/read/output"),
                ("schemas/S", "/schemas/S"),
            ] {
                let applied = verdict == "compatible" || named == key;
                assert_eq!(
                    doc.pointer(path) != after.pointer(path),
                    applied,
                    "{key} {}",
                    result.stderr
                );
                if !applied {
                    for response in [&result, &preview] {
                        assert!(
                            response.stderr.contains(&format!("--apply={key}")),
                            "{}",
                            response.stderr
                        );
                        assert!(
                            response.stderr.contains(
                                "resulting output compatibility for read is indeterminate"
                            ),
                            "{}",
                            response.stderr
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_breaking_schema_becoming_output_relevant_must_be_named() {
    let s = Session::new();
    let doc = json!({"openbindings":"0.2.0",
        "operations":{"read":{"input":{"$ref":"#/schemas/S"},"output":{"type":"string"}}},
        "schemas":{"S":{"type":"string"}},
        "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":{
            "added":[],"exhaustive":true,"existing":[
              {"binding":"b","status":"stale","change":"non-breaking","proposal":{"output":{"$ref":"#/schemas/S"}}},
              {"schema":"S","status":"stale","change":"breaking","proposal":{"schema":{"type":"string","maxLength":10}}}
            ]}}}}},
        "bindings":{"b":{"source":"s","operation":"read"}}});
    s.put("doc", &doc.to_string());
    let bulk = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
    assert_eq!(
        s.doc()["operations"]["read"]["output"],
        json!({"$ref":"#/schemas/S"})
    );
    assert_eq!(s.doc()["schemas"], doc["schemas"]);
    assert!(bulk.stderr.contains("--apply=schemas/S"), "{}", bulk.stderr);
    s.put("doc", &doc.to_string());
    s.cmd(&["pull", "doc", "s", "--apply", "--apply=schemas/S"])
        .code(0);
    assert_eq!(s.doc()["schemas"]["S"]["maxLength"], 10);
    assert_eq!(
        s.doc()["operations"]["read"]["output"],
        json!({"$ref":"#/schemas/S"})
    );
}

#[test]
fn changing_the_selected_set_may_expose_another_unsafe_reference_path() {
    let s = Session::new();
    let schema = |key: &str, value: Value| {
        json!({
            "schema":key,"status":"stale","change":"non-breaking","proposal":{"schema":value}
        })
    };
    let mut entries = vec![
        json!({"binding":"b","status":"current"}),
        schema("X", json!({"$ref":"#/schemas/M"})),
        schema("M", json!({"type":"integer"})),
        schema("Y", json!({"$ref":"#/schemas/Z"})),
        schema("Z", json!({"type":"integer"})),
    ];
    for _ in 0..2 {
        let doc = json!({
            "openbindings":"0.2.0",
            "operations":{"op":{"input":{"allOf":[{"$ref":"#/schemas/M"},{"$ref":"#/schemas/Z"}]},"output":{"$ref":"#/schemas/X"}}},
            "schemas":{"X":{"$ref":"#/schemas/Y"},"Y":{"type":"string"},"M":{"type":"string"},"Z":{"type":"string"}},
            "bindings":{"b":{"source":"s","operation":"op"}},
            "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":{"added":[],"existing":entries,"exhaustive":true}}}}}
        });
        s.put("doc", &doc.to_string());
        let reply = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
        assert_eq!(s.doc(), doc, "{} {}", reply.stdout, reply.stderr);
        for key in ["X", "Y", "M", "Z"] {
            assert!(
                reply.stderr.contains(&format!("--apply=schemas/{key}")),
                "{} {}",
                reply.stdout,
                reply.stderr
            );
        }
        entries.reverse();
    }
}

#[test]
fn identical_output_writes_cannot_bypass_another_sources_breaking_classification() {
    let s = Session::new();
    let source = |binding: &str, change: &str| {
        json!({"kind":"test@1","data":{"result":{
            "additions":{},"report":{"added":[],"exhaustive":true,"existing":[
                {"binding":binding,"status":"current"},
                {"schema":"Item","status":"stale","change":change,"proposal":{"schema":{"type":"integer"}}}
            ]}
        }}})
    };
    for classes in [
        ["breaking", "non-breaking"],
        ["non-breaking", "breaking"],
        ["non-breaking", "non-breaking"],
    ] {
        let doc = json!({
            "openbindings":"0.2.0","operations":{"op":{"output":{"$ref":"#/schemas/Item"}}},
            "schemas":{"Item":{"type":"number"}},
            "sources":{"a":source("ba",classes[0]),"z":source("bz",classes[1])},
            "bindings":{"ba":{"source":"a","operation":"op"},"bz":{"source":"z","operation":"op"}}
        });
        s.put("doc", &doc.to_string());
        let result = s.cmd(&["pull", "doc", "--apply"]).code(0);
        if classes.contains(&"breaking") {
            assert_eq!(s.doc(), doc, "{} {}", result.stdout, result.stderr);
            assert!(
                result.stderr.contains("--apply=schemas/Item"),
                "{}",
                result.stderr
            );
            s.cmd(&["pull", "doc", "--apply=schemas/Item"]).code(0);
        }
        assert_eq!(s.doc()["schemas"]["Item"], json!({"type":"integer"}));
    }
}

#[test]
fn a_new_schema_identity_can_change_an_existing_output_without_writing_it() {
    let s = Session::new();
    let uri = "https://example.invalid/K";
    for (output, input, hold) in [
        (
            json!({"$ref":uri}),
            json!({"$id":uri,"type":"integer"}),
            true,
        ),
        (
            json!({"$ref":"#/schemas/N"}),
            json!({"$id":uri,"type":"integer"}),
            true,
        ),
        (json!({"$ref":uri}), json!({"type":"integer"}), false),
        (
            json!({"$ref":uri}),
            json!({"$id":"https://example.invalid/J","type":"integer"}),
            false,
        ),
    ] {
        let doc = json!({"openbindings":"0.2.0",
            "operations":{"read":{"input":{"type":"string"},"output":output}},
            "schemas":{"N":{"$ref":uri}},
            "sources":{"s":{"kind":"test@1","data":{"result":{"additions":{},"report":{
                "added":[],"exhaustive":true,"existing":[{"binding":"b","status":"stale",
                    "change":"non-breaking","proposal":{"input":input}}]}}}}},
            "bindings":{"b":{"source":"s","operation":"read"}}});
        s.put("doc", &doc.to_string());
        let preview = s.cmd(&["pull", "doc", "s", "--check"]).code(1);
        assert_eq!(s.doc(), doc);
        let bulk = s.cmd(&["pull", "doc", "s", "--apply"]).code(0);
        assert_eq!(s.doc() == doc, hold, "{}", bulk.stderr);
        if hold {
            assert!(
                preview
                    .stdout
                    .contains("resulting output compatibility for read is indeterminate"),
                "{}",
                preview.stdout
            );
            assert!(
                bulk.stderr.contains("--apply=bindings/b"),
                "{}",
                bulk.stderr
            );
            s.cmd(&["pull", "doc", "s", "--apply=bindings/b"]).code(0);
        }
        assert_eq!(s.doc()["operations"]["read"]["input"], input);
    }
}
#[test]
fn retargeting_an_output_preserves_all_sources_classifications_of_the_same_write() {
    let s = Session::new();
    for classes in [
        ["breaking", "non-breaking"],
        ["non-breaking", "breaking"],
        ["non-breaking", "non-breaking"],
    ] {
        let schema = |class: &str| {
            json!({
                "schema":"S","status":"stale","change":class,"proposal":{"schema":{"type":"number"}}
            })
        };
        let doc = json!({
            "openbindings":"0.2.0",
            "operations":{"read":{"input":{"$ref":"#/schemas/S"},"output":{"type":"number"}},
                          "other":{"input":{"$ref":"#/schemas/S"}}},
            "schemas":{"S":{"type":"integer"}},
            "bindings":{"b":{"source":"a","operation":"read"},"c":{"source":"z","operation":"other"}},
            "sources":{
                "a":{"kind":"test@1","data":{"result":{"additions":{},"report":{"exhaustive":true,"added":[],"existing":[
                    {"binding":"b","status":"stale","change":"non-breaking","proposal":{"output":{"$ref":"#/schemas/S"}}},
                    schema(classes[0])
                ]}}}},
                "z":{"kind":"test@1","data":{"result":{"additions":{},"report":{"exhaustive":true,"added":[],"existing":[
                    {"binding":"c","status":"current"},schema(classes[1])
                ]}}}}
            }
        });
        for order in [["a", "z"], ["z", "a"]] {
            for extra in [None, Some("--apply=bindings/b"), Some("--apply=schemas/S")] {
                let mut args = vec!["pull", "doc", order[0], order[1], "--apply"];
                args.extend(extra);
                s.put("doc", &doc.to_string());
                let held = classes.contains(&"breaking") && extra != Some("--apply=schemas/S");
                let result = s.cmd(&args).code(0);
                assert_eq!(
                    s.doc()["schemas"]["S"]["type"],
                    if held { "integer" } else { "number" },
                    "{classes:?} {args:?} {}",
                    result.stderr
                );
                assert_eq!(
                    s.doc()["operations"]["read"]["output"],
                    json!({"$ref":"#/schemas/S"})
                );
                s.put("doc", &doc.to_string());
                args.push("--dry-run");
                let dry = s.cmd(&args).code(0);
                assert_eq!(s.doc(), doc);
                if held {
                    assert!(dry.stderr.contains("--apply=schemas/S"), "{}", dry.stderr);
                    assert!(!dry.stderr.lines().any(|line|line.contains("would apply") && line.contains("schemas/S:")),"{}",dry.stderr);
                }
            }
        }
    }
}

#[test]
fn suggested_bulk_command_must_keep_the_source_reporting_a_breaking_output() {
    let s = Session::new();
    let schema = |class: &str| {
        json!({
            "schema":"S","status":"stale","change":class,"proposal":{"schema":{"type":"integer"}}
        })
    };
    let doc = json!({
        "openbindings":"0.2.0",
        "operations":{"read":{"output":{"$ref":"#/schemas/S"}},"other":{"output":{"$ref":"#/schemas/S"}},"safe":{"input":{"type":"integer"}}},
        "schemas":{"S":{"type":"number"}},
        "bindings":{"b":{"source":"a","operation":"read"},"c":{"source":"z","operation":"other"},"d":{"source":"z","operation":"safe"}},
        "sources":{
            "independent":{"kind":"test@1","data":{"result":{
                "additions":{"operations":{"new":{}},"bindings":{"new":{"source":"independent","operation":"new"}}},
                "report":{"exhaustive":true,"added":[{"binding":"new","operation":"new"}],"existing":[]}
            }}},
            "a":{"kind":"test@1","data":{"result":{"additions":{},"report":{"exhaustive":true,"added":[],"existing":[
                {"binding":"b","status":"current"},schema("breaking")
            ]}}}},
            "z":{"kind":"test@1","data":{"result":{"additions":{},"report":{"exhaustive":true,"added":[],"existing":[
                {"binding":"c","status":"current"},schema("non-breaking"),
                {"binding":"d","status":"stale","change":"non-breaking","proposal":{"input":{"type":"number"}}}
            ]}}}}
        }
    });
    s.put("doc", &doc.to_string());
    let check = s.cmd(&["pull", "doc", "--check"]).code(1);
    assert_eq!(s.doc(), doc);
    let command = check
        .stderr
        .lines()
        .filter_map(|line| line.strip_prefix("hint: ob source "))
        .find_map(|line| line.split_once(" --apply ").map(|(cmd, _)| cmd))
        .unwrap_or_else(|| panic!("missing bulk hint: {}", check.stderr));
    let mut args: Vec<_> = command.split_ascii_whitespace().collect();
    args.push("--apply");
    let run = s.cmd(&args).code(0);
    assert_eq!(
        s.doc()["bindings"],
        doc["bindings"],
        "{} {}",
        check.stderr,
        run.stderr
    );
    assert_eq!(
        s.doc()["schemas"],
        doc["schemas"],
        "{} {}",
        check.stderr,
        run.stderr
    );
    assert_eq!(
        s.doc()["operations"]["safe"]["input"],
        json!({"type":"number"})
    );
}

#[test]
fn joint_hold_names_a_schema_first_reached_by_the_proposed_output() {
    let s = Session::new();
    let doc = json!({
        "openbindings":"0.2.0",
        "operations":{"read":{"output":{"type":"number"}}},
        "schemas":{"S":{"type":"number"}},
        "bindings":{"b":{"source":"a","operation":"read"}},
        "sources":{"a":{"kind":"test@1","data":{"result":{"additions":{},"report":{"exhaustive":true,"added":[],"existing":[
            {"binding":"b","status":"stale","change":"non-breaking","proposal":{"output":{"$ref":"#/schemas/S"}}},
            {"schema":"S","status":"stale","change":"non-breaking","proposal":{"schema":{"type":"string"}}}
        ]}}}}}
    });
    s.put("doc", &doc.to_string());
    for (args, code) in [
        (vec!["--check"], 1),
        (vec!["--apply", "--dry-run"], 0),
        (vec!["--apply"], 0),
    ] {
        let result = s.cmd(&[&["pull", "doc"][..], &args].concat()).code(code);
        assert_eq!(s.doc(), doc);
        for entry in ["bindings/b", "schemas/S"] {
            assert!(
                result.stderr.contains(&format!("--apply={entry}")),
                "{}",
                result.stderr
            );
        }
    }
}

#[test]
fn one_mixed_proposal_must_respect_a_breaking_peer_on_a_new_output_reference() {
    let s = Session::new();
    let doc = json!({
        "openbindings":"0.2.0",
        "operations":{"read":{"input":{"type":"integer"},"output":{"type":"number"}}},
        "bindings":{"b":{"source":"a","operation":"read"},"c":{"source":"z","operation":"read"}},
        "sources":{
            "a":{"kind":"test@1","data":{"result":{"additions":{},"report":{"exhaustive":true,"added":[],"existing":[
                {"binding":"b","status":"stale","change":"breaking","proposal":{"input":{"type":"number"}}}
            ]}}}},
            "z":{"kind":"test@1","data":{"result":{"additions":{},"report":{"exhaustive":true,"added":[],"existing":[
                {"binding":"c","status":"stale","change":"non-breaking","proposal":{"input":{"type":"number"},"output":{"$ref":"#/operations/read/input"}}}
            ]}}}}
        }
    });
    s.put("doc", &doc.to_string());
    let result = s.cmd(&["pull", "doc", "--apply"]).code(0);
    assert_eq!(s.doc(), doc, "{}", result.stderr);
    assert!(
        result.stderr.contains("--apply=bindings/c"),
        "{}",
        result.stderr
    );
    s.cmd(&["pull", "doc", "--apply=bindings/c"]).code(0);
    assert_eq!(s.doc()["operations"]["read"]["input"]["type"], "number");
}

#[test]
fn a_capped_delegated_source_notice_survives_without_an_extra_local_read() {
    let s = Session::new();
    let mut entries = Vec::new();
    let mut bindings = json!({});
    for i in 0..12 {
        let key = format!("b{i}");
        bindings[&key] = json!({"source":"s","operation":"op"});
        entries.push(json!({"binding":key,"status":"current"}));
    }
    entries.push(json!({"source":"s","status":"current","notices":[{
        "code":"delegate.fact","message":"Detail after the cap.","details":{"version":99}
    }]}));
    let report = json!({"exhaustive":true,"added":[],"existing":entries});
    s.put_result(report.clone(), json!({}));
    let mut doc = s.doc();
    doc["bindings"] = bindings;
    doc["sources"]["s"]["kind"] = json!("delegate@1");
    let before = doc.to_string();
    s.put("doc", &before);
    let text = s.cmd(&["pull", "doc", "s", "--check"]).code(0).stdout;
    assert_eq!(
        text.matches("Source notices are available with -F json")
            .count(),
        1
    );
    assert!(!text.contains("Detail after the cap."));
    let printed = s
        .cmd(&["pull", "doc", "s", "--check", "-Fjson"])
        .code(0)
        .json();
    let source = &printed["sources"][0];
    assert_eq!(source["report"], report);
    assert!(source.get("supplementaryNotices").is_none());
    assert_eq!(before, s.text("doc"));
}

/// A plain --apply takes a stale schema outside what the document binds,
/// so when a legacy record names it, the bulk command a check gives names
/// it too, beside the source's ordinary proposal, and that command applies.
/// The check still reports the schema as outside and gives it no step of
/// its own.
#[test]
fn a_legacy_bulk_hint_names_a_protected_schema_outside_what_the_document_binds() {
    let s = Session::new();
    let t = json!([
        current("shared"),
        proposing(
            "bindings/neighbour",
            json!({"data":{"v":2},"input":{"type":"string"}})
        ),
        proposing("schemas/Loose", json!({"schema":true})),
    ]);
    // Loose is a schema no operation of t's bindings reaches.
    let mut control = two_sources(json!([current("pinned")]), t);
    control["schemas"]["Loose"] = json!({"type":"integer"});
    let mut doc = control.clone();
    doc["sources"]["a"]["x-ob-pull"] = json!({"keptSchemas":{"Loose":"saved"}});
    let writes = [
        ("/bindings/neighbour/data", json!({"v":2})),
        ("/operations/free/input", json!({"type":"string"})),
        ("/schemas/Loose", json!(true)),
    ];
    let both = |doc: &Value| with_values(doc, &writes);
    let outside = "  stale       schemas/Loose";
    // Without the record a plain --apply takes both proposals.
    s.put("doc", &control.to_string());
    let dry = s
        .cmd(&["pull", "doc", "t", "--apply", "--dry-run", "-F", "json"])
        .code(0)
        .json();
    assert_eq!(
        applied_entries(&dry),
        ["bindings/neighbour", "schemas/Loose"]
    );
    let check = s.cmd(&["pull", "doc", "t", "--check"]).code(1);
    assert!(check.stderr.contains("hint: ob source pull doc t --apply applies every proposal, --apply=<entry> the named ones\n"), "{}", check.stderr);
    s.cmd(&["pull", "doc", "t", "--apply"]).code(0);
    assert_eq!(s.doc(), both(&control));
    // With it, plain --apply is refused whole, and the check's bulk command
    // names the outside schema without making it a step or in scope.
    s.put("doc", &doc.to_string());
    refuses_the_whole_write(&s, &["pull", "doc", "t", "--apply"], &["schemas/Loose"]);
    let check = s.cmd(&["pull", "doc", "t", "--check"]).code(1);
    let row = check.stdout.lines().find(|line| line.starts_with(outside));
    assert!(
        row.is_some_and(|row| row.ends_with("; outside what the document binds")),
        "{}",
        check.stdout
    );
    let hint = "hint: ob source pull doc t --apply --apply=schemas/Loose pulls the same sources again and applies eligible proposals and additions. Review the named entries before accepting them. schemas/Loose is outside what the document binds.\n";
    assert!(check.stderr.contains(hint), "{}", check.stderr);
    assert!(
        !check.stderr.contains("--apply applies"),
        "{}",
        check.stderr
    );
    assert!(
        !check.stderr.contains("applies this proposal"),
        "{}",
        check.stderr
    );
    assert_eq!(s.text("doc"), doc.to_string());
    s.cmd(&["pull", "doc", "t", "--apply", "--apply=schemas/Loose"])
        .code(0);
    assert_eq!(s.doc(), both(&doc));
}
