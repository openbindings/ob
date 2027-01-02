//! A file or an address as the first word of ob: its operations are commands, with nothing
//! saved. Each is compared with the `ob invoke` that it stands for: what is
//! printed, how it ends, and what the service gets.
use openbindings_openapi::KIND_31;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    net::TcpListener,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

#[path = "support/http_request.rs"]
mod http_request;
#[path = "support/programs.rs"]
#[allow(dead_code, reason = "tests/usage_kind.rs needs more of it")]
mod programs;
#[path = "support/warnings.rs"]
mod warnings;
use http_request::Request;

struct Work(tempfile::TempDir);
impl Work {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn path(&self, name: &str) -> PathBuf {
        // As ob names it: macOS keeps temporary files behind a link, and
        // Windows answers with a prefix that ob does not show.
        let folder = self.0.path().canonicalize().unwrap();
        let folder = folder.to_str().unwrap();
        PathBuf::from(folder.strip_prefix(r"\\?\").unwrap_or(folder)).join(name)
    }
    fn file(&self, name: &str, text: impl AsRef<[u8]>) {
        fs::write(self.path(name), text).unwrap();
    }
    fn ob(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
        command
            .current_dir(self.path(""))
            .env("OB_CONFIG_DIR", self.path("config"))
            .env("COLUMNS", "1000")
            .stdin(Stdio::null())
            .args(args);
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
            command.env_remove(key).env_remove(key.to_lowercase());
        }
        command
    }
    fn run(&self, args: &[&str]) -> Run {
        Run::of(self.ob(args).output().unwrap())
    }
    #[track_caller]
    fn ends(&self, args: &[&str], code: i32) -> Run {
        let run = self.run(args);
        assert_eq!(run.code, Some(code), "{args:?}: {run:?}");
        run
    }
    /// A refusal of the words themselves: nothing is on standard output.
    #[track_caller]
    fn refuses(&self, args: &[&str], message: &str, hint: &str) {
        let run = self.ends(args, 2);
        let expected = format!("error: {message}\nhint: {hint}\n");
        assert_eq!((&*run.err, &*run.out), (&*expected, ""), "{args:?}");
    }
}

#[derive(Debug, PartialEq)]
struct Run {
    code: Option<i32>,
    out: String,
    err: String,
}
impl Run {
    fn of(output: Output) -> Self {
        warnings::check(&output.stdout, &output.stderr);
        Self {
            code: output.status.code(),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }
}

/// What the service does once it has a request, before it answers.
type Before = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;
type Text = Arc<Mutex<Option<String>>>;

/// Answers `/open` with its query, `/secret` to those with its key, and `/broken`
/// with a failure. It publishes `document`, and `/moved` is now at `moved`.
struct Service {
    origin: String,
    seen: mpsc::Receiver<Request>,
    before: Before,
    document: Text,
    moved: Text,
}
impl Service {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (send, seen) = mpsc::channel();
        let before = Before::default();
        let first = before.clone();
        let (document, moved) = (Text::default(), Text::default());
        let (its, to) = (document.clone(), moved.clone());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let request = Request::read(&stream);
                if let Some(act) = first.lock().unwrap().take() {
                    act();
                }
                let target = request.line.split(' ').nth(1).unwrap().to_owned();
                let (path, query) = target.split_once('?').unwrap_or((&target, ""));
                let mut place = String::new();
                let (status, body) = match path {
                    "/.well-known/openbindings" | "/tasks.obi.json" => {
                        match its.lock().unwrap().clone() {
                            Some(document) => (200, document),
                            None => (404, String::new()),
                        }
                    }
                    "/moved" => {
                        let to = to.lock().unwrap().clone().unwrap();
                        place = format!("Location: {to}\r\n");
                        (302, String::new())
                    }
                    "/none.obi.json" => (404, String::new()),
                    "/open" | "/other" => (200, json!([path, query]).to_string()),
                    "/secret" if request.field("x-key") == Some("k-1") => (200, "\"told\"".into()),
                    "/secret" => (401, String::new()),
                    _ => (500, r#"{"why":"broken"}"#.into()),
                };
                let _ = send.send(request);
                write!(
                    stream,
                    "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\n{place}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        Self {
            origin,
            seen,
            before,
            document,
            moved,
        }
    }
    /// Publishes this document, at a path of its own and for the origin.
    fn gives(&self, document: &str) {
        *self.document.lock().unwrap() = Some(document.to_owned());
    }
    /// What arrived since the last look: the first line, the fields and the body.
    fn arrived(&self) -> Vec<String> {
        let mut found = Vec::new();
        while let Ok(request) = self.seen.recv_timeout(Duration::from_millis(100)) {
            found.push(format!(
                "{} {:?} {:?}",
                request.line, request.fields, request.body
            ));
        }
        found
    }
}
const NOWHERE: &str = "http://127.0.0.1:9";

/// Operations that take input, need a key, fail, have no kind here and are named
/// as a command of ob.
fn tasks(origin: &str) -> Value {
    let query =
        |name: &str, kind: &str| json!({"name": name, "in": "query", "schema": {"type": kind}});
    let done =
        json!({"200": {"description": "Done", "content": {"application/json": {"schema": {}}}}});
    let api = json!({
        "openapi": "3.1.0", "info": {"title": "Tasks", "version": "1"},
        "servers": [{"url": origin}],
        "components": {"securitySchemes": {"key": {"type": "apiKey", "in": "header", "name": "X-Key"}}},
        "paths": {
            "/open": {"get": {
                "parameters": [query("status", "string"), query("limit", "integer")],
                "responses": done
            }},
            "/other": {"get": {"responses": done}},
            "/broken": {"get": {"responses": done}},
            "/secret": {"get": {"security": [{"key": []}], "responses": done}}
        }
    });
    let bind = |operation: &str, path: &str| json!({"operation": operation, "source": "api", "data": {"path": path, "method": "get"}});
    json!({
        "openbindings": "0.2.0", "name": "Tasks",
        "operations": {
            "listTasks": {
                "aliases": ["all-tasks"],
                "description": "List the tasks.\nMore about it.",
                "input": {"type": "object", "required": ["status"], "properties": {
                    "status": {"type": "string", "enum": ["open", "done"], "description": "Which ones"},
                    "limit": {"type": "integer"}
                }}
            },
            "broken": {}, "secret": {}, "elsewhere": {}, "show": {}
        },
        "sources": {
            "api": {"kind": KIND_31, "data": {"document": api}},
            "other": {"kind": "example.other"}
        },
        "bindings": {
            "listTasks.http": {"operation": "listTasks", "source": "api", "data": {
                "path": "/open", "method": "get",
                "input": {"query": {"status": "status", "limit": "limit"}}
            }},
            "broken.http": bind("broken", "/broken"),
            "secret.http": bind("secret", "/secret"),
            "show.http": bind("show", "/other"),
            "elsewhere.other": {"operation": "elsewhere", "source": "other"}
        }
    })
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_command_of_a_file_is_the_call_it_stands_for() {
    let work = Work::new();
    let service = Service::new();
    let text = tasks(&service.origin).to_string();
    fs::create_dir(work.path("api")).unwrap();
    let whole = work.path("tasks.obi.json").to_str().unwrap().to_owned();
    for name in ["tasks.obi.json", "api/tasks", "my tasks.json"] {
        work.file(name, &text);
    }
    let files = [
        "tasks.obi.json",
        "./tasks.obi.json",
        "api/../tasks.obi.json",
        "api/tasks",
        "my tasks.json",
        &whole,
    ];
    let none: &[&str] = &[];
    let open = r#"{"status":"open","limit":5}"#;
    let mut sent = 0;
    for (options, commands, after, call, code) in [
        (
            none,
            &["list-tasks", "listTasks", "all-tasks"][..],
            &["--status", "open", "--limit", "5"][..],
            &["listTasks", "--input", open][..],
            0,
        ),
        (
            &["--timeout", "9s", "--frames"],
            &["list-tasks"],
            &["--input", open],
            &["listTasks", "--input", open],
            0,
        ),
        (&["-Fjson"], &["broken"], none, &["broken"], 1),
        (none, &["show"], none, &["show"], 0),
        (&["--no-input"], &["secret"], none, &["secret"], 3),
        (
            &["--context", "@key.json"],
            &["secret"],
            none,
            &["secret"],
            0,
        ),
        (
            &["--preflight", "--no-input"],
            &["secret"],
            none,
            &["secret"],
            3,
        ),
        (none, &["elsewhere"], none, &["elsewhere"], 2),
    ] {
        let key = json!({"credentials": {(&service.origin): {"key": "k-1"}}});
        work.file("key.json", key.to_string());
        for file in files {
            let by_invoke = work.ends(&[&["invoke"], options, &[file], call].concat(), code);
            let requests = service.arrived();
            for command in commands {
                let by_file = work.run(&[options, &[file, command], after].concat());
                assert_eq!(by_file, by_invoke, "{file} {command}");
                assert_eq!(service.arrived(), requests, "{file} {command}");
            }
            sent += requests.len();
        }
    }
    assert!(sent >= 4 * files.len(), "{sent}");
    // Nothing is saved, and what is registered is not even looked at.
    assert!(!work.path("config").exists());
    fs::create_dir(work.path("config")).unwrap();
    work.file("config/interfaces", "no folder");
    work.ends(&["tasks.obi.json", "show"], 0);
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_command_of_a_file_uses_the_sign_in_of_that_file() {
    let work = Work::new();
    let service = Service::new();
    let text = tasks(&service.origin).to_string();
    fs::create_dir(work.path("api")).unwrap();
    work.file("tasks.obi.json", &text);
    work.file("copy.obi.json", &text);
    let key = json!({"credentials": {(&service.origin): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    work.ends(&["context", "set", "tasks.obi.json", "api", "@key.json"], 0);
    let whole = work.path("tasks.obi.json").to_str().unwrap().to_owned();
    let sends = |file: &str| {
        let by_invoke = work.ends(&["invoke", "--no-input", file, "secret"], 0);
        let requests = service.arrived();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].contains("k-1"), "{requests:?}");
        let by_file = work.run(&["--no-input", file, "secret"]);
        assert_eq!((by_file, service.arrived()), (by_invoke, requests));
    };
    for file in ["tasks.obi.json", "api/../tasks.obi.json", &whole] {
        sends(file);
    }
    // The same bytes at another path are another document.
    let by_invoke = work.ends(&["invoke", "--no-input", "copy.obi.json", "secret"], 3);
    let by_file = work.run(&["--no-input", "copy.obi.json", "secret"]);
    assert_eq!(by_file, by_invoke);
    assert!(service.arrived().is_empty());
    // Editing only the version changes nothing about the call.
    let mut edited = tasks(&service.origin);
    edited["sources"]["api"]["data"]["document"]["info"]["version"] = json!("2");
    work.file("tasks.obi.json", edited.to_string());
    sends("tasks.obi.json");
    // Moving the service to another origin leaves the key behind.
    let other = Service::new();
    edited["sources"]["api"]["data"]["document"]["servers"][0]["url"] = json!(other.origin);
    work.file("tasks.obi.json", edited.to_string());
    let by_invoke = work.ends(&["invoke", "--no-input", "tasks.obi.json", "secret"], 3);
    let by_file = work.run(&["--no-input", "tasks.obi.json", "secret"]);
    assert_eq!(by_file, by_invoke);
    assert!(
        by_file.err.contains("calls go to other servers now"),
        "{by_file:?}"
    );
    assert!(!by_file.err.contains("k-1"));
    assert!(service.arrived().is_empty() && other.arrived().is_empty());
}

/// The questions at a terminal are those of `ob invoke`, and so is what an answer
/// is stored under. An option that is left out is asked for before the call.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_command_of_a_file_asks_as_ob_invoke_does() {
    let work = Work::new();
    let service = Service::new();
    work.file("tasks.obi.json", tasks(&service.origin).to_string());
    let asked = |store: &str, args: &[&str], steps: Value| {
        let mut command = programs::at_a_terminal();
        command
            .arg(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .current_dir(work.path(""))
            .env("OB_CONFIG_DIR", work.path(store))
            .env("OB_SERVICE_TTY_COLUMNS", "1000")
            .env("OB_SERVICE_TTY_STEPS", steps.to_string());
        let output = command.output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        (output.stdout, String::from_utf8(output.stderr).unwrap())
    };
    let steps = || json!([["(not echoed):", "k-1"], ["[Y/n] ", "y"]]);
    let by_invoke = asked("one", &["invoke", "tasks.obi.json", "secret"], steps());
    let requests = service.arrived();
    let by_file = asked("two", &["tasks.obi.json", "secret"], steps());
    // The question names the folder of the store, which each has for itself.
    let store = |name: &str| work.path(name).join("contexts").display().to_string();
    let said = by_file.1.replace(&store("two"), &store("one"));
    assert_eq!((by_file.0, said), by_invoke);
    assert_eq!(service.arrived(), requests);
    // Each finds what the other has stored.
    for (store, args) in [
        ("one", &["tasks.obi.json", "secret"][..]),
        ("two", &["invoke", "tasks.obi.json", "secret"]),
    ] {
        asked(store, args, json!([]));
        assert_eq!(service.arrived().len(), 1);
    }
    let (out, said) = asked(
        "one",
        &["tasks.obi.json", "list-tasks"],
        json!([["--status: ", "open"]]),
    );
    assert_eq!(out, b"[\"/open\",\"status=open\"]\n", "{said}");
    assert!(
        said.starts_with("ob tasks.obi.json list-tasks lacks --status.\r\n")
            || said.starts_with("ob tasks.obi.json list-tasks lacks --status.\n"),
        "{said}"
    );
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn the_help_of_a_file_calls_nothing() {
    let work = Work::new();
    let service = Service::new();
    work.file("my tasks.json", tasks(&service.origin).to_string());
    let list = work.ends(&["my tasks.json"], 0).out;
    let start = "The interface in my tasks.json, which calls itself \"Tasks\"\n\nUsage: ob [ob's options] 'my tasks.json' [--exact] <command> [options]\n\nCommands:\n";
    assert!(list.starts_with(start), "{list}");
    assert!(
        list.contains("\n  list-tasks, all-tasks   List the tasks.\n")
            && list.contains("\nCommands ob cannot call:\n  elsewhere "),
        "{list}"
    );
    for args in [
        &["my tasks.json", "--help"][..],
        &["my tasks.json", "-h"],
        &["help", "my tasks.json"],
        &["--preflight", "my tasks.json"],
    ] {
        assert_eq!(work.ends(args, 0).out, list, "{args:?}");
    }
    let page = work.ends(&["my tasks.json", "list-tasks", "--help"], 0).out;
    assert!(
        page.starts_with("List the tasks.\n\nUsage: ob [ob's options] ")
            && page.contains("\nIt calls \"listTasks\" of ")
            && page.contains("--status <text>    Which ones (required; such as open, done)\n")
            && !page.contains("registered"),
        "{page}"
    );
    for args in [
        &["my tasks.json", "all-tasks", "-h"][..],
        &["my tasks.json", "listTasks", "--status", "open", "--help"],
        &["help", "my tasks.json", "list-tasks"],
    ] {
        assert_eq!(work.ends(args, 0).out, page, "{args:?}");
    }
    assert!(service.arrived().is_empty());
}

/// Nothing that an author wrote can pass for a line of ob's or reach the terminal raw.
#[test]
fn the_help_of_a_file_shows_an_authors_text_as_text() {
    let work = Work::new();
    let mut document = tasks(NOWHERE);
    document["name"] = json!("Tasks\u{1b}[31m\nUsage: ob");
    document["operations"]["bad\u{1b}[2J\nname"] =
        json!({"description": "\u{1b}]0;title\u{7}Harmless"});
    document["operations"]["show"]["description"] = json!("\u{1b}]0;title\u{7}Harmless");
    work.file("tasks.json", document.to_string());
    work.ends(&["shortcut", "add", "mine", "tasks.json"], 0);
    for first in ["tasks.json", "mine"] {
        let list = work.ends(&[first], 0).out;
        let page = work.ends(&[first, "show", "--help"], 0).out;
        for text in [&list, &page] {
            assert!(text.contains("Harmless"), "{text}");
            assert!(!text.contains(['\u{1b}', '\u{7}']), "{text}");
        }
        assert!(!list.contains("\nname"), "{list}");
        assert_eq!(list.matches("\nUsage: ob").count(), 1, "{list}");
        assert!(
            list.contains("this ob does not support the kind \"example.other\"\n"),
            "{list}"
        );
        assert!(
            list.contains("--timeout") && !list.contains("--native"),
            "{list}"
        );
        // An operation ob cannot call has help too.
        let page = work.ends(&[first, "elsewhere", "-h"], 0).out;
        assert!(page.contains("ob cannot call it: "), "{page}");
    }
}

/// The words are refused as those of an exposed command are, with the file as a
/// shell takes it.
#[test]
fn words_that_a_file_has_no_use_for_are_refused() {
    let work = Work::new();
    work.file("tasks.obi.json", tasks(NOWHERE).to_string());
    let file = "tasks.obi.json";
    let lists = "ob tasks.obi.json --help lists the commands";
    for (args, message, hint) in [
        (
            &[file, "nope"][..],
            "ob tasks.obi.json: there is no command \"nope\"",
            lists,
        ),
        (
            &[file, "validate"],
            "ob tasks.obi.json: there is no command \"validate\"",
            "validate is a command of ob, which goes first: ob validate tasks.obi.json",
        ),
        (
            &[file, "source", "pull"],
            "ob tasks.obi.json: there is no command \"source\"",
            "source is a command of ob, which goes first: ob source --help",
        ),
        (
            &[file, "--exact"],
            "ob tasks.obi.json needs a command",
            lists,
        ),
        (
            &[file, "--exact", "list-tasks"],
            "ob tasks.obi.json: no operation has the exact key or alias \"list-tasks\", so nothing was called. There is listTasks",
            lists,
        ),
        (
            &[file, "list-tasks"],
            "ob tasks.obi.json list-tasks: missing --status. --input gives an input without this check",
            "ob tasks.obi.json list-tasks --help shows its options",
        ),
        (
            &[file, "list-tasks", "--status", "open", "--timeout", "5s"],
            "ob tasks.obi.json list-tasks: this command has no option \"--timeout\"",
            "ob's own options go first: ob --timeout ... tasks.obi.json",
        ),
        (
            &[file, "--timeout", "5s", "list-tasks"],
            "ob tasks.obi.json takes only --exact before the command",
            "ob's own options go first: ob --timeout ... tasks.obi.json",
        ),
    ] {
        work.refuses(args, message, hint);
    }
    let run = work.ends(&["-F", "json", file, "nope"], 2);
    let report: Value = serde_json::from_str(run.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["mayHaveTakenEffect"], false);
}

/// Two operations whose names would be spelled the same have no such command, and
/// each has its exact name.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn an_exact_name_tells_two_operations_apart() {
    let work = Work::new();
    let service = Service::new();
    let mut document = tasks(&service.origin);
    for (operation, path) in [
        ("getTask", "/open"),
        ("GetTask", "/other"),
        ("validate", "/other"),
    ] {
        document["operations"][operation] = json!({});
        document["bindings"][format!("{operation}.http")] = json!({
            "operation": operation, "source": "api", "data": {"path": path, "method": "get"}
        });
    }
    work.file("tasks.obi.json", document.to_string());
    let run = work.ends(&["tasks.obi.json", "get-task"], 2);
    assert!(
        run.err.contains("getTask") && run.err.contains("GetTask"),
        "{run:?}"
    );
    assert!(service.arrived().is_empty());
    for (words, path) in [
        (&["--exact", "getTask"][..], "/open"),
        (&["--exact", "GetTask"], "/other"),
        // The operation of that name, and no command of ob.
        (&["validate"], "/other"),
    ] {
        let run = work.ends(&[&["tasks.obi.json"], words].concat(), 0);
        assert_eq!(run.out, format!("[\"{path}\",\"\"]\n"), "{words:?}");
    }
}

/// What is wrong with a file is what `ob invoke` says of it, whatever is asked of
/// the file.
#[test]
fn a_file_that_is_no_usable_document_calls_nothing() {
    let work = Work::new();
    let whole = tasks(NOWHERE).to_string();
    fs::create_dir(work.path("folder.d")).unwrap();
    work.file("half.obi.json", &whole[..whole.len() / 2]);
    work.file("empty.obi.json", "");
    work.file("package.json", r#"{"name": "app", "version": "1.0.0"}"#);
    work.file("list.json", "[1]");
    work.file("notes.txt", "- buy milk\n");
    let wrong = whole.replace("\"source\":\"api\"", "\"source\":\"gone\"");
    work.file("wrong.obi.json", wrong);
    let later = whole.replacen("0.2.0", "9.0.0", 1);
    work.file("later.obi.json", later);
    for (file, code) in [
        ("missing.obi.json", 2),
        ("no/such/folder", 2),
        ("folder.d", 2),
        ("./folder.d/", 2),
        ("half.obi.json", 3),
        ("empty.obi.json", 3),
        ("package.json", 3),
        ("list.json", 3),
        ("notes.txt", 3),
        ("wrong.obi.json", 3),
        ("later.obi.json", 3),
        ("ftp://a.test/tasks.obi.json", 2),
    ] {
        let by_invoke = work.run(&["invoke", file, "list-tasks"]);
        assert_eq!(by_invoke.code, Some(code), "{by_invoke:?}");
        for after in [
            &["list-tasks"][..],
            &["list-tasks", "--status", "open"],
            &["list-tasks", "--help"],
            &["--help"],
            &[],
        ] {
            let args = [&[file], after].concat();
            assert_eq!(work.run(&args), by_invoke, "{args:?}");
        }
        assert_eq!(work.run(&["help", file]), by_invoke, "{file}");
        let json = |start: &[&str]| work.run(&[start, &[file, "list-tasks"]].concat());
        assert_eq!(json(&["-Fjson"]), json(&["invoke", "-Fjson"]), "{file}");
    }
}

/// Neither standard input nor an old registration name selects a document.
#[test]
fn what_is_no_file_and_no_address_is_not_read() {
    let work = Work::new();
    work.file("tasks.obi.json", tasks(NOWHERE).to_string());
    for word in ["-", "interface:none"] {
        let run = work.ends(&[word, "show"], 2);
        assert!(!run.err.contains("is a pipe"), "{run:?}");
    }
}

/// An address is used as a file is. The document is fetched once for each command
/// line, as `ob invoke` does, and the services get the same requests.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_command_of_an_address_is_the_call_it_stands_for() {
    let work = Work::new();
    let service = Service::new();
    service.gives(&tasks(&service.origin).to_string());
    let whole = format!("{}/tasks.obi.json", service.origin);
    let secret = format!("{whole}?token=SECRET");
    let key = json!({"credentials": {(&service.origin): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    let upper = service.origin.replace("http", "HTTP");
    for (address, path) in [
        (service.origin.as_str(), "/.well-known/openbindings"),
        (
            format!("{}/", service.origin).as_str(),
            "/.well-known/openbindings",
        ),
        (upper.as_str(), "/.well-known/openbindings"),
        (whole.as_str(), "/tasks.obi.json"),
        (secret.as_str(), "/tasks.obi.json?token=SECRET"),
    ] {
        let fetch = format!("GET {path} HTTP/1.1");
        let open = r#"{"status":"open","limit":5}"#;
        for (options, after, call, code, count) in [
            (
                &[][..],
                &["list-tasks", "--status", "open", "--limit", "5"][..],
                &["listTasks", "--input", open][..],
                0,
                2,
            ),
            (&["--timeout", "9s"], &["show"], &["show"], 0, 2),
            (&["-Fjson"], &["broken"], &["broken"], 1, 2),
            (&["--no-input"], &["secret"], &["secret"], 3, 1),
            (&["--context", "@key.json"], &["secret"], &["secret"], 0, 2),
            // These are refused before anything is fetched.
            (&["--native"], &["show"], &["show"], 2, 0),
            (&["--timeout", "nope"], &["show"], &["show"], 2, 0),
            (&["--timeout=0s"], &["show"], &["show"], 2, 0),
            (&["--timeout", "-1s"], &["show"], &["show"], 2, 0),
            (&["--format", "bogus"], &["show"], &["show"], 2, 0),
        ] {
            let by_invoke = work.ends(&[&["invoke"], options, &[address], call].concat(), code);
            let requests = service.arrived();
            let by_address = work.run(&[options, &[address], after].concat());
            assert_eq!(by_address, by_invoke, "{address} {after:?}");
            assert_eq!(service.arrived(), requests, "{address} {after:?}");
            assert_eq!(requests.len(), count, "{requests:?}");
            let mut first = requests.iter().take(1);
            assert!(first.all(|it| it.starts_with(&fetch)), "{requests:?}");
        }
        for args in [
            &[address][..],
            &[address, "--help"],
            &["help", address],
            &[address, "list-tasks", "--help"],
            &["help", address, "list-tasks"],
        ] {
            let page = work.ends(args, 0);
            let start = match args.contains(&"list-tasks") {
                true => "List the tasks.\n\nUsage: ob [ob's options] ".to_owned(),
                false => format!(
                    "The interface at {}, which calls itself \"Tasks\"\n\nUsage: ob [ob's options] ",
                    address.split('?').next().unwrap()
                ),
            };
            assert!(page.out.starts_with(&start), "{page:?}");
            assert!(!page.out.contains("SECRET") && page.err.is_empty());
            let requests = service.arrived();
            assert_eq!(requests.len(), 1, "{requests:?}");
            assert!(requests[0].starts_with(&fetch), "{requests:?}");
        }
        let run = work.ends(&[address, "list-tasks"], 2);
        assert!(run.err.contains("missing --status") && !run.err.contains("SECRET"));
        let run = work.ends(&[address, "validate"], 2);
        let typed = if address == secret {
            "'<url>'"
        } else {
            address
        };
        let hint =
            format!("hint: validate is a command of ob, which goes first: ob validate {typed}\n");
        assert!(run.err.ends_with(&hint), "{run:?}");
        assert_eq!(service.arrived().len(), 2);
    }
    // Nothing is saved.
    assert!(!work.path("config").exists());
}

/// A sign-in that is stored for an address is used only for the document that it
/// was given for. Each command fetches the address anew.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_command_of_an_address_uses_the_sign_in_of_that_address() {
    let work = Work::new();
    let service = Service::new();
    let text = tasks(&service.origin).to_string();
    service.gives(&text);
    let key = json!({"credentials": {(&service.origin): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    let address = &*service.origin;
    work.ends(&["context", "set", address, "api", "@key.json"], 0);
    service.arrived();
    let both = |code| {
        let by_invoke = work.ends(&["invoke", "--no-input", address, "secret"], code);
        let requests = service.arrived();
        let by_address = work.run(&["--no-input", address, "secret"]);
        assert_eq!(
            (by_address, service.arrived()),
            (by_invoke, requests.clone())
        );
        requests
    };
    let requests = both(0);
    assert!(requests[1].contains("k-1"), "{requests:?}");
    let moved = text.replace("\"version\":\"1\"", "\"version\":\"2\"");
    assert_ne!(moved, text);
    service.gives(&moved);
    assert_eq!(both(3).len(), 1);
    // The same document at another address has none.
    service.gives(&text);
    let other = format!("{address}/tasks.obi.json");
    work.ends(&["--no-input", &other, "secret"], 3);
}

/// What is wrong with an address is what `ob invoke` says of it. So is what a
/// redirect to another service gives.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn an_address_that_gives_no_usable_document_calls_nothing() {
    let work = Work::new();
    let service = Service::new();
    let address = |path: &str| format!("{}{path}", service.origin);
    // Takes the connection and never answers.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let silent = format!("http://{}", listener.local_addr().unwrap());
    let same = |options: &[&str], address: &str, code| {
        let by_invoke = work.ends(&[&["invoke"], options, &[address, "show"]].concat(), code);
        let requests = service.arrived();
        for after in [&["show"][..], &["show", "--help"], &["--help"], &[]] {
            let args = [options, &[address], after].concat();
            assert_eq!(work.run(&args), by_invoke, "{args:?}");
            assert_eq!(service.arrived(), requests, "{args:?}");
        }
        by_invoke
    };
    for options in [&[][..], &["-Fjson"]] {
        // An origin that publishes nothing is an answer.
        same(options, &service.origin, 1);
        same(options, &address("/none.obi.json"), 2);
        same(options, &address("/broken"), 2);
        same(options, &address("/open"), 3);
        same(options, NOWHERE, 2);
        same(options, "https://user:pw@a.test/tasks.obi.json", 2);
        same(options, "https://", 2);
        let limited = [&["--timeout", "300ms"], options].concat();
        let late = same(&limited, &silent, 2);
        assert!(
            late.err.contains("the --timeout deadline passed"),
            "{late:?}"
        );
        let late = same(&limited, &format!("{silent}/tasks.obi.json"), 2);
        assert!(
            late.err.contains("the --timeout deadline passed"),
            "{late:?}"
        );
    }
    let other = Service::new();
    other.gives(&tasks(&other.origin).to_string());
    *service.moved.lock().unwrap() = Some(format!("{}/tasks.obi.json", other.origin));
    let moved = address("/moved");
    let by_invoke = work.ends(&["invoke", &moved, "show"], 0);
    let requests = (service.arrived(), other.arrived());
    assert!(by_invoke.err.starts_with("warning: "), "{by_invoke:?}");
    assert_eq!(work.run(&[&moved, "show"]), by_invoke);
    assert_eq!((service.arrived(), other.arrived()), requests);
    // Whoever reads the help hears of it too.
    let page = work.ends(&[&moved], 0);
    let warning = by_invoke.err.lines().next().unwrap();
    assert!(page.err.starts_with(warning), "{page:?}");
    assert_eq!((service.arrived().len(), other.arrived().len()), (1, 1));
}

/// A pipe is refused before anyone opens it: nobody writes to this one, so to open
/// it would wait for ever.
#[cfg(unix)]
#[test]
fn a_pipe_or_a_device_is_not_opened() {
    let work = Work::new();
    let made = Command::new("mkfifo").arg(work.path("pipe.obi")).status();
    assert!(made.unwrap().success());
    for file in ["pipe.obi", "/dev/null", "/dev/stdin"] {
        for after in [&["show"][..], &["--help"], &[]] {
            let run = work.ends(&[&[file], after].concat(), 2);
            let expected = format!(
                "error: cannot read {file}: it is a pipe or a device, and no file (ERR_DOCUMENT_UNREADABLE)\nhint: save the document to a file, or give the pipe to ob invoke\n"
            );
            assert!(run.err.starts_with(&expected), "{run:?}");
        }
    }
    let asked = work.ends(&["ob-complete", "--last=", "pipe.obi"], 0);
    assert_eq!((&*asked.out, &*asked.err), ("", ""));
}

/// Only a dot or a slash makes a word a file, so a file never takes the place of a
/// command.
#[test]
fn a_file_hides_no_command() {
    let work = Work::new();
    let text = tasks(NOWHERE).to_string();
    for name in ["validate", "tasks", "help"] {
        work.file(name, &text);
    }
    let run = work.ends(&["validate"], 2);
    assert!(run.err.contains("<obi>"), "{run:?}");
    let run = work.ends(&["tasks", "show"], 2);
    assert!(run.err.contains("ob has no tasks command"), "{run:?}");
    assert!(work.ends(&["help"], 0).out.starts_with("ob works with"));
    for file in ["./validate", "./tasks", "./help"] {
        let page = work.ends(&[file], 0).out;
        assert!(page.contains("\n  list-tasks, all-tasks "), "{page}");
    }
}

/// With --native, `ob invoke` can call a document that has no commands here. The
/// words after a command would be lost, so ob does not call then.
#[test]
fn no_word_after_a_command_is_lost_with_native() {
    let work = Work::new();
    let mut document = tasks(NOWHERE);
    document["operations"]["listTasks"] = json!({"$ref": "https://a.test/more#/op"});
    work.file("tasks.obi.json", document.to_string());
    for after in [
        &["listTasks", "--status", "open"][..],
        &["listTasks", "--help"],
        &["--help"],
        &[],
    ] {
        let run = work.ends(&[&["--native", "tasks.obi.json"], after].concat(), 2);
        assert!(
            run.err
                .contains("\nhint: ob invoke --native tasks.obi.json <operation> --input <value> "),
            "{run:?}"
        );
    }
    // With nothing to call there is nothing to lose, and ob says what is wrong.
    let by_invoke = work.ends(&["invoke", "--native", "none.obi.json", "listTasks"], 2);
    let by_file = work.run(&["--native", "none.obi.json", "listTasks", "--status", "open"]);
    assert_eq!(by_file, by_invoke);
    let by_invoke = work.run(&["invoke", "--native", "tasks.obi.json", "listTasks"]);
    let by_file = work.run(&["--native", "tasks.obi.json", "listTasks"]);
    assert_eq!(by_file, by_invoke);
}

/// An edit counts at the next call, and a call goes on with what it read: here a
/// graph whose file is changed, and then taken away, during its first step.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_call_ends_with_the_document_that_it_began_with() {
    let work = Work::new();
    let service = Service::new();
    let mut document = tasks(&service.origin);
    document["sources"]["graphs"] = json!({"kind": "local.operation-graph.r1"});
    for binding in ["show.http", "listTasks.http"] {
        document["bindings"][binding]["data"]["input"] = json!({});
    }
    document["operations"]["listTasks"]["input"] = json!({});
    document["operations"]["both"] = json!({});
    document["bindings"]["both.graph"] = json!({
        "operation": "both", "source": "graphs",
        "data": {"nodes": {"first": {"operation": "show"}, "last": {"operation": "listTasks"}},
            "edges": [["$input", "first"], ["first", "last"], ["last", "$output"]]}
    });
    let text = document.to_string();
    let edited = text.replace("\"path\":\"/open\"", "\"path\":\"/broken\"");
    assert_ne!(edited, text);
    let paths = || -> Vec<_> {
        let lines = service.arrived().into_iter();
        lines
            .map(|line| line.split(' ').nth(1).unwrap().to_owned())
            .collect()
    };
    let file = work.path("tasks.obi.json");
    for gone in [false, true] {
        work.file("tasks.obi.json", &text);
        let (file, edited) = (file.clone(), edited.clone());
        *service.before.lock().unwrap() = Some(Box::new(move || match gone {
            true => fs::remove_file(file).unwrap(),
            false => fs::write(file, edited).unwrap(),
        }));
        work.ends(&["tasks.obi.json", "both"], 0);
        assert_eq!(paths(), ["/other", "/open"]);
        work.ends(&["tasks.obi.json", "both"], if gone { 2 } else { 1 });
        let next: &[&str] = if gone { &[] } else { &["/other", "/broken"] };
        assert_eq!(paths(), next);
    }
    // Help and Tab have the new words at once too.
    work.file("tasks.obi.json", text.replace("listTasks", "findTasks"));
    let page = work.ends(&["tasks.obi.json"], 0).out;
    assert!(page.contains("\n  find-tasks, all-tasks "), "{page}");
    let tab = work.ends(&["ob-complete", "--last=fi", "tasks.obi.json"], 0);
    assert_eq!(tab.out, "find-tasks\tList the tasks.\n");
}

/// Two shortcuts and the path itself, from another folder: the same request, output,
/// status and stored sign-in. Without the shortcut, all of that is as it was.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_shortcut_is_the_path_it_stands_for() {
    let work = Work::new();
    let service = Service::new();
    fs::create_dir(work.path("api")).unwrap();
    work.file("api/tasks", tasks(&service.origin).to_string());
    let whole = work.path("api").join("tasks").to_str().unwrap().to_owned();
    let key = json!({"credentials": {(&service.origin): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    work.ends(&["shortcut", "add", "tasks", "api/tasks"], 0);
    let added = work.ob(&["shortcut", "add", "again", "../api/./tasks"]);
    let added = { added }.current_dir(work.path("api")).output().unwrap();
    assert!(added.status.success(), "{added:?}");
    assert!(service.arrived().is_empty(), "to add one calls nothing");
    // By the path, for all three.
    work.ends(&["context", "set", "api/tasks", "api", "@key.json"], 0);
    let elsewhere = tempfile::tempdir().unwrap();
    let from_there = |args: &[&str]| {
        let mut ob = work.ob(args);
        Run::of(ob.current_dir(elsewhere.path()).output().unwrap())
    };
    let none: &[&str] = &[];
    let mut sent = 0;
    for (options, words, code) in [
        (none, &["list-tasks", "--status", "open"][..], 0),
        (&["--frames"], &["--exact", "listTasks", "--input", "{}"], 0),
        (&["-Fjson"], &["broken"], 1),
        (&["--no-input"], &["secret"], 0),
        (&["--preflight"], &["secret"], 0),
        (none, &["elsewhere"], 2),
    ] {
        let by_path = from_there(&[options, &[&whole], words].concat());
        assert_eq!(by_path.code, Some(code), "{words:?}: {by_path:?}");
        let requests = service.arrived();
        for word in ["tasks", "again"] {
            let by_word = from_there(&[options, &[word], words].concat());
            assert_eq!(by_word, by_path, "{word} {words:?}");
            assert_eq!(service.arrived(), requests, "{word} {words:?}");
        }
        sent += requests.len();
    }
    assert!(sent >= 4, "{sent}");
    // The help is that of the file, with the word where the path was.
    for after in [none, &["list-tasks", "--help"], &["show", "-h"]] {
        let by_path = from_there(&[&[&*whole], after].concat());
        assert_eq!(by_path.code, Some(0), "{by_path:?}");
        let shown = by_path.out.replace(
            &format!("[ob's options] {}", typed(&whole)),
            "[ob's options] tasks",
        );
        let shown = shown.replace(&format!("'ob {} <", typed(&whole)), "'ob tasks <");
        assert_eq!(from_there(&[&["tasks"], after].concat()).out, shown);
    }
    let help = from_there(&["help", "tasks", "list-tasks"]);
    assert_eq!(help, from_there(&["tasks", "list-tasks", "--help"]));
    assert!(service.arrived().is_empty());
    let run = from_there(&["tasks", "validate"]);
    assert!(
        run.err.contains("ob tasks: there is no command")
            && run.err.contains(&format!("ob validate {}", typed(&whole))),
        "{run:?}"
    );

    work.ends(&["shortcut", "remove", "tasks"], 0);
    let unknown = from_there(&["tasks", "secret"]);
    assert_eq!(unknown.code, Some(2));
    assert!(service.arrived().is_empty());
    for first in ["again", &whole] {
        assert_eq!(from_there(&["--no-input", first, "secret"]).code, Some(0));
        assert_eq!(service.arrived().len(), 1);
    }
}
/// A path as a person types it here.
fn typed(path: &str) -> String {
    match path.contains(|c: char| !c.is_ascii_alphanumeric() && !"/\\.:_-~".contains(c)) {
        true => format!("'{path}'"),
        false => path.to_owned(),
    }
}

/// An address is fetched afresh for each command line, by its shortcut too.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_shortcut_is_the_address_it_stands_for() {
    let work = Work::new();
    let service = Service::new();
    let text = tasks(&service.origin).to_string();
    service.gives(&text);
    let origin = service.origin.as_str();
    let whole = format!("{origin}/tasks.obi.json?sign=s3cret");
    for (word, address, shown) in [
        ("service", origin, origin.to_owned()),
        ("document", &whole, format!("{origin}/tasks.obi.json")),
    ] {
        let run = work.ends(&["shortcut", "add", word, address], 0);
        let said = format!("added shortcut {word} for {shown}: Tasks, 5 operations\n");
        assert_eq!((&*run.err, &*run.out), (&*said, ""));
        assert_eq!(service.arrived().len(), 1, "one look, and no call");
        for words in [
            &["list-tasks", "--status", "open"][..],
            &["broken"],
            &["nope"],
        ] {
            let by_address = work.run(&[&[address], words].concat());
            let requests = service.arrived();
            assert!(!requests.is_empty());
            let by_word = work.run(&[&[word], words].concat());
            assert_eq!(
                (by_word.code, by_word.out),
                (by_address.code, by_address.out)
            );
            assert_eq!(service.arrived(), requests, "{word} {words:?}");
        }
    }
    // The list contacts nothing and shows no secret.
    for args in [&["list"][..], &["list", "-F", "json"]] {
        let run = work.ends(args, 0);
        assert!(
            run.out.contains(origin) && !run.out.contains("s3cret"),
            "{run:?}"
        );
    }
    let listed = work.ends(&["list"], 0).out;
    assert!(
        listed.contains("service    (not looked at)                ") && !listed.contains("Tasks"),
        "{listed}"
    );
    assert!(service.arrived().is_empty());
    // A change by the publisher counts at the next use.
    let mut changed = tasks(&service.origin);
    changed["operations"]["added"] = json!({});
    service.gives(&changed.to_string());
    assert!(work.ends(&["service"], 0).out.contains("\n  added "));
}

/// What an address says for certain is refused, and what it may say another time is not.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_shortcut_to_an_address_that_gives_no_interface_says_so() {
    let work = Work::new();
    let service = Service::new();
    let origin = service.origin.as_str();
    for (body, path, code, says) in [
        (None, "", 1, "no OBI is published"),
        (None, "/none.obi.json", 2, "none.obi.json does not exist"),
        (Some("{}"), "", 3, "non-conformant"),
        (Some(r#"{"openbindings":"0.9.0"}"#), "", 3, "0.9.0"),
    ] {
        *service.document.lock().unwrap() = body.map(str::to_owned);
        let run = work.ends(&["shortcut", "add", "x", &format!("{origin}{path}")], code);
        assert!(
            run.err.starts_with("error: ") && run.err.contains(says),
            "{run:?}"
        );
        assert!(!work.path("config/shortcuts/shortcuts.json").exists());
    }
    let run = work.ends(
        &["shortcut", "add", "later", &format!("{origin}/broken")],
        0,
    );
    assert!(
        run.err.contains("added shortcut later for ")
            && run.err.contains("warning: ob could not look at it")
            && run.err.contains("500"),
        "{run:?}"
    );
}

/// The other commands with the word: the address is read afresh, and ob get saves it.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_word_is_its_address_in_every_command() {
    let work = Work::new();
    let service = Service::new();
    let text = tasks(&service.origin).to_string();
    service.gives(&text);
    let address = format!("{}/tasks.obi.json", service.origin);
    work.ends(&["shortcut", "add", "far", &address], 0);
    work.file(
        "contract.json",
        r#"{"openbindings":"0.2.0","name":"C","operations":{"show":{}}}"#,
    );
    service.arrived();
    for (args, code) in [
        (&["show", "far"][..], 0),
        (&["show", "far", "-F", "json"], 0),
        (&["validate", "far"], 0),
        (&["compat", "far", "contract.json"], 0),
        (&["invoke", "far", "show"], 0),
        (&["invoke", "far", "secret", "--context", "@key.json"], 0),
        (&["get", "far", "-"], 0),
        (
            &[
                "merge",
                "contract.json",
                "far",
                "--dry-run",
                "--attach",
                "show.http",
            ],
            0,
        ),
        (&["fmt", "far"], 2),
    ] {
        let key = json!({"credentials": {(&service.origin): {"key": "k-1"}}});
        work.file("key.json", key.to_string());
        let by = |first: &str| -> (Run, Vec<String>) {
            let words: Vec<_> = (args.iter())
                .map(|word| if *word == "far" { first } else { word })
                .collect();
            let run = work.ends(&words, code);
            (run, service.arrived())
        };
        let by_address = by(&address);
        assert_eq!(by("far"), by_address, "{args:?}");
        assert_eq!(by_address.1.is_empty(), args[0] == "fmt", "{args:?}");
    }
    work.ends(&["get", "far"], 0);
    let saved = fs::read_to_string(work.path("tasks.obi.json")).unwrap();
    assert_eq!(saved, text);
    assert!(
        work.ends(&["list"], 0)
            .out
            .contains("\n  tasks.obi.json   Tasks   5\n")
    );
}

/// Whoever types a word sees no secret of the address in what ob says: a command to
/// copy has the word. The commands here reach every place that names the document.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_word_shows_no_secret_of_its_address() {
    let work = Work::new();
    let service = Service::new();
    let mut whole = tasks(&service.origin);
    whole["operations"]["flow"] = json!({});
    whole["operations"]["unbound"] = json!({});
    whole["sources"]["graphs"] = json!({"kind": "local.operation-graph.r1"});
    whole["bindings"]["flow.graph"] = json!({"operation": "flow", "source": "graphs", "data": {
        "nodes": {"one": {"operation": "secret"}}, "edges": [["$input", "one"], ["one", "$output"]]
    }});
    let (mut broken, mut outside, mut later) = (whole.clone(), whole.clone(), whole.clone());
    broken["bindings"]["nope"] = json!({"operation": "nope", "source": "api"});
    outside["operations"]["show"]["input"] = json!({"$ref": format!("{NOWHERE}/schema.json")});
    later["openbindings"] = json!("0.9.0");
    let description = whole["sources"]["api"]["data"]["document"].clone();

    service.gives(&whole.to_string());
    let address = format!("{}/tasks.obi.json?a=1&token=s3cret", service.origin);
    work.ends(&["shortcut", "add", "far", &address], 0);
    work.file(
        "c.json",
        r#"{"openbindings":"0.2.0","name":"C","operations":{"missing":{},"other":{}}}"#,
    );
    for (file, key) in [("key.json", "k-1"), ("wrong.json", "no")] {
        let key = json!({"credentials": {(&service.origin): {"key": key}}});
        work.file(file, key.to_string());
    }
    // Every line that could be copied, by what it says.
    let look = |args: &[&str]| -> String {
        let run = work.run(args);
        let said = run.out + &run.err;
        assert!(!said.contains("s3cret"), "{args:?}: {said}");
        // Nor is there a way round it that has lost its place.
        assert!(!said.contains("'<url>' "), "{args:?}: {said}");
        said
    };
    let sets = "ob context set far api -";
    for (args, says) in [
        (&["far", "secret"][..], sets),
        (&["--preflight", "far", "secret"], sets),
        (&["invoke", "far", "secret", "--no-input"], sets),
        (&["invoke", "far", "secret", "--preflight"], sets),
        (&["far", "flow"], sets),
        (&["invoke", "far", "flow", "--preflight"], sets),
        (
            &["compat", "c.json", "far"],
            "ob merge c.json far --operation ",
        ),
        (&["compat", "far", "c.json"], ""),
        (&["compat", "far", "far"], ""),
        (&["merge", "c.json", "far", "--operation", "nope"], ""),
        (&["invoke", "far"], "ob invoke far "),
        (&["invoke", "far", "nope"], ""),
        (&["invoke", "far", "elsewhere"], ""),
        (&["invoke", "far", "unbound"], ""),
        (&["far", "broken"], ""),
        (&["far"], ""),
        (&["far", "show"], ""),
        (&["far", "validate"], "ob validate far"),
        (&["--native", "far", "nope", "--x"], ""),
        (&["show", "far", "nope"], ""),
        (&["validate", "far"], ""),
        (&["validate", "far", "--kinds"], ""),
        (&["context", "set", "far", "nope", "@key.json"], ""),
        (&["source", "add", "c.json", "s", "--from", "far"], ""),
        (&["provider", "add", "far", "--job", "pull"], ""),
        (&["get", "far", "-"], ""),
        (&["list"], ""),
    ] {
        let said = look(args);
        assert!(said.contains(says), "{args:?}: {said}");
        // The options of ob go before a word that goes first.
        let json = match args[0] {
            "far" | "--preflight" | "--native" => [&["-F", "json"], args].concat(),
            _ => [args, &["-F", "json"]].concat(),
        };
        let said = look(&json);
        if says.starts_with("ob merge") {
            assert!(said.contains(says) && said.contains("\"far\""), "{said}");
        }
    }
    // What the hint says works as it is.
    let set = work.ob(&["context", "set", "far", "api", "@wrong.json"]);
    assert!({ set }.status().unwrap().success());
    look(&["far", "secret"]);
    for args in [
        &["context", "list", "far"][..],
        &["context", "list", "far", "-F", "json"],
        &["context", "list", "far", "nope"],
        &["context", "set", "far", "api", "@key.json"],
    ] {
        look(args);
    }
    assert_eq!(work.ends(&["far", "secret"], 0).out, "\"told\"\n");
    assert!(look(&["context", "remove", "far", "api"]).contains("removed"));
    for (document, says) in [
        (&broken, "ob validate far"),
        (&outside, "ob show far -F json | ob bundle - "),
        (&later, ""),
        (&description, ""),
    ] {
        service.gives(&document.to_string());
        let mut all = String::new();
        for args in [
            &["far", "secret"][..],
            &["show", "far"],
            &["show", "far", "-F", "json"],
            &["validate", "far"],
            &["validate", "far", "-F", "json"],
            &["compat", "c.json", "far"],
            &["merge", "c.json", "far", "--dry-run"],
            &["context", "set", "far", "api", "@key.json"],
        ] {
            all += &look(args);
        }
        assert!(all.contains(says), "{all}");
    }
    // Where a file has the word, a command with the word would read the file.
    service.gives(&whole.to_string());
    work.ends(&["context", "remove", "far", "api"], 0);
    work.file("far", "{}");
    let said = work.run(&["far", "secret"]).err;
    assert!(
        said.contains("ob context set '<url>' api -") && !said.contains("s3cret"),
        "{said}"
    );
}

/// A sign-in that was stored for the path is found by the word, and the other way
/// round.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_word_has_the_sign_in_of_its_file_in_ob_invoke() {
    let work = Work::new();
    let service = Service::new();
    work.file("tasks.obi.json", tasks(&service.origin).to_string());
    let key = json!({"credentials": {(&service.origin): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    work.ends(&["shortcut", "add", "tasks", "tasks.obi.json"], 0);
    work.ends(&["context", "set", "tasks", "api", "@key.json"], 0);
    let list = work.ends(&["context", "list", "tasks.obi.json"], 0);
    assert!(list.out.contains("api"), "{list:?}");
    for file in ["tasks", "tasks.obi.json"] {
        work.ends(&["invoke", file, "secret", "--no-input"], 0);
        assert!(service.arrived()[0].contains("k-1"));
    }
    work.ends(&["context", "remove", "tasks.obi.json", "api"], 0);
    work.ends(&["invoke", "tasks", "secret", "--no-input"], 3);
}
