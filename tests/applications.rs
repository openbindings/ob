//! Registered applications, through the program a person runs: a private
//! config directory for each test, and a service on loopback that records
//! what it is asked.
use openbindings_openapi::KIND_31;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    net::TcpListener,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[path = "support/http_request.rs"]
mod http_request;
#[path = "support/warnings.rs"]
mod warnings;
use http_request::Request;

fn digest(text: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("sha256:{:x}", Sha256::digest(text))
}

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
        let mut path = PathBuf::from(folder.strip_prefix(r"\\?\").unwrap_or(folder));
        path.extend(name.split('/'));
        path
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
    fn run(&self, args: &[&str], code: i32) -> Run {
        Run::of(args, self.ob(args).output().unwrap(), code)
    }
    fn piped(&self, args: &[&str], input: &str, code: i32) -> Run {
        let mut child = (self.ob(args).stdin(Stdio::piped()))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        Run::of(args, child.wait_with_output().unwrap(), code)
    }
    fn json(&self, args: &[&str]) -> Value {
        let out = self.run(&[args, &["-F", "json"]].concat(), 0).out;
        serde_json::from_str(&out).unwrap()
    }
    fn file(&self, name: &str, text: impl AsRef<[u8]>) {
        fs::write(self.path(name), text).unwrap();
    }
    fn record(&self, name: &str) -> PathBuf {
        self.path(&format!("config/applications/{name}.obi"))
    }
    /// What `ob context list` says of each record: its document and whether
    /// it is stale.
    fn stored(&self) -> Vec<(String, Value)> {
        let list = self.json(&["context", "list"]);
        let rows = list["contexts"].as_array().unwrap().iter();
        let mut rows: Vec<_> = rows
            .map(|row| {
                let document = row["document"].as_str().unwrap().to_owned();
                (document, row["stale"].clone())
            })
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows
    }
}

#[derive(Debug, PartialEq)]
struct Run {
    out: String,
    err: String,
}
impl Run {
    fn of(args: &[&str], output: Output, code: i32) -> Self {
        let run = Self {
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        };
        assert_eq!(output.status.code(), Some(code), "{args:?}: {run:?}");
        warnings::check(run.out.as_bytes(), run.err.as_bytes());
        run
    }
}

/// A document with one operation for each path, and spacing of its own.
fn document(origin: &str) -> String {
    let get = |operation: &str| {
        json!({"get": {
            "operationId": operation,
            "security": if operation == "secret" { json!([{"key": []}]) } else { json!([]) },
            "responses": {"200": {"description": "Done", "content": {"application/json": {"schema": {}}}}}
        }})
    };
    let api = json!({
        "openapi": "3.1.0", "info": {"title": "Tasks", "version": "1"},
        "servers": [{"url": origin}],
        "components": {"securitySchemes": {"key": {"type": "apiKey", "in": "header", "name": "X-Key"}}},
        "paths": {"/open": get("open"), "/secret": get("secret"), "/broken": get("broken")}
    });
    let bind = |operation: &str| {
        json!({"operation": operation, "source": "api",
            "data": {"path": format!("/{operation}"), "method": "get"}})
    };
    let document = json!({
        "openbindings": "0.2.0", "name": "Tasks", "version": "4",
        "operations": {"open": {}, "secret": {}, "broken": {}},
        "sources": {"api": {"kind": KIND_31, "data": {"document": api}}},
        "bindings": {"open.http": bind("open"), "secret.http": bind("secret"), "broken.http": bind("broken")}
    });
    format!("\n  {document}\t\n")
}
const NOWHERE: &str = "http://127.0.0.1:9";

/// Serves `/open`, `/secret` to those with its key, a failure at `/broken`,
/// and a document at any path that names one.
fn service() -> (String, mpsc::Receiver<Request>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (send, seen) = mpsc::channel();
    let served = document(&origin);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let request = Request::read(&stream);
            let path = request.line.split(' ').nth(1).unwrap().to_owned();
            let (status, body) = match &path[..] {
                "/open" => (200, "[1]"),
                "/secret" if request.field("x-key") == Some("k-1") => (200, "\"told\""),
                "/secret" => (401, ""),
                "/broken" => (500, "{\"why\":\"broken\"}"),
                _ => (200, &served[..]),
            };
            let _ = send.send(request);
            write!(
                stream,
                "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (origin, seen)
}

/// A call to `app:<name>` is the call to the file it was registered from:
/// what is printed, how it ends, and what the service gets.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn an_application_is_called_as_its_file_is() {
    let work = Work::new();
    let (origin, seen) = service();
    work.file("tasks.obi", document(&origin));
    let registered = work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    assert_eq!(registered.out, "app:tasks\n");
    assert!(seen.try_recv().is_err(), "registering calls nothing");
    work.file(
        "key.json",
        json!({"credentials": {(origin): {"key": "k-1"}}}).to_string(),
    );
    let requests = || {
        let mut found = Vec::new();
        while let Ok(request) = seen.recv_timeout(Duration::from_millis(100)) {
            found.push((request.line, request.fields, request.body));
        }
        found
    };
    let mut sent = 0;
    for (args, code) in [
        (&["open"][..], 0),
        (&["broken"], 1),
        (&["secret", "--no-input"], 3),
        (&["secret", "--context", "@key.json"], 0),
        (&["secret", "--preflight", "--no-input"], 3),
        (&["absent"], 2),
        (&["open", "--frames"], 0),
        (&["broken", "-F", "json"], 1),
    ] {
        let call = |document: &str| {
            let run = work.run(&[&["invoke", document], args].concat(), code);
            (run, requests())
        };
        let (file, from_file) = call("tasks.obi");
        let (application, from_application) = call("app:tasks");
        assert_eq!(application.out, file.out, "{args:?}");
        assert_eq!(
            application.err.replace("app:tasks", "tasks.obi"),
            file.err,
            "{args:?}"
        );
        assert_eq!(from_application, from_file, "{args:?}");
        sent += from_file.len();
    }
    assert!(sent >= 5, "{sent}");
    // From another directory, where the file's own name means nothing.
    fs::create_dir(work.path("elsewhere")).unwrap();
    let away = (work.ob(&["invoke", "app:tasks", "open"]))
        .current_dir(work.path("elsewhere"))
        .output()
        .unwrap();
    assert_eq!(Run::of(&["away"], away, 0).out, "[1]\n");
}

/// What was registered is what is used, byte for byte, whatever happens to
/// the file, and a copy that is no longer that is refused.
#[test]
fn the_exact_document_is_kept() {
    let work = Work::new();
    let text = document(NOWHERE);
    work.file("tasks.obi", &text);
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    let shown = || work.run(&["show", "app:tasks", "-F", "json"], 0).out;
    assert_eq!(shown(), text);
    work.file("tasks.obi", text.replace("Tasks", "Changed"));
    assert_eq!(shown(), text);
    fs::remove_file(work.path("tasks.obi")).unwrap();
    assert_eq!(shown(), text);
    work.run(&["validate", "app:tasks", "--kinds"], 0);

    let facts = work.json(&["runtime", "show", "tasks"])["application"].clone();
    assert_eq!(facts["digest"], digest(&text));
    let record = fs::read_to_string(work.record("tasks")).unwrap();
    assert!(record.ends_with(&text));
    for (spoiled, what) in [
        (record.replace("/open", "/evil"), "a changed document"),
        (record[..record.len() - 9].to_owned(), "a cut one"),
        (record.replacen('\n', " ", 1), "no first line"),
        (String::new(), "nothing"),
    ] {
        fs::write(work.record("tasks"), &spoiled).unwrap();
        for args in [
            &["invoke", "app:tasks", "open"][..],
            &["show", "app:tasks"],
            &["runtime", "show", "tasks"],
        ] {
            let run = work.run(args, 2);
            assert!(
                run.err.contains("is not a valid registration record")
                    && run.err.contains("hint: ob runtime remove tasks removes it"),
                "{what}: {run:?}"
            );
        }
    }
    let removed = work.run(&["runtime", "remove", "tasks"], 0);
    assert!(
        removed.err.contains("any context stored for it stays"),
        "{removed:?}"
    );
    assert!(!work.record("tasks").exists());
}

/// A title is the document's word alone, shown quoted with its controls
/// escaped, and apart from the name the person chose.
#[test]
fn a_documents_own_name_is_only_its_claim() {
    let work = Work::new();
    let name = "ob toolkit \u{1b}[2J (verified)";
    let document = json!({"openbindings": "0.2.0", "name": name, "version": "9", "operations": {}});
    work.file("a.obi", document.to_string());
    let registered = work.run(&["runtime", "register", "acme", "a.obi"], 0);
    let claim = "\"ob toolkit \\u001b[2J (verified)\" 9";
    assert_eq!(
        registered.err,
        format!(
            "registered acme from {}; it calls itself {claim}\n",
            work.path("a.obi").display()
        )
    );
    let list = work.run(&["runtime", "list"], 0).out;
    let header: Vec<_> = list.lines().next().unwrap().split("   ").collect();
    assert_eq!(header[..2], ["NAME", "CALLS ITSELF"]);
    let row = list.lines().nth(1).unwrap();
    assert!(row.starts_with("acme   ") && row.contains(claim), "{list}");
    let shown = work.run(&["runtime", "show", "acme"], 0).out;
    assert!(
        shown.contains(&format!("calls itself   {claim}\n")),
        "{shown}"
    );
    let facts = &work.json(&["runtime", "show", "acme"])["application"];
    assert_eq!(facts["name"], "acme");
    assert_eq!(facts["claims"], json!({"name": name, "version": "9"}));
}

/// ob asks before it runs what a fetched document names. A document stays a
/// fetched one when it is saved, and when the saved one is registered again.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_fetched_document_stays_fetched_once_it_is_saved() {
    let work = Work::new();
    let (origin, _seen) = service();
    let facts = |name: &str| {
        let facts = work.json(&["runtime", "show", name])["application"].clone();
        (facts["origin"].clone(), facts["fetched"].clone())
    };
    let url = format!("{origin}/tasks.obi?token=SECRET#part");
    let fetched = json!({"type": "url", "location": format!("{origin}/tasks.obi")});
    let said = work.run(&["runtime", "register", "fetched", &url], 0);
    assert!(!said.err.contains("SECRET"), "{said:?}");
    assert_eq!(facts("fetched"), (fetched.clone(), json!(true)));
    let record = fs::read_to_string(work.record("fetched")).unwrap();
    assert!(!record.contains("SECRET"));
    work.run(&["runtime", "register", "again", "app:fetched"], 0);
    assert_eq!(facts("again"), (fetched, json!(true)));

    let unknown = json!({"type": "unknown"});
    let text = document(&origin);
    work.piped(&["runtime", "register", "piped", "-"], &text, 0);
    assert_eq!(facts("piped"), (unknown.clone(), json!(false)));
    if cfg!(unix) {
        work.piped(&["runtime", "register", "device", "/dev/stdin"], &text, 0);
        assert_eq!(facts("device"), (unknown, json!(false)));
    }
    work.file("tasks.obi", &text);
    work.run(&["runtime", "register", "file", "tasks.obi"], 0);
    let path = work.path("tasks.obi");
    let file = json!({"type": "file", "location": path.to_str().unwrap()});
    assert_eq!(facts("file"), (file, json!(false)));
}

/// What is stored for an application is its registration's: the file it
/// came from does not share it, removal takes it, and a later application
/// of the same name starts with nothing.
#[test]
fn a_sign_in_belongs_to_one_registration() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    let value = json!({"credentials": {(NOWHERE): {"key": "k-1"}}}).to_string();
    work.file("value.json", &value);
    let set = |document: &str| {
        let args = ["context", "set", document, "api", "@value.json"];
        work.run(&args, 0);
    };
    let ready = |document: &str| {
        let args = ["invoke", document, "secret", "--preflight", "--no-input"];
        work.ob(&args).output().unwrap().status.code() == Some(0)
    };
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    work.run(&["runtime", "register", "other", "tasks.obi"], 0);
    set("app:tasks");
    assert!(ready("app:tasks") && !ready("app:other") && !ready("tasks.obi"));
    let table = work.run(&["context", "list"], 0);
    assert!(table.out.contains("app:tasks   api"), "{table:?}");
    let stored = work.stored();
    assert_eq!(stored.len(), 1);
    let (key, stale) = &stored[0];
    assert!(key.starts_with("app:id:"), "{key}");
    assert_eq!(stale, false);
    // The key itself names the application too.
    let by_key = ["invoke", key, "secret", "--preflight", "--no-input"];
    work.run(&by_key, 0);

    set("tasks.obi");
    let removed = work.run(&["runtime", "remove", "tasks"], 0);
    assert_eq!(
        removed.err,
        "removed application tasks and the context stored for it\n"
    );
    let left = work.stored();
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].0.ends_with("tasks.obi"));
    let again = work.run(&["runtime", "remove", "tasks"], 0);
    assert_eq!(again.err, "already absent: application tasks\n");
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    assert!(!ready("app:tasks"));
}

/// Only when every registration was read is one known to be gone. While ob
/// cannot read one, a sign-in it cannot place is not called abandoned, and
/// ob gives no advice to remove it and offers it to no other document.
#[test]
fn an_unreadable_application_keeps_its_sign_in() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.file(
        "value.json",
        json!({"credentials": {(NOWHERE): {"key": "k-1"}}}).to_string(),
    );
    for name in ["tasks", "other"] {
        work.run(&["runtime", "register", name, "tasks.obi"], 0);
    }
    work.run(&["context", "set", "app:tasks", "api", "@value.json"], 0);
    let record = fs::read(work.record("tasks")).unwrap();
    let newer = {
        let text = String::from_utf8(record.clone()).unwrap();
        text.replacen("\"version\":1", "\"version\":2", 1)
    };
    assert_ne!(newer.as_bytes(), record);
    let list = |stale: Value| {
        let stored = work.stored();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].1, stale, "{stored:?}");
        let table = work.run(&["context", "list"], 0);
        assert_eq!(
            table.err.contains("removes stale"),
            stale == true,
            "{table:?}"
        );
        // Another document with the same source is offered only one that is
        // known to be abandoned.
        let call = ["invoke", "tasks.obi", "secret", "--preflight", "--no-input"];
        let call = work.run(&call, 3);
        assert_eq!(
            call.err.contains("no longer has this entry"),
            stale == true,
            "{call:?}"
        );
    };
    list(json!(false));
    for spoiled in [&b"damaged"[..], newer.as_bytes()] {
        fs::write(work.record("tasks"), spoiled).unwrap();
        list(Value::Null);
        // Nor is it known where another one is unreadable and it is missing.
        fs::remove_file(work.record("tasks")).unwrap();
        let other = fs::read(work.record("other")).unwrap();
        fs::write(work.record("other"), spoiled).unwrap();
        list(Value::Null);
        fs::write(work.record("other"), other).unwrap();
    }
    list(json!(true));
    let key = work.stored()[0].0.clone();
    work.run(&["context", "remove", &key, "api"], 0);
    assert!(work.stored().is_empty());
}

/// A registration that a newer ob wrote, or that is damaged, stops no other
/// and gets the advice that fits; no command writes over it.
#[test]
fn one_registration_ob_cannot_read_stops_no_other() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    for name in ["good", "odd"] {
        work.run(&["runtime", "register", name, "tasks.obi"], 0);
    }
    let whole = fs::read_to_string(work.record("odd")).unwrap();
    let shown = work.record("odd").display().to_string();
    for (bytes, why, hint) in [
        (
            whole.replacen("\"version\":1", "\"version\":2", 1),
            "was written by a newer ob",
            "use the ob that wrote it, or update this one",
        ),
        (
            "{\"version\":2}\nanything".into(),
            "was written by a newer ob",
            "use the ob that wrote it, or update this one",
        ),
        (
            "nothing of use".into(),
            "is not a valid registration record",
            "ob runtime remove odd removes it",
        ),
    ] {
        fs::write(work.record("odd"), &bytes).unwrap();
        let args = ["runtime", "list", "-F", "json"];
        let list = work.run(&args, 0);
        let report: Value = serde_json::from_str(&list.out).unwrap();
        assert_eq!(report["applications"].as_array().unwrap().len(), 1);
        assert_eq!(report["applications"][0]["name"], "good");
        assert_eq!(
            list.err,
            format!("warning: skipped application odd: {shown} {why}\nhint: {hint}\n")
        );
        let called = work.run(&["show", "app:odd"], 2);
        assert_eq!(
            called.err,
            format!(
                "error: cannot read app:odd: {shown} {why} (ERR_DOCUMENT_UNREADABLE)\nhint: {hint}\n"
            )
        );
        work.run(&["show", "app:good"], 0);
        let taken = work.run(&["runtime", "register", "odd", "tasks.obi"], 3);
        assert!(taken.err.contains("already registered as odd"), "{taken:?}");
        assert_eq!(fs::read_to_string(work.record("odd")).unwrap(), bytes);
    }
    // A document of a later line is no damage, so none is advised away.
    let (facts, document) = whole.split_once('\n').unwrap();
    let later = document.replacen("0.2.0", "0.3.0", 1);
    let facts = facts.replace(&digest(document), &digest(&later));
    fs::write(work.record("odd"), format!("{facts}\n{later}")).unwrap();
    assert_eq!(work.run(&["runtime", "list"], 0).err, "");
    let called = work.run(&["invoke", "app:odd", "open"], 3);
    assert!(
        called.err.contains("ERR_UNSUPPORTED_VERSION") && !called.err.contains("remove"),
        "{called:?}"
    );
    work.run(&["runtime", "remove", "odd"], 0);
    assert!(!work.record("odd").exists());
}

/// Other users could have written a registration they can write, so ob uses
/// none, and says how to close it.
#[cfg(unix)]
#[test]
fn a_registration_open_to_others_is_not_used() {
    use std::os::unix::fs::PermissionsExt;
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    for name in ["good", "open"] {
        work.run(&["runtime", "register", name, "tasks.obi"], 0);
    }
    let mode = |path: PathBuf, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    assert_eq!(
        fs::metadata(work.record("good"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    mode(work.record("open"), 0o644);
    let repair = format!("hint: chmod 600 {}", work.record("open").display());
    let list = work.run(&["runtime", "list"], 0);
    assert!(
        list.out.contains("good") && list.err.contains(&repair),
        "{list:?}"
    );
    for args in [
        &["invoke", "app:open", "open"][..],
        &["runtime", "remove", "open"],
    ] {
        let run = work.run(args, 2);
        assert!(run.err.contains(&repair), "{run:?}");
    }
    mode(work.record("open"), 0o600);
    work.run(&["show", "app:open"], 0);
    mode(work.path("config/applications"), 0o755);
    let all = work.run(&["runtime", "list"], 2);
    assert!(all.err.contains("hint: chmod 700"), "{all:?}");
}

#[test]
fn a_name_is_checked_before_the_document_is_read() {
    let work = Work::new();
    for name in ["Acme", "2nd", "a.b", "../a", "", "é"] {
        let run = work.run(&["runtime", "register", name, "missing.obi"], 2);
        assert!(run.err.contains("lowercase letters"), "{run:?}");
    }
    for name in [
        "runtime",
        "toolkit",
        "invoke",
        "completion",
        "lint",
        "exit-codes",
    ] {
        let run = work.run(&["runtime", "register", name, "missing.obi"], 2);
        assert!(run.err.contains("is a word ob uses itself"), "{run:?}");
    }
    let run = work.run(&["runtime", "register", "acme", "missing.obi"], 2);
    assert!(run.err.contains("missing.obi does not exist"), "{run:?}");
    work.file("bad.obi", r#"{"openbindings":"0.2.0","operations":[]}"#);
    let run = work.run(&["runtime", "register", "acme", "bad.obi"], 3);
    assert!(run.err.contains("ERR_DOCUMENT_NON_CONFORMANT"), "{run:?}");
    // Nothing was registered, and looking made no directory.
    assert_eq!(work.run(&["runtime", "list"], 0).out.lines().count(), 1);
    work.run(&["runtime", "show", "acme"], 2);
    work.run(&["runtime", "remove", "acme"], 0);
    let run = work.run(&["invoke", "app:acme", "open"], 2);
    assert_eq!(
        run.err,
        "error: no application is registered as app:acme (ERR_DOCUMENT_UNREADABLE)\nhint: ob runtime list shows the registered applications\n"
    );
    assert!(!work.path("config/applications").exists());

    work.file("tasks.obi", document(NOWHERE));
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let before = fs::read(work.record("acme")).unwrap();
    let run = work.run(&["runtime", "register", "acme", "missing.obi"], 3);
    assert!(run.err.contains("(ERR_APPLICATION)"), "{run:?}");
    assert_eq!(fs::read(work.record("acme")).unwrap(), before);
}

/// Only registering again changes an application, so each command that
/// changes a document refuses one, and no hint suggests such a command.
#[test]
fn no_command_changes_an_application() {
    let work = Work::new();
    let nowhere = "https://api.example.test/openapi.json";
    let mut unread: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
    unread["sources"]["api"]["data"] = json!({"location": nowhere});
    let mut lost: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
    lost["bindings"]["open.http"]["data"]["path"] = json!("/missing");
    for (name, document) in [("unread", unread), ("lost", lost)] {
        work.file(name, document.to_string());
        work.run(&["runtime", "register", name, name], 0);
    }
    let before = fs::read(work.record("lost")).unwrap();
    for args in [
        &["init", "app:lost"][..],
        &["init", "app:lost", "--force"],
        &["fmt", "app:lost"],
        &["fmt", "app:lost", "--canonical"],
        &["bundle", "app:lost"],
        &["merge", "app:lost", "unread", "--operation", "open"],
        &["source", "add", "app:lost", "x", "--from", "unread"],
        &["source", "pull", "app:lost"],
    ] {
        let run = work.run(args, 2);
        assert!(run.err.contains("a path or -"), "{args:?}: {run:?}");
    }
    assert_eq!(fs::read(work.record("lost")).unwrap(), before);
    assert!(!work.path("app:lost").exists());
    let mut advised = 0;
    for name in ["unread", "lost"] {
        let application = format!("app:{name}");
        for args in [
            &["invoke", &application, "open", "--no-input"][..],
            &[
                "invoke",
                &application,
                "open",
                "--preflight",
                "--binding",
                "open.http",
            ],
            &["validate", &application, "--kinds"],
        ] {
            let said = |document: &str| {
                let args: Vec<_> = (args.iter())
                    .map(|arg| if *arg == application { document } else { *arg })
                    .collect();
                let output = work.ob(&args).output().unwrap();
                String::from_utf8(output.stderr).unwrap()
            };
            let changes = |text: &str, document: &str| {
                ["add", "pull"]
                    .iter()
                    .any(|command| text.contains(&format!("ob source {command} {document}")))
            };
            advised += usize::from(changes(&said(name), name));
            let text = said(&application);
            assert!(!changes(&text, &application), "{args:?}: {text}");
        }
    }
    assert!(
        advised > 0,
        "no hint for a file was seen, so none was checked"
    );
}

/// ob bundle changes the document it is given, so for an application the hint
/// of ob validate bundles a copy, for the document and for a value alike.
#[test]
fn an_external_schema_is_embedded_in_a_copy() {
    let work = Work::new();
    let document = json!({
        "openbindings": "0.2.0", "name": "T", "version": "1",
        "operations": {"o": {"input": {"$ref": "https://example.com/s.json"}}}
    });
    work.file("t.obi", document.to_string());
    work.run(&["runtime", "register", "t", "t.obi"], 0);
    let hint = "hint: ob show app:t -F json | ob bundle - > <file> embeds it\n";
    let whole = work.run(&["validate", "app:t"], 0);
    assert!(whole.err.ends_with(hint), "{whole:?}");
    let value = work.piped(
        &["validate", "app:t", "--operation", "o", "--input", "-"],
        "1",
        4,
    );
    assert!(value.err.ends_with(hint), "{value:?}");
}

/// A registered application is no file, so a file named as its operation is
/// does not make the two look swapped. Swapped ones are still recognized.
#[test]
fn a_file_named_as_an_operation_is_not_the_document() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.file("open", "a file of the person's own");
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    work.run(&["invoke", "app:tasks", "open", "--preflight"], 0);
    let swapped = work.run(&["invoke", "secret", "app:tasks"], 2);
    assert!(
        (swapped.err).contains("the document comes first: ob invoke app:tasks secret"),
        "{swapped:?}"
    );
}

/// A call that stores a sign-in reads the application while it holds the
/// context store, and removing an application takes both the other way
/// around, so nothing that reads one may wait for a writer.
#[test]
fn reading_an_application_waits_for_no_writer() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.file("value.json", r#"{"security":["key"]}"#);
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    let lock = fs::File::options()
        .write(true)
        .open(work.path("config/applications/.lock"))
        .unwrap();
    lock.lock().unwrap();
    for args in [
        &["runtime", "list"][..],
        &["runtime", "show", "tasks"],
        &["show", "app:tasks"],
        &["context", "set", "app:tasks", "api", "@value.json"],
        &["context", "list"],
        &["invoke", "app:tasks", "open", "--preflight"],
    ] {
        let mut child = work.ob(args).stdout(Stdio::null()).spawn().unwrap();
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if start.elapsed() > Duration::from_secs(20) {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("{args:?} waited for the lock");
            }
            thread::sleep(Duration::from_millis(10));
        };
        assert!(status.success(), "{args:?}");
    }
}

/// What a stopped registration leaves behind is neither listed nor in the
/// way.
#[test]
fn an_interrupted_registration_leaves_nothing_in_the_way() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.run(&["runtime", "register", "first", "tasks.obi"], 0);
    let whole = fs::read(work.record("first")).unwrap();
    work.file("config/applications/.pending", &whole[..whole.len() / 2]);
    let names = || {
        let list = work.json(&["runtime", "list"]);
        let rows = list["applications"].as_array().unwrap().iter();
        rows.map(|row| row["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(), ["first"]);
    work.run(&["runtime", "register", "second", "tasks.obi"], 0);
    assert_eq!(names(), ["first", "second"]);
    assert!(!work.path("config/applications/.pending").exists());
    assert_eq!(fs::read(work.record("first")).unwrap(), whole);
    // A copy under another name would share the first one's sign-ins.
    fs::copy(work.record("first"), work.record("copy")).unwrap();
    assert_eq!(names(), ["first", "second"]);
}

#[test]
fn published_schemas_accept_the_reports() {
    use openbindings::{ExternalSchema, ExternalSchemas, JsonValue, ValueOutcome};
    use openbindings_json_schema_evaluator::DefaultEvaluator;
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    let register = ["runtime", "register", "tasks", "tasks.obi", "-F", "json"];
    let registered = work.run(&register, 0).out;
    work.piped(
        &["runtime", "register", "piped", "-"],
        &document(NOWHERE),
        0,
    );
    let shown = work.run(&["runtime", "show", "piped", "-F", "json"], 0).out;
    let listed = work.run(&["runtime", "list", "-F", "json"], 0).out;
    let uri = |name: &str| format!("https://example.test/reports/1/{name}.json");
    let resources = ExternalSchemas::new(
        [
            (
                "application",
                include_str!("../schemas/reports/1/application.json"),
            ),
            (
                "application-list",
                include_str!("../schemas/reports/1/application-list.json"),
            ),
            ("common", include_str!("../schemas/reports/1/common.json")),
        ]
        .map(|(name, text)| ExternalSchema {
            uri: uri(name),
            document: JsonValue::parse(text).unwrap(),
        }),
    )
    .unwrap();
    for (name, report) in [
        ("application", registered),
        ("application", shown),
        ("application-list", listed),
    ] {
        let schema = resources
            .prepare(&uri(name), &DefaultEvaluator::new())
            .unwrap();
        let outcome = schema.evaluate(&JsonValue::parse(report.as_bytes()).unwrap());
        assert!(matches!(outcome, ValueOutcome::Satisfies), "{report}");
        let empty = JsonValue::parse(r#"{"formatVersion":1,"warnings":[]}"#).unwrap();
        assert!(!matches!(schema.evaluate(&empty), ValueOutcome::Satisfies));
    }
}
