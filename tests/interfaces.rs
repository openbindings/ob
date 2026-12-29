//! Registered interfaces, through the program a person runs: a private
//! config directory for each test, and a service on loopback that records
//! what it is asked.
use openbindings_openapi::KIND_31;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    net::TcpListener,
    path::{Path, PathBuf},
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
#[path = "support/programs.rs"]
#[allow(dead_code, reason = "tests/usage_kind.rs needs more of it")]
mod programs;

fn digest(text: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("sha256:{:x}", Sha256::digest(text))
}

/// Changes what a record says of its interface, as a hand that also makes
/// its check fit would. Gives the ID.
fn rewrite(work: &Work, name: &str, change: impl FnOnce(&mut Value)) -> String {
    let record = fs::read_to_string(work.record(name)).unwrap();
    let (facts, document) = record.split_once('\n').unwrap();
    let mut facts: Value = serde_json::from_str(facts).unwrap();
    let check = facts.as_object_mut().unwrap().remove("check").unwrap();
    change(&mut facts);
    // In the order in which ob writes them.
    let names = [
        "version",
        "id",
        "name",
        "claims",
        "origin",
        "digest",
        "registered",
        "updated",
        "exposures",
    ];
    let members: Vec<_> = (names.iter())
        .filter_map(|name| Some(format!("\"{name}\":{}", facts.get(name)?)))
        .collect();
    assert_eq!(members.len(), facts.as_object().unwrap().len());
    let line = format!("{{{}}}", members.join(","));
    assert_ne!(check, digest(&line));
    let checked = format!("{{\"check\":\"{}\",{}", digest(&line), &line[1..]);
    fs::write(work.record(name), format!("{checked}\n{document}")).unwrap();
    facts["id"].as_str().unwrap().to_owned()
}

/// Puts a record beside another one, as closed to other users as that is.
fn beside(work: &Work, from: &str, name: &str, text: &str) {
    fs::copy(work.record(from), work.record(name)).unwrap();
    fs::write(work.record(name), text).unwrap();
}

/// Takes from this user the right to read a file, or to put files in a folder.
fn close(path: &Path) {
    #[cfg(unix)]
    chmod(path, if path.is_dir() { 0o500 } else { 0o000 });
    #[cfg(windows)]
    icacls(
        path,
        "/deny",
        if path.is_dir() { ":(WD,AD)" } else { ":(RD)" },
    );
}
/// Gives it back.
fn open(path: &Path) {
    #[cfg(unix)]
    chmod(path, if path.is_dir() { 0o700 } else { 0o600 });
    #[cfg(windows)]
    icacls(path, "/remove:d", "");
}
#[cfg(unix)]
fn chmod(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}
#[cfg(windows)]
fn icacls(path: &Path, what: &str, rights: &str) {
    // Everyone goes by a number, since the name is in the system's language.
    let everyone = format!("*S-1-1-0{rights}");
    let mut icacls = Command::new("icacls");
    let done = icacls.arg(path).args([what, &everyone]).output().unwrap();
    assert!(done.status.success(), "{done:?}");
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
        self.path(&format!("config/interfaces/{name}.obi"))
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
    let (served, address) = (document(&origin), origin.clone());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let request = Request::read(&stream);
            let path = request.line.split(' ').nth(1).unwrap().to_owned();
            let mut location = String::new();
            let key = request.field("x-key").unwrap_or_default().to_owned();
            let (status, body) = match path.split('?').next().unwrap() {
                "/moved" => {
                    location = format!("Location: {address}/tasks.obi?token=SECRET\r\n");
                    (302, "")
                }
                "/open" => (200, "[1]"),
                "/secret" if request.field("x-key") == Some("k-1") => (200, "\"told\""),
                "/secret" => (401, ""),
                "/broken" => (500, "{\"why\":\"broken\"}"),
                "/echo" => (500, &key[..]),
                _ => (200, &served[..]),
            };
            let _ = send.send(request);
            write!(
                stream,
                "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{location}Connection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (origin, seen)
}

/// A call to `interface:<name>` is the call to the file it was registered from:
/// what is printed, how it ends, and what the service gets.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn an_interface_is_called_as_its_file_is() {
    let work = Work::new();
    let (origin, seen) = service();
    work.file("tasks.obi", document(&origin));
    let registered = work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    assert_eq!(registered.out, "interface:tasks\n");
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
    let from = format!(
        "  interface:tasks was registered from {}\n",
        work.path("tasks.obi").display()
    );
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
        let (interface, from_interface) = call("interface:tasks");
        assert_eq!(interface.out, file.out, "{args:?}");
        // Where it came from is said only for an interface, to whoever has to
        // give a key.
        let missing = file.err.contains("CONTEXT_REQUIRED");
        assert_eq!(
            interface.err.contains(&from),
            missing,
            "{args:?} {interface:?}"
        );
        // A pull reads files, so what it is asked of an interface is piped.
        let err = (interface.err.replace(&from, "")).replace(
            "ob show interface:tasks -F json | ob source pull - --check",
            "ob source pull tasks.obi --check",
        );
        assert_eq!(
            err.replace("interface:tasks", "tasks.obi"),
            file.err,
            "{args:?}"
        );
        assert_eq!(from_interface, from_file, "{args:?}");
        sent += from_file.len();
    }
    assert!(sent >= 5, "{sent}");
    // From another directory, where the file's own name means nothing.
    fs::create_dir(work.path("elsewhere")).unwrap();
    let away = (work.ob(&["invoke", "interface:tasks", "open"]))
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
    let shown = || work.run(&["show", "interface:tasks", "-F", "json"], 0).out;
    assert_eq!(shown(), text);
    work.file("tasks.obi", text.replace("Tasks", "Changed"));
    assert_eq!(shown(), text);
    fs::remove_file(work.path("tasks.obi")).unwrap();
    assert_eq!(shown(), text);
    work.run(&["validate", "interface:tasks", "--kinds"], 0);

    let facts = work.json(&["runtime", "show", "tasks"])["interface"].clone();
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
            &["invoke", "interface:tasks", "open"][..],
            &["show", "interface:tasks"],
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
    let claim = "\"ob toolkit \\u001b[2J (verified)\" \"9\"";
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
    let facts = &work.json(&["runtime", "show", "acme"])["interface"];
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
        let facts = work.json(&["runtime", "show", name])["interface"].clone();
        (facts["origin"].clone(), facts["fetched"].clone())
    };
    let url = format!("{origin}/tasks.obi?token=SECRET#part");
    let location = format!("{origin}/tasks.obi");
    let fetched = json!({"type": "url", "location": location, "shortened": true});
    let said = work.run(&["runtime", "register", "fetched", &url], 0);
    assert!(!said.err.contains("SECRET"), "{said:?}");
    assert_eq!(facts("fetched"), (fetched.clone(), json!(true)));
    let record = fs::read_to_string(work.record("fetched")).unwrap();
    assert!(!record.contains("SECRET"));
    work.run(&["runtime", "register", "again", "interface:fetched"], 0);
    assert_eq!(facts("again"), (fetched, json!(true)));

    // Who answered is kept too, and shown.
    let moved = format!("{origin}/moved");
    work.run(&["runtime", "register", "moved", &moved], 0);
    let from = json!({"type": "url", "location": moved, "servedBy": location});
    assert_eq!(facts("moved"), (from, json!(true)));
    let record = fs::read_to_string(work.record("moved")).unwrap();
    assert!(!record.contains("SECRET"));
    let shown = work.run(&["runtime", "show", "moved"], 0).out;
    assert!(
        shown.contains(&format!("{moved}, served by {location}\n")),
        "{shown}"
    );
    let shown = work.run(&["runtime", "show", "fetched"], 0).out;
    assert!(
        shown.contains(&format!("{location} (its query is left out)\n")),
        "{shown}"
    );

    let piped = json!({"type": "piped"});
    let text = document(&origin);
    work.piped(&["runtime", "register", "piped", "-"], &text, 0);
    assert_eq!(facts("piped"), (piped.clone(), json!(false)));
    if cfg!(unix) {
        work.piped(&["runtime", "register", "device", "/dev/stdin"], &text, 0);
        assert_eq!(facts("device"), (piped.clone(), json!(false)));
    }
    let pipe = programs::Pipe::new(&work.path(""), "tasks.pipe");
    let (name, given) = (pipe.name.clone(), text.clone());
    let writer = thread::spawn(move || pipe.gives(&given, || {}));
    work.run(&["runtime", "register", "pipe", &name], 0);
    writer.join().unwrap();
    assert_eq!(facts("pipe"), (piped, json!(false)));
    work.file("tasks.obi", &text);
    work.run(&["runtime", "register", "file", "tasks.obi"], 0);
    let path = work.path("tasks.obi");
    let file = json!({"type": "file", "location": path.to_str().unwrap()});
    assert_eq!(facts("file"), (file, json!(false)));
}

/// What is stored for an interface is its registration's: the file it
/// came from does not share it, removal takes it, and a later interface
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
    set("interface:tasks");
    assert!(ready("interface:tasks") && !ready("interface:other") && !ready("tasks.obi"));
    let table = work.run(&["context", "list"], 0);
    assert!(table.out.contains("interface:tasks   api"), "{table:?}");
    let stored = work.stored();
    assert_eq!(stored.len(), 1);
    let (key, stale) = &stored[0];
    assert!(key.starts_with("interface:id:"), "{key}");
    assert_eq!(stale, false);
    // The key itself names the interface too.
    let by_key = ["invoke", key, "secret", "--preflight", "--no-input"];
    work.run(&by_key, 0);

    set("tasks.obi");
    let removed = work.run(&["runtime", "remove", "tasks"], 0);
    assert_eq!(
        removed.err,
        "removed interface tasks and the context stored for it\n"
    );
    let left = work.stored();
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].0.ends_with("tasks.obi"));
    let again = work.run(&["runtime", "remove", "tasks"], 0);
    assert_eq!(again.err, "already absent: interface tasks\n");
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    assert!(!ready("interface:tasks"));
}

/// The first line of a record says whose the stored sign-ins are, so a
/// changed letter there is damage, and a copy gets none of them.
#[test]
fn a_record_that_was_changed_uses_no_sign_in() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    let call = |document: &str, code: i32| {
        let args = ["invoke", document, "secret", "--preflight", "--no-input"];
        work.run(&args, code)
    };
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    work.run(
        &["context", "set", "interface:tasks", "api", "@key.json"],
        0,
    );
    let whole = fs::read_to_string(work.record("tasks")).unwrap();
    let id = work.json(&["runtime", "show", "tasks"])["interface"]["id"].clone();
    let id = id.as_str().unwrap();
    // A call from a path names its registration, and messages do not.
    call(&format!("interface:tasks:id:{id}"), 0);
    let other = call(&format!("interface:tasks:id:{}", "0".repeat(32)), 2);
    assert!(
        (other.err).starts_with("error: interface:tasks was removed after this call began, and another registration has the name now ("),
        "{other:?}"
    );

    let letter = if id.starts_with('a') { "b" } else { "a" };
    let changed = whole.replacen(id, &format!("{letter}{}", &id[1..]), 1);
    fs::write(work.record("tasks"), changed).unwrap();
    let run = call("interface:tasks", 2);
    assert!(
        (run.err).contains("tasks.obi is not a valid registration record"),
        "{run:?}"
    );
    fs::write(work.record("tasks"), &whole).unwrap();

    // A copy whose name alone was changed, then one whose check fits too.
    let copy = whole.replacen(r#""name":"tasks""#, r#""name":"copy""#, 1);
    assert_ne!(copy, whole);
    for fits in [false, true] {
        beside(&work, "tasks", "copy", &copy);
        if fits {
            rewrite(&work, "copy", |_| {});
            for name in ["interface:tasks", "interface:copy"] {
                let run = call(name, 2);
                assert!(run.err.contains("have the same ID"), "{run:?}");
            }
        } else {
            let run = call("interface:copy", 2);
            assert!(
                (run.err).contains("copy.obi is not a valid registration record"),
                "{run:?}"
            );
            call("interface:tasks", 0);
        }
        let removed = work.run(&["runtime", "remove", "copy"], 0);
        assert!(
            (removed.err)
                .contains("the registered interface tasks has the same ID, so any context"),
            "{removed:?}"
        );
        call("interface:tasks", 0);
    }
}

/// The words of a path lead to the registration with its ID, and that reads
/// like a finished key where the name is `id`.
#[test]
fn a_command_of_one_named_id_uses_its_sign_in() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    let register = ["runtime", "register", "id", "tasks.obi", "--at", "notes"];
    work.run(&register, 0);
    let calls = [
        &[
            "invoke",
            "interface:id",
            "secret",
            "--preflight",
            "--no-input",
        ][..],
        &["--preflight", "--no-input", "notes", "secret"],
    ];
    for call in calls {
        work.run(call, 3);
    }
    work.run(&["context", "set", "interface:id", "api", "@key.json"], 0);
    for call in calls {
        work.run(call, 0);
    }
    let removed = work.run(&["runtime", "remove", "id"], 0);
    assert_eq!(
        removed.err,
        "removed interface id and the context stored for it\n"
    );
    assert!(work.stored().is_empty());
}

/// With its document damaged an interface can still give up a path and be
/// removed with what is stored for it, since neither needs the document.
#[test]
fn a_damaged_document_holds_no_path_and_no_sign_in() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.file("value.json", r#"{"security":["key"]}"#);
    let register = ["runtime", "register", "tasks", "tasks.obi", "--at", "tools"];
    work.run(&register, 0);
    work.run(&["runtime", "register", "other", "tasks.obi"], 0);
    work.run(
        &["context", "set", "interface:tasks", "api", "@value.json"],
        0,
    );
    let whole = fs::read_to_string(work.record("tasks")).unwrap();
    let damaged = whole.replace("/open", "/evil");
    assert_ne!(damaged, whole);
    fs::write(work.record("tasks"), &damaged).unwrap();
    let expose = ["runtime", "expose", "other", "--at", "tools"];
    let taken = work.run(&expose, 3);
    assert!(
        (taken.err).contains("ob runtime unexpose tasks --at tools"),
        "{taken:?}"
    );
    work.run(&["runtime", "unexpose", "tasks", "--at", "tools"], 0);
    work.run(&expose, 0);
    // What follows the first line is as it was, and still damage.
    let after = fs::read_to_string(work.record("tasks")).unwrap();
    assert_eq!(
        after.split_once('\n').unwrap().1,
        damaged.split_once('\n').unwrap().1
    );
    work.run(&["show", "interface:tasks"], 2);
    let removed = work.run(&["runtime", "remove", "tasks"], 0);
    assert_eq!(
        removed.err,
        "removed interface tasks and the context stored for it\n"
    );
    assert!(work.stored().is_empty());
}

/// One that was stopped in the middle of a change keeps no later one
/// waiting without an end.
#[test]
fn a_change_waits_a_while_for_another() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    let lock = fs::File::options()
        .write(true)
        .open(work.path("config/interfaces/.lock"))
        .unwrap();
    lock.lock().unwrap();
    let run = work.run(&["runtime", "remove", "tasks"], 2);
    assert!(
        run.err
            .contains("another ob has kept it locked for 10 seconds"),
        "{run:?}"
    );
    lock.unlock().unwrap();
    work.run(&["runtime", "remove", "tasks"], 0);
}

/// A file that was moved can take its sign-in along, since ob offers that. A
/// registered interface shares none with a file, in neither direction, whether
/// or not what the sign-in was stored for is still there: ob says how to give
/// it one of its own.
#[test]
fn a_registration_and_a_file_offer_each_other_no_sign_in() {
    let work = Work::new();
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    let text = document(NOWHERE);
    for file in ["first.obi", "second.obi", "third.obi"] {
        work.file(file, &text);
    }
    for name in ["acme", "other"] {
        work.run(&["runtime", "register", name, "first.obi"], 0);
    }
    let called = |document: &str| {
        for more in [&["--no-input"][..], &["--no-input", "--preflight"]] {
            let call = [&["invoke", document, "secret"][..], more].concat();
            let said = work.run(&call, 3).err;
            assert!(!said.contains("stored for"), "{said}");
            let own = format!("ob context set {document} api -");
            assert!(said.contains(&own), "{said}");
        }
    };
    work.run(&["context", "set", "first.obi", "api", "@key.json"], 0);
    called("interface:acme");
    fs::remove_file(work.path("first.obi")).unwrap();
    called("interface:acme");
    // Between files it is as it was.
    let moved = work.run(&["invoke", "second.obi", "secret", "--no-input"], 3);
    let offer = "context is stored for source api of first.obi, which no longer has this entry";
    assert!(moved.err.contains(offer), "{moved:?}");

    let left = work.stored()[0].0.clone();
    work.run(&["context", "remove", &left, "api"], 0);
    work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
    called("third.obi");
    called("interface:other");
    fs::remove_file(work.record("acme")).unwrap();
    called("third.obi");
    called("interface:other");
}

/// Only when every registration was read is one known to be gone. While ob
/// cannot read one, a sign-in it cannot place is not called abandoned, and
/// ob gives no advice to remove it and offers it to no other document.
#[test]
fn an_unreadable_interface_keeps_its_sign_in() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.file(
        "value.json",
        json!({"credentials": {(NOWHERE): {"key": "k-1"}}}).to_string(),
    );
    for name in ["tasks", "other", "third"] {
        work.run(&["runtime", "register", name, "tasks.obi"], 0);
    }
    work.run(
        &["context", "set", "interface:tasks", "api", "@value.json"],
        0,
    );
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
        // No other document with the same source is offered it, also once its
        // registration is known to be gone.
        for document in ["tasks.obi", "interface:third"] {
            let call = ["invoke", document, "secret", "--preflight", "--no-input"];
            let call = work.run(&call, 3);
            assert!(!call.err.contains("no longer has this entry"), "{call:?}");
        }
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

/// What ob advises for a record of a version it does not know, up to the paths.
const LATER: &str =
    "use the ob that wrote it, or update this one. If no newer ob wrote it, it is damaged: mv ";

/// Whatever else a later version changes, its records start with one line of
/// JSON that gives their version. This ob replaces none and advises none away.
#[test]
fn a_record_of_a_later_version_is_never_replaced() {
    let work = Work::new();
    foreign(&work);
    let path = work.record("documents");
    let checked = r#"{"check":"blake3:00","version":2,"origin":{"type":"bundled"}}"#;
    for record in [
        format!("{checked}\n{{}}"),
        "{\"facts\":{},\"version\":2}\nanything".into(),
        "{\"version\":2,\"document\":{}}".into(),
    ] {
        fs::write(&path, &record).unwrap();
        for args in [&RESTORE[..], &["runtime", "show", "documents"]] {
            let refused = work.run(args, 2);
            assert!(refused.err.contains(LATER), "{refused:?}");
            assert!(!refused.err.contains("ob runtime"), "{refused:?}");
        }
        let called = work.run(&["docs", "check"], 2);
        assert!(!called.err.contains("restore"), "{called:?}");
        assert_eq!(fs::read_to_string(&path).unwrap(), record);
    }
    // Moved aside as advised, it leaves room for ob's own.
    fs::rename(&path, path.with_extension("aside-1")).unwrap();
    work.run(&RESTORE, 0);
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
    rewrite(&work, "odd", |facts| facts["version"] = json!(2));
    let newer = fs::read_to_string(work.record("odd")).unwrap();
    let shown = work.record("odd").display().to_string();
    for (bytes, why, hint) in [
        (newer, "was written by a newer ob", LATER),
        (
            "{\"version\":2}\nanything".into(),
            "was written by a newer ob",
            LATER,
        ),
        (
            "nothing of use".into(),
            "is not a valid registration record",
            "ob runtime remove odd removes it\n",
        ),
    ] {
        fs::write(work.record("odd"), &bytes).unwrap();
        let args = ["runtime", "list", "-F", "json"];
        let list = work.run(&args, 0);
        let report: Value = serde_json::from_str(&list.out).unwrap();
        assert_eq!(report["interfaces"].as_array().unwrap().len(), 1);
        assert_eq!(report["interfaces"][0]["name"], "good");
        let says =
            format!("warning: skipped the registered interface odd: {shown} {why}\nhint: {hint}");
        assert!(list.err.starts_with(&says), "{list:?}");
        let called = work.run(&["show", "interface:odd"], 2);
        let says = format!(
            "error: cannot read interface:odd: {shown} {why} (ERR_DOCUMENT_UNREADABLE)\nhint: {hint}"
        );
        assert!(called.err.starts_with(&says), "{called:?}");
        work.run(&["show", "interface:good"], 0);
        let taken = work.run(&["runtime", "register", "odd", "tasks.obi"], 3);
        assert!(taken.err.contains("already registered as odd"), "{taken:?}");
        assert_eq!(fs::read_to_string(work.record("odd")).unwrap(), bytes);
    }
    // A document of a later line is no damage, so none is advised away.
    let (facts, document) = whole.split_once('\n').unwrap();
    let later = document.replacen("0.2.0", "0.3.0", 1);
    fs::write(work.record("odd"), format!("{facts}\n{later}")).unwrap();
    rewrite(&work, "odd", |facts| {
        facts["digest"] = json!(digest(&later))
    });
    assert_eq!(work.run(&["runtime", "list"], 0).err, "");
    let called = work.run(&["invoke", "interface:odd", "open"], 3);
    assert!(
        called.err.contains("ERR_UNSUPPORTED_VERSION") && !called.err.contains("remove"),
        "{called:?}"
    );
    work.run(&["runtime", "remove", "odd"], 0);
    assert!(!work.record("odd").exists());
}

/// Other users could have written a registration they can write, so ob uses
/// none, and says how to close it. On Windows, `windows_store_parts_are_the_users_alone_and_one_that_shares_is_refused`
/// in tests/install.rs does this.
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
        &["invoke", "interface:open", "open"][..],
        &["runtime", "remove", "open"],
    ] {
        let run = work.run(args, 2);
        assert!(run.err.contains(&repair), "{run:?}");
    }
    mode(work.record("open"), 0o600);
    work.run(&["show", "interface:open"], 0);
    mode(work.path("config/interfaces"), 0o755);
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
    // A name is no command, so ob's own words are free.
    let run = work.run(&["runtime", "register", "context", "missing.obi"], 2);
    assert!(run.err.contains("missing.obi does not exist"), "{run:?}");
    let run = work.run(&["runtime", "register", "acme", "missing.obi"], 2);
    assert!(run.err.contains("missing.obi does not exist"), "{run:?}");
    work.file("bad.obi", r#"{"openbindings":"0.2.0","operations":[]}"#);
    let run = work.run(&["runtime", "register", "acme", "bad.obi"], 3);
    assert!(run.err.contains("ERR_DOCUMENT_NON_CONFORMANT"), "{run:?}");
    // Nothing was registered, and looking made no directory.
    assert_eq!(work.run(&["runtime", "list"], 0).out.lines().count(), 1);
    work.run(&["runtime", "show", "acme"], 2);
    work.run(&["runtime", "remove", "acme"], 0);
    let run = work.run(&["invoke", "interface:acme", "open"], 2);
    assert_eq!(
        run.err,
        "error: no interface is registered as interface:acme (ERR_DOCUMENT_UNREADABLE)\nhint: ob runtime list shows the registered interfaces\n"
    );
    assert!(!work.path("config/interfaces").exists());

    work.file("tasks.obi", document(NOWHERE));
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let before = fs::read(work.record("acme")).unwrap();
    let run = work.run(&["runtime", "register", "acme", "missing.obi"], 3);
    assert!(run.err.contains("(ERR_REGISTERED_INTERFACE)"), "{run:?}");
    assert_eq!(fs::read(work.record("acme")).unwrap(), before);
}

/// Only registering again changes an interface, so each command that
/// changes a document refuses one, and no hint suggests such a command.
#[test]
fn no_command_changes_an_interface() {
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
        &["init", "interface:lost"][..],
        &["init", "interface:lost", "--force"],
        &["fmt", "interface:lost"],
        &["fmt", "interface:lost", "--canonical"],
        &["bundle", "interface:lost"],
        &["merge", "interface:lost", "unread", "--operation", "open"],
        &["source", "add", "interface:lost", "x", "--from", "unread"],
        &["source", "pull", "interface:lost"],
    ] {
        let run = work.run(args, 2);
        assert!(run.err.contains("a path or -"), "{args:?}: {run:?}");
    }
    assert_eq!(fs::read(work.record("lost")).unwrap(), before);
    assert!(!work.path("interface:lost").exists());
    let mut advised = 0;
    for name in ["unread", "lost"] {
        let interface = format!("interface:{name}");
        for args in [
            &["invoke", &interface, "open", "--no-input"][..],
            &[
                "invoke",
                &interface,
                "open",
                "--preflight",
                "--binding",
                "open.http",
            ],
            &["validate", &interface, "--kinds"],
        ] {
            let said = |document: &str| {
                let args: Vec<_> = (args.iter())
                    .map(|arg| if *arg == interface { document } else { *arg })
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
            let text = said(&interface);
            assert!(!changes(&text, &interface), "{args:?}: {text}");
        }
    }
    assert!(
        advised > 0,
        "no hint for a file was seen, so none was checked"
    );
}

/// Two operations that take input, one of them without a binding ob has a
/// kind for, and names no terminal should print.
fn commands(origin: &str) -> String {
    let query =
        |name: &str, kind: &str| json!({"name": name, "in": "query", "schema": {"type": kind}});
    let api = json!({
        "openapi": "3.1.0", "info": {"title": "Tasks", "version": "1"},
        "servers": [{"url": origin}],
        "components": {"securitySchemes": {"key": {"type": "apiKey", "in": "header", "name": "X-Key"}}},
        "paths": {
            "/open": {"get": {
                "parameters": [query("status", "string"), query("limit", "integer"), query("timeout", "string")],
                "responses": {"200": {"description": "Done", "content": {"application/json": {"schema": {}}}}}
            }},
            "/broken": {"get": {"responses": {"200": {"description": "Done"}}}},
            "/secret": {"get": {"security": [{"key": []}], "responses": {"200": {"description": "Done"}}}}
        }
    });
    json!({
        "openbindings": "0.2.0", "name": "Tasks",
        "operations": {
            "listTasks": {
                "aliases": ["all-tasks"],
                "description": "List the tasks.\nMore about it.",
                "input": {"type": "object", "required": ["status"], "properties": {
                    "status": {"type": "string", "enum": ["open", "done"], "description": "Which ones"},
                    "limit": {"type": "integer"}, "timeout": {"type": "string"}
                }}
            },
            "broken": {}, "secret": {},
            "elsewhere": {"description": "Lives in another tool."},
            "bad\u{1b}[2J\nname": {"description": "\u{1b}]0;title\u{7}Harmless"}
        },
        "sources": {
            "api": {"kind": KIND_31, "data": {"document": api}},
            "other": {"kind": "example.other"}
        },
        "bindings": {
            "listTasks.http": {"operation": "listTasks", "source": "api", "data": {
                "path": "/open", "method": "get",
                "input": {"query": {"status": "status", "limit": "limit", "timeout": "timeout"}}
            }},
            "broken.http": {"operation": "broken", "source": "api", "data": {"path": "/broken", "method": "get"}},
            "secret.http": {"operation": "secret", "source": "api", "data": {"path": "/secret", "method": "get"}},
            "elsewhere.other": {"operation": "elsewhere", "source": "other"}
        }
    })
    .to_string()
}

fn arrived(seen: &mpsc::Receiver<Request>) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    while let Ok(request) = seen.recv_timeout(Duration::from_millis(100)) {
        let sent = format!("{} {:?}", request.line, request.fields);
        found.push((sent, request.body));
    }
    found
}

/// A command is the ob invoke it stands for, at a path of its own and below
/// a group's alike: what is printed, how it ends, and what the service gets.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_command_of_an_interface_is_the_call_it_stands_for() {
    let work = Work::new();
    let (origin, seen) = service();
    work.file("tasks.obi", commands(&origin));
    work.run(
        &["runtime", "register", "tasks", "tasks.obi", "--at", "tasks"],
        0,
    );
    for (operation, path) in [("listTasks", "list-tasks"), ("broken", "my broken")] {
        work.run(&["runtime", "expose", "tasks", operation, "--at", path], 0);
    }
    let full = r#"{"status":"404","limit":5}"#;
    let timeout = r#"{"status":"open","timeout":"5"}"#;
    let open = r#"{"status":"open"}"#;
    let none: &[&str] = &[];
    let mut sent = 0;
    for (options, paths, after, call, code) in [
        (
            none,
            &[
                "tasks list-tasks",
                "tasks listTasks",
                "tasks all-tasks",
                "list-tasks",
            ][..],
            &["--status", "404", "--limit", "5"][..],
            &["listTasks", "--input", full][..],
            0,
        ),
        (
            &["--timeout", "9s"],
            &["tasks list-tasks", "list-tasks"],
            &["--status=open", "--timeout", "5"],
            &["listTasks", "--input", timeout],
            0,
        ),
        (
            &["--frames", "--no-input"],
            &["tasks list-tasks", "list-tasks"],
            &["--input", full],
            &["listTasks", "--input", full],
            0,
        ),
        (
            &["-Fjson"],
            &["tasks broken", "my broken"],
            none,
            &["broken"],
            1,
        ),
        (&["--no-input"], &["tasks secret"], none, &["secret"], 3),
        (
            &["--preflight"],
            &["tasks list-tasks", "list-tasks"],
            &["--status", "open"],
            &["listTasks", "--input", open],
            0,
        ),
        (none, &["tasks elsewhere"], none, &["elsewhere"], 2),
    ] {
        let by_invoke = work.run(
            &[&["invoke"], options, &["interface:tasks"], call].concat(),
            code,
        );
        let requests = arrived(&seen);
        for path in paths {
            let path: Vec<_> = path.split(' ').collect();
            let by_command = work.run(&[options, &path, after].concat(), code);
            assert_eq!(by_command, by_invoke, "{path:?}");
            assert_eq!(arrived(&seen), requests, "{path:?}");
        }
        sent += requests.len();
    }
    assert!(sent >= 4, "{sent}");
    let piped = work.piped(&["list-tasks", "--input", "-"], full, 0);
    assert_eq!(piped.out, "[1]\n");
    let line = "GET /open?status=404&limit=5 HTTP/1.1";
    assert!(arrived(&seen)[0].0.starts_with(line));
}

/// A graph of requests, for the systems on which the scripts of tests/graph.rs
/// are no programs.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_graph_of_requests_works_on_every_system() {
    let work = Work::new();
    let (origin, seen) = service();
    let mut obi: Value = serde_json::from_str(&document(&origin)).unwrap();
    obi["sources"]["graphs"] = json!({"kind": "local.operation-graph.r1"});
    // None of these requests has a place for what the step before gives.
    for binding in obi["bindings"].as_object_mut().unwrap().values_mut() {
        binding["data"]["input"] = json!({});
    }
    for (name, last) in [("twice", "open"), ("fails", "broken"), ("closed", "secret")] {
        obi["operations"][name] = json!({});
        obi["bindings"][format!("{name}.graph")] = json!({
            "operation": name, "source": "graphs",
            "data": {"nodes": {"first": "open", "last": last},
                "edges": [["$input", "first"], ["first", "last"], ["last", "$output"]]}
        });
    }
    work.file("tasks.obi", obi.to_string());
    work.run(
        &["runtime", "register", "tasks", "tasks.obi", "--at", "tasks"],
        0,
    );
    let paths = || -> Vec<_> {
        let lines = arrived(&seen).into_iter().map(|(line, _)| line);
        lines
            .map(|line| line.split(' ').nth(1).unwrap().to_owned())
            .collect()
    };
    for call in [
        &["invoke", "interface:tasks", "twice"][..],
        &["tasks", "twice"],
    ] {
        assert_eq!(work.run(call, 0).out, "[1]\n");
        assert_eq!(paths(), ["/open", "/open"]);
    }
    // The missing key is found before the first request.
    work.run(&["--no-input", "tasks", "closed"], 3);
    assert!(paths().is_empty());
    let failed = work.run(&["-F", "json", "tasks", "fails"], 1);
    let error: Value = serde_json::from_str(failed.err.lines().last().unwrap()).unwrap();
    assert_eq!(error["graph"]["node"], "last", "{error}");
    let calls = json!({"first": {"completed": 1}, "last": {"mayHaveActed": 1}});
    assert_eq!(error["graph"]["calls"], calls, "{error}");
    assert_eq!(paths(), ["/open", "/broken"]);
}

/// One operation at two paths. Each goes alone, and the interface stays
/// callable with none. Removing it takes what is left, and a later one of
/// the name gets nothing back.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn removing_a_path_leaves_the_others() {
    let work = Work::new();
    let (origin, seen) = service();
    work.file("tasks.obi", commands(&origin));
    let register = ["runtime", "register", "acme", "tasks.obi"];
    let call = |path: &[&str], code| work.run(&[path, &["--status", "open"]].concat(), code);
    let (group, direct) = (&["acme", "list-tasks"][..], &["list-tasks"][..]);
    let expose_group = ["runtime", "expose", "acme", "--at", "acme"];
    let expose_one = [
        "runtime",
        "expose",
        "acme",
        "listTasks",
        "--at",
        "list-tasks",
    ];
    for removed in ["list-tasks", "acme"] {
        work.run(&register, 0);
        let none = work.run(&["acme", "--help"], 2);
        assert!(none.err.contains("it has no commands\n"), "{none:?}");
        work.run(&["invoke", "interface:acme", "broken"], 1);
        work.run(&expose_group, 0);
        let said = work.run(&expose_one, 0);
        assert_eq!(said.out, "ob list-tasks\n");
        let again = work.run(&expose_one, 0);
        assert!(
            again
                .err
                .contains("already leads to \"listTasks\" of interface:acme"),
            "{again:?}"
        );
        for path in [group, direct] {
            assert_eq!(call(path, 0).out, "[1]\n");
        }
        let id = work.json(&["runtime", "show", "acme"])["interface"]["id"].clone();
        let unexpose = ["runtime", "unexpose", "acme", "--at", removed];
        work.run(&unexpose, 0);
        let absent = work.run(&unexpose, 0);
        assert!(absent.err.contains("already absent"), "{absent:?}");
        let (gone, stays) = if removed == "acme" {
            (group, direct)
        } else {
            (direct, group)
        };
        call(gone, 2);
        assert_eq!(call(stays, 0).out, "[1]\n");
        assert_eq!(
            work.json(&["runtime", "show", "acme"])["interface"]["id"],
            id
        );
        work.run(&["runtime", "remove", "acme"], 0);
        call(stays, 2);
    }
    work.run(&register, 0);
    assert_eq!(
        work.json(&["runtime", "show", "acme"])["interface"]["commands"],
        json!([])
    );
    call(group, 2);
    call(direct, 2);
    assert_eq!(arrived(&seen).len(), 8);
}

/// ob refuses a path that could not stand beside the others, whichever was
/// first, and then nothing has changed.
#[test]
fn no_command_hides_another() {
    let work = Work::new();
    work.file("tasks.obi", commands(NOWHERE));
    work.run(
        &[
            "runtime",
            "register",
            "tasks",
            "tasks.obi",
            "--at",
            "papers check",
        ],
        0,
    );
    work.run(
        &["runtime", "register", "other", "tasks.obi", "--at", "other"],
        0,
    );
    let before = ["tasks", "other"].map(|name| fs::read(work.record(name)).unwrap());
    for (path, message) in [
        (
            "validate",
            "validate cannot lead to a registered interface: ob keeps the word validate for itself",
        ),
        (
            "context mine",
            "context mine cannot lead to a registered interface: ob keeps the word context for itself",
        ),
        (
            "runtime",
            "runtime cannot lead to a registered interface: ob keeps the word runtime for itself",
        ),
        (
            "help",
            "help cannot lead to a registered interface: ob keeps the word help for itself",
        ),
        // Free today, and what people would take for ob's own.
        (
            "login",
            "login cannot lead to a registered interface: ob keeps the word login for itself",
        ),
        (
            "ob-tasks all",
            "ob-tasks all cannot lead to a registered interface: ob keeps the word ob-tasks for itself",
        ),
        (
            "papers",
            "ob papers cannot stand beside ob papers check, which leads to every operation of interface:tasks",
        ),
        (
            "papers check",
            "ob papers check is taken: it leads to every operation of interface:tasks",
        ),
        (
            "papers check all",
            "ob papers check all cannot stand beside ob papers check, which leads to every operation of interface:tasks",
        ),
        // Its own path: a later document could have an operation of the name.
        (
            "other list",
            "ob other list cannot stand beside ob other, which leads to every operation of interface:other",
        ),
    ] {
        let expose = &["runtime", "expose", "other", "listTasks", "--at", path][..];
        let register = &["runtime", "register", "new", "tasks.obi", "--at", path];
        for args in [expose, register] {
            let run = work.run(args, 3);
            let error = format!("error: {message} (ERR_REGISTERED_INTERFACE)\nhint: ");
            assert!(run.err.starts_with(&error), "{args:?}: {run:?}");
        }
        assert!(!work.record("new").exists());
        let after = ["tasks", "other"].map(|name| fs::read(work.record(name)).unwrap());
        assert_eq!(after, before);
    }
    // Beside another below the same word there is room, and advice that ob
    // gives about a word is no command.
    for path in ["papers format", "status"] {
        work.run(
            &["runtime", "expose", "other", "listTasks", "--at", path],
            0,
        );
    }
    assert!(
        work.run(&["status", "--help"], 0)
            .out
            .contains("--status <text>")
    );
    let papers = work.run(&["papers", "--help"], 0).out;
    assert!(
        papers.contains("\n  papers check    every operation of interface:tasks\n  papers format   \"listTasks\" of interface:other\n"),
        "{papers}"
    );
    let run = work.run(&["papers", "nope"], 2);
    assert_eq!(
        run.err,
        "error: ob papers has no command \"nope\"\nhint: ob papers --help lists the commands\n"
    );
}

/// A word of a path looks like no file, address or drive on any system.
#[test]
fn a_command_path_holds_no_dot_slash_backslash_or_colon() {
    let work = Work::new();
    work.file("tasks.obi", commands(NOWHERE));
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    let before = fs::read(work.record("tasks")).unwrap();
    for mark in ['.', '/', '\\', ':'] {
        for path in [
            format!("a{mark}b"),
            format!("{mark}a"),
            format!("a{mark}"),
            format!("papers a{mark}b"),
        ] {
            let run = work.run(
                &["runtime", "expose", "tasks", "listTasks", "--at", &path],
                2,
            );
            assert!(run.err.contains("the path of a command is"), "{run:?}");
        }
    }
    assert_eq!(fs::read(work.record("tasks")).unwrap(), before);
}

/// What is stored for an interface is found by its registration, so it
/// stays when a command moves, and the same operation of another
/// interface, at a path of its own, has none of it.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_sign_in_does_not_move_with_a_command() {
    let work = Work::new();
    let (origin, _seen) = service();
    work.file("tasks.obi", commands(&origin));
    let key = json!({"credentials": {(origin): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    for name in ["first", "second"] {
        work.run(&["runtime", "register", name, "tasks.obi", "--at", name], 0);
    }
    work.run(
        &["context", "set", "interface:first", "api", "@key.json"],
        0,
    );
    work.run(&["--no-input", "first", "secret"], 0);
    work.run(&["--no-input", "second", "secret"], 3);
    for name in ["first", "second"] {
        work.run(&["runtime", "unexpose", name, "--at", name], 0);
    }
    for (name, path) in [("first", "second"), ("second", "first")] {
        work.run(&["runtime", "expose", name, "--at", path], 0);
    }
    work.run(&["--no-input", "second", "secret"], 0);
    work.run(&["--no-input", "first", "secret"], 3);
}

/// Help comes from the saved documents alone, and nothing an author wrote
/// can pass for a line of ob's or reach the terminal raw.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn the_help_of_an_interface_calls_nothing() {
    let work = Work::new();
    let (origin, seen) = service();
    work.file("tasks.obi", commands(&origin));
    let plain = work.run(&["--help"], 0).out;
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    assert_eq!(work.run(&["--help"], 0).out, plain);
    work.run(&["runtime", "expose", "tasks", "--at", "my tasks"], 0);
    work.run(
        &[
            "runtime",
            "expose",
            "tasks",
            "listTasks",
            "--at",
            "list-tasks",
        ],
        0,
    );
    for args in [&["--help"][..], &["-h"], &["help"], &[]] {
        let page = work.run(args, 0).out;
        assert!(
            page.ends_with("\n\nCommands of registered interfaces:\n  list-tasks   \"listTasks\" of interface:tasks\n  my tasks     every operation of interface:tasks\n"),
            "{page}"
        );
    }
    assert!(work.run(&["--help"], 0).out.starts_with(plain.trim_end()));
    let list = work.run(&["my", "tasks", "--help"], 0).out;
    assert_eq!(work.run(&["help", "my", "tasks"], 0).out, list);
    let from = format!(
        "interface:tasks was registered from {}\n",
        work.path("tasks.obi").display()
    );
    assert!(
        list.starts_with(&format!("The registered interface tasks, which calls itself \"Tasks\"\n{from}\nUsage: ob [ob's options] my tasks [--exact] <command> [options]\n")),
        "{list}"
    );
    assert!(
        list.contains("\n  list-tasks, all-tasks   List the tasks.\n"),
        "{list}"
    );
    assert!(
        list.contains("\nCommands ob cannot call:\n")
            && list.contains("this ob does not support the kind \"example.other\"\n"),
        "{list}"
    );
    assert!(
        list.contains("--timeout") && !list.contains("--native"),
        "{list}"
    );
    assert!(
        !list.contains('\u{1b}') && !list.contains("\nname"),
        "{list}"
    );
    for (args, shown) in [
        (
            &["my", "tasks", "listTasks", "--help"][..],
            "my tasks list-tasks",
        ),
        (&["help", "my", "tasks", "all-tasks"], "my tasks list-tasks"),
        (&["list-tasks", "-h"], "list-tasks"),
        (&["help", "list-tasks"], "list-tasks"),
    ] {
        let page = work.run(args, 0).out;
        assert!(
            page.starts_with(&format!("List the tasks.\n\nUsage: ob [ob's options] {shown} [options]\n\nIt calls \"listTasks\" of interface:tasks.\n{from}")),
            "{page}"
        );
        assert!(
            page.contains("--status <text>    Which ones (required; such as open, done)\n"),
            "{page}"
        );
        assert!(page.contains("--limit <number>\n"), "{page}");
    }
    // An operation ob cannot call has help too, and may have a path.
    let page = work.run(&["my", "tasks", "elsewhere", "-h"], 0).out;
    assert!(page.contains("ob cannot call it: "), "{page}");
    let run = work.run(
        &[
            "runtime",
            "expose",
            "tasks",
            "elsewhere",
            "--at",
            "elsewhere",
        ],
        0,
    );
    assert!(
        run.err.contains("ob cannot call \"elsewhere\": "),
        "{run:?}"
    );
    assert!(seen.try_recv().is_err());
}

/// A refused command sends nothing, ends with 2, and says where the word
/// belongs. Its report is that of ob invoke.
#[test]
fn a_command_ob_cannot_read_is_refused() {
    let work = Work::new();
    work.file("tasks.obi", commands(NOWHERE));
    work.run(
        &["runtime", "register", "tasks", "tasks.obi", "--at", "tasks"],
        0,
    );
    work.run(
        &["runtime", "expose", "tasks", "listTasks", "--at", "find"],
        0,
    );
    for (args, message, hint) in [
        (
            &["tasks"][..],
            "ob tasks needs a command",
            "ob tasks --help lists the commands",
        ),
        (
            &["tasks", "nope"],
            "ob tasks: there is no command \"nope\"",
            "ob tasks --help lists the commands",
        ),
        (
            &["tasks", "list-tasks", "--color", "x"],
            "ob tasks list-tasks: this command has no option \"--color\"",
            "ob tasks list-tasks --help shows its options",
        ),
        (
            &["tasks", "list-tasks", "open"],
            "ob tasks list-tasks: word 1 after the command is not an option. If it is the value of --status, use --status=value",
            "ob tasks list-tasks --help shows its options",
        ),
        (
            &["find", "--status", "open", "--yes"],
            "ob find: this command has no option \"--yes\"",
            "ob's own options go first: ob --yes ... find",
        ),
        (
            &["tasks", "--timeout", "5s", "list-tasks"],
            "ob tasks takes only --exact before the command",
            "ob's own options go first: ob --timeout ... tasks",
        ),
        (
            &["tasks", "--status", "open", "list-tasks"],
            "ob tasks takes only --exact before the command",
            "a command's own options follow it: ob tasks <command> ...",
        ),
        (
            &["help", "tasks", "nope"],
            "ob tasks: there is no command \"nope\"",
            "ob tasks --help lists the commands",
        ),
        (
            &["find"],
            "ob find: missing --status. --input gives an input without this check",
            "ob find --help shows its options",
        ),
    ] {
        let run = work.run(args, 2);
        assert_eq!(
            run.err,
            format!("error: {message}\nhint: {hint}\n"),
            "{args:?}"
        );
        assert_eq!(run.out, "");
    }
    let run = work.run(&["-F", "json", "tasks", "nope"], 2);
    let report: Value = serde_json::from_str(run.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["message"], "ob tasks: there is no command \"nope\"");
    assert_eq!(report["mayHaveTakenEffect"], false);
}

/// The advice about an operation that is not there works for an interface.
#[test]
fn an_unknown_operation_of_an_interface_gets_a_check_that_runs() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    let run = work.run(&["invoke", "interface:tasks", "opne"], 2);
    let hint = "hint: ob show interface:tasks -F json | ob source pull - --check lists ";
    assert!(run.err.contains(hint), "{run:?}");
    let shown = work.run(&["show", "interface:tasks", "-F", "json"], 0).out;
    let check = work.piped(&["source", "pull", "-", "--check"], &shown, 1);
    assert!(check.out.contains("bindings/open.http"), "{check:?}");
}

/// An interface that has no command yet is not taken for one that is not
/// there.
#[test]
fn an_interface_without_commands_says_how_to_get_them() {
    let work = Work::new();
    work.file("tasks.obi", commands(NOWHERE));
    work.run(&["runtime", "register", "idle", "tasks.obi"], 0);
    for args in [&["idle", "now"][..], &["idle"], &["help", "idle"]] {
        assert_eq!(
            work.run(args, 2).err,
            "error: interface:idle is registered, but it has no commands\nhint: ob runtime expose idle --at idle gives it one for each operation\n",
            "{args:?}"
        );
    }
    let run = work.run(&["busy", "now"], 2);
    assert!(run.err.contains("ob has no busy command"), "{run:?}");
    work.run(&["runtime", "expose", "idle", "--at", "idle"], 0);
    work.run(&["idle", "--help"], 0);
}

/// Each name in the list of commands is written as a shell takes it, and what
/// is written there calls the operation.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn every_listed_name_is_a_command() {
    let work = Work::new();
    let (origin, seen) = service();
    let mut tasks: Value = serde_json::from_str(&document(&origin)).unwrap();
    let names = ["-x", "--help", "-", "all rooms", "it's $HOME", "a\nb"];
    tasks["operations"] = json!({});
    tasks["bindings"] = json!({});
    for (at, name) in names.into_iter().enumerate() {
        tasks["operations"][name] = json!({});
        tasks["bindings"][format!("b{at}")] = json!({"operation": name, "source": "api",
            "data": {"path": "/open", "method": "get"}});
    }
    work.file("clash.obi", tasks.to_string());
    let register = ["runtime", "register", "clash", "clash.obi", "--at", "clash"];
    work.run(&register, 0);
    let list = work.run(&["clash", "--help"], 0).out;
    let (_, rows) = list.split_once("\nCommands:\n").unwrap();
    let rows: Vec<_> = rows.lines().take_while(|row| !row.is_empty()).collect();
    assert_eq!(rows.len(), names.len(), "{list}");
    // As a person would: the line goes to a shell, which finds this ob.
    let shell = |line: &str| {
        let mut command = work.ob(&[]);
        let ob = PathBuf::from(command.get_program());
        let mut shell = Command::new(if cfg!(windows) { "pwsh" } else { "/bin/bash" });
        for (name, value) in command.current_dir(work.path("")).get_envs() {
            match value {
                Some(value) => shell.env(name, value),
                None => shell.env_remove(name),
            };
        }
        let path = std::env::var_os("PATH").unwrap();
        let folders = std::iter::once(ob.parent().unwrap().to_owned());
        let path = std::env::join_paths(folders.chain(std::env::split_paths(&path)));
        shell.current_dir(work.path("")).env("PATH", path.unwrap());
        shell.stdin(Stdio::null());
        if cfg!(windows) {
            let line = format!("{line}; exit $LASTEXITCODE");
            shell.args(["-NoProfile", "-NonInteractive", "-Command", &line]);
        } else {
            shell.args(["-c", line]);
        }
        let mut run = Run::of(&[line], shell.output().unwrap(), 0);
        // PowerShell ends each line in its own way.
        run.out = run.out.replace("\r\n", "\n");
        run
    };
    for row in rows {
        let row = row.trim();
        assert_eq!(shell(&format!("ob clash {row}")).out, "[1]\n", "{row}");
        assert!(seen.try_recv().is_ok(), "{row}");
        let page = shell(&format!("ob clash {row} --help")).out;
        let usage = format!("\nUsage: ob [ob's options] clash {row} [options]\n");
        assert!(page.contains(&usage), "{page}");
    }
    // Asking for help calls nothing, whatever the words after it could name.
    assert_eq!(work.run(&["help", "clash", "--"], 0).out, list);
    let page = work.run(&["clash", "--", "--help", "--help"], 0).out;
    for more in [&[][..], &["--"], &["--help"], &["--", "--help"]] {
        let help = [&["help", "clash", "--", "--help"][..], more].concat();
        assert_eq!(work.run(&help, 0).out, page, "{help:?}");
    }
    let expose = ["runtime", "expose", "clash", "--at", "one", "--", "--help"];
    work.run(&expose, 0);
    let page = work.run(&["one", "--help"], 0).out;
    assert_eq!(work.run(&["help", "one", "--"], 0).out, page);
    assert!(seen.try_recv().is_err());
    let run = work.run(&["clash", "-x"], 2);
    assert_eq!(
        run.err,
        "error: ob clash takes only --exact before the command\nhint: -x is also a command: ob clash -- -x\n"
    );
}

/// A damaged record takes only its own commands with it, and no record can
/// take a command of ob or, unseen, one of another interface.
#[test]
fn a_damaged_record_takes_no_other_command() {
    let work = Work::new();
    work.file("tasks.obi", commands(NOWHERE));
    for name in ["good", "bad"] {
        work.run(&["runtime", "register", name, "tasks.obi", "--at", name], 0);
    }
    let whole = fs::read_to_string(work.record("bad")).unwrap();
    // The document alone: its paths are known, and lead to what is wrong.
    fs::write(work.record("bad"), whole.replace("listTasks", "lostTasks")).unwrap();
    let run = work.run(&["bad", "list-tasks", "--status", "open"], 2);
    assert_eq!(
        run.err,
        work.run(&["invoke", "interface:bad", "list-tasks"], 2).err
    );
    assert!(
        run.err.contains("ob runtime remove bad removes it"),
        "{run:?}"
    );
    // The first line: nobody knows its paths.
    fs::write(work.record("bad"), "damaged").unwrap();
    let run = work.run(&["bad", "list-tasks"], 2);
    assert!(
        run.err
            .starts_with("error: ob has no bad command that it can read: ")
            && run
                .err
                .contains("bad.obi is not a valid registration record"),
        "{run:?}"
    );
    work.run(&["good", "--help"], 0);
    work.run(&["validate", "tasks.obi"], 0);
    let run = work.run(
        &["runtime", "expose", "good", "listTasks", "--at", "find"],
        0,
    );
    assert!(
        run.err
            .contains("cannot tell whether the registered interface bad has the same command"),
        "{run:?}"
    );
    // One edited by hand is damaged.
    let edited = whole.replacen(r#"["bad"]"#, r#"["good"]"#, 1);
    assert_ne!(edited, whole);
    fs::write(work.record("bad"), edited).unwrap();
    work.run(&["good", "--help"], 0);
    // With its check made to fit, neither runs where the path is taken, and
    // one that is a command of ob gets nothing.
    for (path, args, code, says) in [
        ("good", &["good", "--help"][..], 2, "so ob runs neither"),
        ("validate", &["validate", "tasks.obi"], 0, ""),
    ] {
        fs::write(work.record("bad"), &whole).unwrap();
        rewrite(&work, "bad", |facts| {
            facts["exposures"][0]["address"] = json!([path]);
        });
        let run = work.run(args, code);
        assert!(run.err.contains(says), "{run:?}");
    }
    assert!(
        work.run(&["validate", "--help"], 0)
            .out
            .contains("ob validate [options]")
    );
}

/// ob bundle changes the document it is given, so for an interface the hint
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
    let hint = "hint: ob show interface:t -F json | ob bundle - > <file> embeds it\n";
    let whole = work.run(&["validate", "interface:t"], 0);
    assert!(whole.err.ends_with(hint), "{whole:?}");
    let value = work.piped(
        &[
            "validate",
            "interface:t",
            "--operation",
            "o",
            "--input",
            "-",
        ],
        "1",
        4,
    );
    assert!(value.err.ends_with(hint), "{value:?}");
}

/// A registered interface is no file, so a file named as its operation is
/// does not make the two look swapped. Swapped ones are still recognized.
#[test]
fn a_file_named_as_an_operation_is_not_the_document() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.file("open", "a file of the person's own");
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    work.run(&["invoke", "interface:tasks", "open", "--preflight"], 0);
    let swapped = work.run(&["invoke", "secret", "interface:tasks"], 2);
    assert!(
        (swapped.err).contains("the document comes first: ob invoke interface:tasks secret"),
        "{swapped:?}"
    );
}

/// A call that stores a sign-in reads the interface while it holds the
/// context store, and removing an interface takes both the other way
/// around, so nothing that reads one may wait for a writer.
#[test]
fn reading_an_interface_waits_for_no_writer() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.file("value.json", r#"{"security":["key"]}"#);
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    let lock = fs::File::options()
        .write(true)
        .open(work.path("config/interfaces/.lock"))
        .unwrap();
    lock.lock().unwrap();
    for args in [
        &["runtime", "list"][..],
        &["runtime", "show", "tasks"],
        &["show", "interface:tasks"],
        &["context", "set", "interface:tasks", "api", "@value.json"],
        &["context", "list"],
        &["invoke", "interface:tasks", "open", "--preflight"],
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
    work.file("config/interfaces/.pending", &whole[..whole.len() / 2]);
    let names = || {
        let list = work.json(&["runtime", "list"]);
        let rows = list["interfaces"].as_array().unwrap().iter();
        rows.map(|row| row["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(), ["first"]);
    work.run(&["runtime", "register", "second", "tasks.obi"], 0);
    assert_eq!(names(), ["first", "second"]);
    assert!(!work.path("config/interfaces/.pending").exists());
    assert_eq!(fs::read(work.record("first")).unwrap(), whole);
    // A copy under another name would share the first one's sign-ins.
    fs::copy(work.record("first"), work.record("copy")).unwrap();
    assert_eq!(names(), ["first", "second"]);
}

/// The bytes of every file ob keeps, by name.
fn kept(work: &Work) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    let mut folders = vec![work.path("config")];
    while let Some(folder) = folders.pop() {
        for item in fs::read_dir(folder).unwrap() {
            let path = item.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                files.push((path.clone(), fs::read(path).unwrap()));
            }
        }
    }
    files.sort();
    files
}
const RESTORE: [&str; 3] = ["runtime", "restore", "documents"];
/// An interface named `documents` that did not come with ob.
fn foreign(work: &Work) {
    work.file("tasks.obi", document(NOWHERE));
    work.run(&["runtime", "register", "documents", "tasks.obi"], 0);
}
/// An interface `mine` with commands below `path`.
fn mine(work: &Work, path: &str) {
    work.file("tasks.obi", document(NOWHERE));
    let register = ["runtime", "register", "mine", "tasks.obi", "--at", path];
    work.run(&register, 0);
}
/// A record of `documents` as an earlier ob left it: another document, with
/// a sign-in stored for it. Gives the registration's ID.
fn earlier(work: &Work) -> String {
    foreign(work);
    let id = rewrite(work, "documents", |facts| {
        facts["origin"] = json!({"type": "bundled", "name": "documents", "distribution": "ob"});
        facts["exposures"] = json!([{"address": ["docs"]}]);
    });
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    work.run(
        &["context", "set", "interface:documents", "api", "@key.json"],
        0,
    );
    id
}
fn id(work: &Work, name: &str) -> String {
    let record = fs::read_to_string(work.record(name)).unwrap();
    let facts: Value = serde_json::from_str(record.lines().next().unwrap()).unwrap();
    facts["id"].as_str().unwrap().to_owned()
}

#[test]
fn an_interface_that_comes_with_ob_is_an_ordinary_one() {
    let work = Work::new();
    // Nothing is there until someone asks for it.
    let list = work.json(&["runtime", "list"]);
    assert_eq!(list["interfaces"], json!([]));
    let without = work.run(&["docs", "validate"], 2);
    assert_eq!(
        without.err,
        "error: ob has no docs command. The interface:documents that comes with ob starts with one\nhint: ob runtime restore documents registers that one\n"
    );
    let restored = work.run(&RESTORE, 0);
    assert_eq!(restored.out, "interface:documents\n");
    assert!(!restored.err.contains("sign-in"), "{restored:?}");
    let shown = work.json(&["runtime", "show", "documents"]);
    assert_eq!(
        shown["interface"]["origin"],
        json!({"type": "bundled", "name": "documents", "distribution": "ob", "current": true})
    );
    assert_eq!(shown["interface"]["commands"], json!([{"path": "docs"}]));
    work.run(&["validate", "interface:documents"], 0);
    let page = work.run(&["docs", "--help"], 0).out;
    assert!(page.contains("validate"), "{page}");
    // Its command and its record go as any other's do.
    let unexpose = ["runtime", "unexpose", "documents", "--at", "docs"];
    work.run(&unexpose, 0);
    work.run(&["docs", "--help"], 2);
    work.run(&["runtime", "remove", "documents"], 0);
    let first = kept(&work);
    assert!(
        first
            .iter()
            .all(|(path, _)| !path.ends_with("documents.obi"))
    );
}

/// The ID is what finds a sign-in, so a restore keeps it, and changes no
/// other registration.
#[test]
fn a_restore_keeps_the_sign_ins_where_the_id_can_be_read() {
    let work = Work::new();
    let was = earlier(&work);
    let copy = [
        "runtime",
        "register",
        "mine",
        "interface:documents",
        "--at",
        "mine",
    ];
    work.run(&copy, 0);
    let more = ["runtime", "expose", "documents", "--at", "more"];
    work.run(&more, 0);
    let others = || {
        let mut files = kept(&work);
        files.retain(|(path, _)| path.file_stem().unwrap() != "documents");
        files
    };
    let before = others();
    // The document alone is damaged.
    let record = fs::read_to_string(work.record("documents")).unwrap();
    let damaged = record.replacen("openbindings", "damaged", 1);
    fs::write(work.record("documents"), &damaged).unwrap();
    let read = work.run(&["validate", "interface:documents"], 2);
    assert!(
        read.err
            .contains("ob runtime restore documents brings back the one that comes with ob"),
        "{read:?}"
    );
    let restored = work.run(&RESTORE, 0);
    let version = "this ob comes with another document than the saved one: version 1 and not 4";
    assert!(restored.err.contains(version), "{restored:?}");
    let aside = work.path("config/interfaces/documents.damaged-1");
    let copy = format!("warning: kept the damaged file as {}\n", aside.display());
    assert!(restored.err.contains(&copy), "{restored:?}");
    assert_eq!(fs::read_to_string(aside).unwrap(), damaged);
    assert_eq!(id(&work, "documents"), was);
    let shown = work.json(&["runtime", "show", "documents"]);
    assert_eq!(
        shown["interface"]["commands"],
        json!([{"path": "docs"}, {"path": "more"}])
    );
    let document = work.run(&["show", "interface:documents"], 0).out;
    assert!(
        document.contains("validate") && !document.contains("secret"),
        "{document}"
    );
    // Still this registration's own. As for any document, no call uses it
    // where the new one has no such source.
    let stored = work.stored();
    assert_eq!(stored, [(format!("interface:id:{was}"), json!(true))]);
    assert_eq!(others(), before);
    // Once more changes nothing but the time.
    let again = work.run(&RESTORE, 0);
    assert!(!again.err.contains("warning"), "{again:?}");
    assert_eq!(id(&work, "documents"), was);
}

/// A file ob cannot open may be whole, and a person's own. ob leaves it, and
/// advises nothing that would lose it.
#[test]
fn a_record_ob_cannot_open_is_not_replaced_or_removed() {
    let work = Work::new();
    foreign(&work);
    let before = kept(&work);
    close(&work.record("documents"));
    let cause = format!("cannot read {}: ", work.record("documents").display());
    for (args, code) in [
        (&RESTORE[..], 2),
        (&["runtime", "restore", "documents", "--yes"], 2),
        (&["runtime", "remove", "documents"], 2),
        (&["show", "interface:documents"], 2),
        (&["docs", "validate"], 2),
        (&["runtime", "list"], 0),
    ] {
        let run = work.run(args, code);
        assert!(run.err.contains(&cause), "{args:?}: {run:?}");
        for advice in ["ob runtime restore", "ob runtime remove"] {
            assert!(!run.err.contains(advice), "{args:?}: {run:?}");
        }
    }
    open(&work.record("documents"));
    assert_eq!(kept(&work), before);
}

/// ob made no folder and no link where a record belongs. It says what is
/// there and how to move it, and neither follows nor removes it.
#[test]
fn a_folder_or_a_link_in_the_place_of_a_record_is_left_alone() {
    let work = Work::new();
    work.run(&RESTORE, 0);
    let record = work.record("documents");
    let whole = fs::read(&record).unwrap();
    let elsewhere = work.path("elsewhere");
    fs::write(&elsewhere, &whole).unwrap();
    for (count, what) in [(1, "a folder"), (2, "a link")] {
        fs::remove_file(&record).unwrap();
        if what == "a folder" {
            fs::create_dir(&record).unwrap();
        } else {
            #[cfg(unix)]
            std::os::unix::fs::symlink(&elsewhere, &record).unwrap();
            #[cfg(windows)]
            std::os::windows::fs::symlink_file(&elsewhere, &record).unwrap();
        }
        let aside = work.path(&format!("config/interfaces/documents.aside-{count}"));
        let (from, to) = (record.display(), aside.display());
        let reason = format!("{what} lies at {from}, where ob keeps the registration in a file");
        let advice = format!("mv {from} {to} moves it aside; then run the command again");
        for (args, code) in [
            (&RESTORE[..], 2),
            (&["runtime", "remove", "documents"], 2),
            (&["show", "interface:documents"], 2),
            (&["runtime", "list"], 0),
        ] {
            let said = work.run(args, code).err;
            assert!(said.contains(&reason) && said.contains(&advice), "{said}");
        }
        let there = fs::symlink_metadata(&record).unwrap();
        assert_eq!(there.is_symlink(), what == "a link");
        assert_eq!(fs::read(&elsewhere).unwrap(), whole);
        // What the hint says to do is enough.
        fs::rename(&record, &aside).unwrap();
        work.run(&RESTORE, 0);
    }
}

#[test]
fn a_restore_without_the_id_takes_no_sign_in() {
    let work = Work::new();
    let was = earlier(&work);
    let whole = fs::read(work.record("documents")).unwrap();
    fs::write(work.record("documents"), "damaged").unwrap();
    let restored = work.run(&RESTORE, 0);
    let aside = work.path("config/interfaces/documents.damaged-1");
    assert!(
        restored.err.contains(&format!(
            "warning: kept the damaged file as {}. {UNCLEAR}. Other commands",
            aside.display()
        )),
        "{restored:?}"
    );
    assert_eq!(fs::read(&aside).unwrap(), b"damaged");
    let again = "a sign-in may have to be given again: ob uses none that was stored for an earlier registration of interface:documents\nhint: ob context set interface:documents <source> - stores one\n";
    assert!(restored.err.contains(again), "{restored:?}");
    let now = id(&work, "documents");
    assert_ne!(now, was);
    assert_eq!(
        work.stored(),
        [(format!("interface:id:{was}"), json!(true))]
    );
    // With the file deleted as well, and not where nothing is lost.
    fs::remove_file(work.record("documents")).unwrap();
    let restored = work.run(&RESTORE, 0);
    assert!(restored.err.contains(again), "{restored:?}");
    assert!(!restored.err.contains("damaged"), "{restored:?}");
    assert_eq!(
        work.stored(),
        [(format!("interface:id:{was}"), json!(true))]
    );
    let restored = work.run(&RESTORE, 0);
    assert!(!restored.err.contains("sign-in"), "{restored:?}");
    // A second one stands beside the first.
    fs::write(work.record("documents"), &whole[..40]).unwrap();
    work.run(&RESTORE, 0);
    assert_eq!(fs::read(&aside).unwrap(), b"damaged");
    let second = work.path("config/interfaces/documents.damaged-2");
    assert_eq!(fs::read(second).unwrap(), whole[..40]);
    let list = work.json(&["runtime", "list"]);
    assert_eq!(list["interfaces"].as_array().unwrap().len(), 1);
    // Removed, it comes back as another registration.
    let now = id(&work, "documents");
    work.run(&["runtime", "remove", "documents"], 0);
    work.run(&RESTORE, 0);
    assert_ne!(id(&work, "documents"), now);
}

#[test]
fn a_restore_takes_nothing_from_another_interface() {
    let work = Work::new();
    foreign(&work);
    let before = kept(&work);
    let refused = work.run(&RESTORE, 3);
    assert!(
        refused
            .err
            .contains("interface:documents is another interface, from ")
            && refused.err.contains("tasks.obi"),
        "{refused:?}"
    );
    assert_eq!(kept(&work), before);
    work.run(&["runtime", "remove", "documents"], 0);
    // A path it starts with, the same or one below it.
    for path in ["docs", "docs check"] {
        mine(&work, path);
        let before = kept(&work);
        let refused = work.run(&RESTORE, 3);
        assert!(
            refused.err.contains("interface:mine") && refused.err.contains(&format!("ob {path}")),
            "{refused:?}"
        );
        assert_eq!(kept(&work), before);
        // Another path is the way on, and the other interface keeps its own.
        assert!(refused.err.contains("--at <path>"), "{refused:?}");
        work.run(&[&RESTORE[..], &["--at", "papers"]].concat(), 0);
        let shown = work.json(&["runtime", "show", "documents"]);
        let commands = &shown["interface"]["commands"];
        assert_eq!(*commands, json!([{"path": "papers"}]));
        work.run(&["runtime", "remove", "documents"], 0);
        work.run(&["runtime", "remove", "mine"], 0);
    }
}

/// The names and commands of what comes with ob are anyone's. ob says that
/// the interface is not that one, and never tells them apart by name.
#[test]
fn anyone_may_use_a_name_or_command_of_what_comes_with_ob() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    let named = work.run(&["runtime", "register", "documents", "tasks.obi"], 0);
    let warning = "warning: interface:documents is not the interface documents that comes with ob, which uses the name documents too\n";
    assert!(named.err.contains(warning), "{named:?}");
    work.run(&["runtime", "register", "mine", "tasks.obi"], 0);
    let exposed = work.run(&["runtime", "expose", "mine", "--at", "docs open"], 0);
    let warning = "warning: interface:mine is not the interface documents that comes with ob, which uses ob docs open too\n";
    assert!(exposed.err.contains(warning), "{exposed:?}");
    let list = work.run(&["runtime", "list"], 0).out;
    assert!(!list.contains("this ob"), "{list}");
    work.run(&["runtime", "remove", "documents"], 0);
    work.run(&["runtime", "remove", "mine"], 0);
    work.run(&RESTORE, 0);
    let list = work.run(&["runtime", "list"], 0).out;
    assert!(list.contains("this ob, as documents"), "{list}");
    rewrite(&work, "documents", |facts| {
        facts["origin"]["distribution"] = json!("another");
    });
    let list = work.run(&["runtime", "list"], 0).out;
    assert!(list.contains("another, as documents"), "{list}");
    let refused = work.run(&RESTORE, 3);
    assert!(refused.err.contains("another interface"), "{refused:?}");
}

/// A whole document gives way to another version only after a yes.
#[test]
fn a_restore_shows_what_differs_and_waits_for_a_yes() {
    let work = Work::new();
    let was = earlier(&work);
    let list = work.run(&["runtime", "list"], 0).out;
    assert!(
        list.contains("another version of ob, as documents"),
        "{list}"
    );
    let before = kept(&work);
    for args in [&RESTORE[..], &[&RESTORE[..], &["--no-input"]].concat()] {
        let refused = work.run(args, 3);
        for part in [
            "this ob comes with another version of interface:documents, and nothing was changed",
            "version 1 instead of 4",
            "adds the operation \"validate\"",
            "has no operation \"secret\"",
            "\"bindings\"",
            "ob runtime restore documents --yes puts it in place",
        ] {
            assert!(refused.err.contains(part), "{part}: {refused:?}");
        }
        assert_eq!(kept(&work), before);
    }
    work.run(&[&RESTORE[..], &["--yes"]].concat(), 0);
    assert_eq!(id(&work, "documents"), was);
    assert_eq!(
        work.stored(),
        [(format!("interface:id:{was}"), json!(true))]
    );
}

/// With its first line damaged a record keeps no path, and gives its ID only
/// where it says that it is this interface and no other record has it.
#[test]
fn a_restore_reads_no_more_of_a_damaged_record_than_it_can_trust() {
    let work = Work::new();
    let was = earlier(&work);
    let whole = fs::read_to_string(work.record("documents")).unwrap();
    let damaged = whole.replacen("\"docs\"", "\"evil\"", 1);
    assert_ne!(damaged, whole);
    fs::write(work.record("documents"), &damaged).unwrap();
    let restored = work.run(&RESTORE, 0);
    let aside = work.path("config/interfaces/documents.damaged-1");
    assert!(
        restored
            .err
            .contains("Other commands it gave the interface are not restored"),
        "{restored:?}"
    );
    assert_eq!(fs::read_to_string(aside).unwrap(), damaged);
    assert_eq!(id(&work, "documents"), was);
    let shown = work.json(&["runtime", "show", "documents"]);
    assert_eq!(shown["interface"]["commands"], json!([{"path": "docs"}]));
    // Another record has the ID too.
    beside(&work, "documents", "copy", &damaged);
    fs::write(work.record("documents"), &damaged).unwrap();
    work.run(&RESTORE, 0);
    assert_ne!(id(&work, "documents"), was);
    work.run(&["runtime", "remove", "copy"], 0);
    work.run(&["runtime", "remove", "documents"], 0);
    // A person's own is theirs, damaged or not.
    foreign(&work);
    let own = fs::read_to_string(work.record("documents")).unwrap();
    let own = own
        .replacen("2026", "2025", 1)
        .replacen("Tasks", "Tusks", 1);
    fs::write(work.record("documents"), &own).unwrap();
    let refused = work.run(&RESTORE, 3);
    assert!(
        refused.err.contains("its registration is damaged"),
        "{refused:?}"
    );
    assert_eq!(fs::read_to_string(work.record("documents")).unwrap(), own);
}

/// Each byte of a record's first line and its end, one at a time, as another and
/// as the end of a line. `begin` makes the folder to damage, one for each thread.
fn with_each_byte_damaged(begin: impl Fn() -> Work + Sync, then: impl Fn(&Work, &str) + Sync) {
    const THREADS: usize = 8;
    thread::scope(|scope| {
        for thread in 0..THREADS {
            let (begin, then) = (&begin, &then);
            scope.spawn(move || {
                let work = begin();
                let path = work.record("documents");
                let record = fs::read(&path).unwrap();
                let end = record.iter().position(|&byte| byte == b'\n').unwrap();
                let whole = kept(&work);
                // A copy of the file is as closed to other users as the file.
                let aside = work.path("aside");
                fs::copy(&path, &aside).unwrap();
                let damages = (0..=end).flat_map(|at| [(at, record[at] ^ 1), (at, b'\n')]);
                let damages = damages.filter(|&(at, byte)| record[at] != byte);
                for (at, byte) in damages.skip(thread).step_by(THREADS) {
                    for (left, _) in kept(&work) {
                        if whole.iter().all(|(path, _)| *path != left) {
                            fs::remove_file(left).unwrap();
                        }
                    }
                    if !path.exists() {
                        fs::copy(&aside, &path).unwrap();
                    }
                    for (path, bytes) in &whole {
                        fs::write(path, bytes).unwrap();
                    }
                    let mut damaged = record.clone();
                    damaged[at] = byte;
                    fs::write(&path, &damaged).unwrap();
                    let what = String::from_utf8_lossy(&damaged[..=end]).into_owned();
                    then(&work, &what);
                }
            });
        }
    });
}
/// The command that the first hint of a failed one names, up to what it does.
fn advised(run: &Run) -> Vec<String> {
    let hint = run
        .err
        .lines()
        .find_map(|line| line.strip_prefix("hint: ob "));
    let words = hint.unwrap_or_else(|| panic!("{run:?}")).split(' ');
    words.take(3).map(str::to_owned).collect()
}

/// What a failed call advises works, whichever character of the record is
/// damaged, and touches nothing else. Where a stored sign-in is left behind, it
/// says so.
#[test]
fn a_restore_works_whichever_character_is_damaged() {
    let begin = || {
        let work = Work::new();
        earlier(&work);
        let copy = [
            "runtime",
            "register",
            "mine",
            "interface:documents",
            "--at",
            "mine",
        ];
        work.run(&copy, 0);
        work.run(&["context", "set", "interface:mine", "api", "@key.json"], 0);
        work
    };
    let others = |work: &Work| {
        let mut files = kept(work);
        files.retain(|(path, _)| path.file_stem().unwrap() != "documents");
        files
    };
    with_each_byte_damaged(begin, |work, what| {
        let (was, before) = (work.stored(), others(work));
        for failed in [&["runtime", "show", "documents"][..], &["docs", "check"]] {
            let command = advised(&work.run(failed, 2));
            assert_eq!(command, RESTORE, "{what}");
        }
        let restored = work.run(&RESTORE, 0);
        assert_eq!(others(work), before, "{what}");
        assert!(!restored.err.contains(UNCLEAR), "{what}: {restored:?}");
        let now = format!("interface:id:{}", id(work, "documents"));
        let kept = was.iter().any(|(key, _)| *key == now);
        let says = restored
            .err
            .contains("a sign-in may have to be given again");
        assert_eq!(says, !kept, "{what}: {restored:?}");
    });
}

const UNCLEAR: &str = "ob could not tell whose it was, so it may have been your own";
/// A record that no longer says whose it was gives way to a person who names it.
/// The file stays, and ob claims to know nothing of it, before or after.
#[test]
fn a_restore_says_where_it_cannot_tell_whose_a_record_was() {
    let work = Work::new();
    foreign(&work);
    let path = work.record("documents");
    let whole = fs::read_to_string(&path).unwrap();
    let cut = &whole[..whole.find("\"origin\"").unwrap()];
    for (count, record) in (1..).zip(["", "broken", cut]) {
        fs::write(&path, record).unwrap();
        let shown = work.run(&["runtime", "show", "documents"], 2);
        assert!(
            shown.err.contains("ob cannot tell whose this one was"),
            "{shown:?}"
        );
        let docs = work.run(&["docs", "check"], 2);
        for refused in [&shown, &docs] {
            assert_eq!(advised(refused), RESTORE);
            assert!(!refused.err.contains("brings back"), "{refused:?}");
        }
        let restored = work.run(&RESTORE, 0);
        let aside = work.path(&format!("config/interfaces/documents.damaged-{count}"));
        let says = format!("kept the damaged file as {}. {UNCLEAR}", aside.display());
        assert!(restored.err.contains(&says), "{restored:?}");
        assert_eq!(fs::read_to_string(aside).unwrap(), record);
    }
}

/// A document that a person registered under the name stays, wherever its record
/// is damaged, and no failed call advises to restore over it.
#[test]
fn a_persons_own_is_never_restored_over() {
    let from_a_file = || {
        let work = Work::new();
        foreign(&work);
        work
    };
    // What the document says of itself is no word of ob's.
    let bundled = "{\"x-made\":{\"type\":\"bundled\",\"distribution\":\"ob\"},";
    let from_a_pipe = || {
        let work = Work::new();
        work.piped(
            &["runtime", "register", "documents", "-"],
            &document(NOWHERE).replacen('{', bundled, 1),
            0,
        );
        work
    };
    for begin in [&from_a_file as &(dyn Fn() -> Work + Sync), &from_a_pipe] {
        with_each_byte_damaged(begin, |work, what| {
            let before = kept(work);
            let docs = work.run(&["docs", "check"], 2);
            assert!(!docs.err.contains("runtime restore"), "{what}: {docs:?}");
            work.run(&RESTORE, 3);
            assert_eq!(kept(work), before, "{what}");
            let command = advised(&work.run(&["runtime", "show", "documents"], 2));
            assert_eq!(command, ["runtime", "remove", "documents"], "{what}");
            let command: Vec<_> = command.iter().map(String::as_str).collect();
            work.run(&command, 0);
        });
    }
}

/// An interface that has a command above or below one it starts with keeps
/// its own, and the restore says what it left out.
#[test]
fn a_restore_leaves_out_a_command_that_its_own_ones_cover() {
    let work = Work::new();
    work.run(&RESTORE, 0);
    work.run(&["runtime", "unexpose", "documents", "--at", "docs"], 0);
    let own = [
        "runtime",
        "expose",
        "documents",
        "validate",
        "--at",
        "docs check",
    ];
    work.run(&own, 0);
    let restored = work.run(&RESTORE, 0);
    assert!(
        restored.err.contains(
            "left out ob docs, since ob docs check leads to \"validate\" of interface:documents"
        ),
        "{restored:?}"
    );
    let shown = work.json(&["runtime", "show", "documents"]);
    assert_eq!(
        shown["interface"]["commands"],
        json!([{"path": "docs check", "operation": "validate"}])
    );
}

#[test]
fn a_restore_goes_on_beside_a_record_ob_cannot_read() {
    let work = Work::new();
    mine(&work, "docs");
    let mine = fs::read(work.record("mine")).unwrap();
    fs::write(work.record("mine"), "damaged").unwrap();
    // What a stopped write leaves is in nobody's way.
    work.file("config/interfaces/.pending", "half");
    let restored = work.run(&RESTORE, 0);
    assert!(
        restored
            .err
            .contains("cannot tell whether the registered interface mine has the same command"),
        "{restored:?}"
    );
    assert!(!work.path("config/interfaces/.pending").exists());
    assert_eq!(fs::read(work.record("mine")).unwrap(), b"damaged");
    work.run(&["docs", "--help"], 0);
    // Readable again, both claim the path, so neither has it.
    fs::write(work.record("mine"), mine).unwrap();
    let both = work.run(&["docs", "--help"], 2);
    assert!(
        both.err.contains("so ob runs neither")
            && both.err.contains("interface:mine")
            && both.err.contains("interface:documents"),
        "{both:?}"
    );
}

#[test]
fn a_restore_names_a_folder_it_cannot_use() {
    let work = Work::new();
    work.run(&RESTORE, 0);
    fs::remove_dir_all(work.path("config/interfaces")).unwrap();
    work.file("config/interfaces", "no folder");
    let refused = work.run(&RESTORE, 2);
    let folder = work.path("config/interfaces");
    assert!(
        refused.err.contains(&folder.display().to_string()),
        "{refused:?}"
    );
    assert_eq!(fs::read(folder).unwrap(), b"no folder");
}

/// Calls an operation of `interface:runtime` by the command its binding names. ob
/// itself says that the answer is one that the operation declares.
fn answer(work: &Work, operation: &str, input: Value) -> Value {
    let out = work
        .piped(&["runtime", "call", operation], &input.to_string(), 0)
        .out;
    let schema = [
        "validate",
        "interface:runtime",
        "--operation",
        operation,
        "--output",
        "-",
    ];
    work.piped(&schema, &out, 0);
    serde_json::from_str(&out).unwrap()
}
/// The code of each problem of a refusal, with the interface and the path.
fn problems(answer: &Value) -> Vec<(&str, Option<&str>, Option<&str>)> {
    assert_eq!(answer["outcome"], "refused", "{answer}");
    let problems = answer["problems"].as_array().unwrap().iter();
    problems
        .map(|problem| {
            (
                problem["code"].as_str().unwrap(),
                problem["interface"].as_str(),
                problem["address"].as_str(),
            )
        })
        .collect()
}

/// It is part of ob, so nothing in ob's folder can take it away, and no
/// command changes it.
#[test]
fn the_runtimes_own_obi_is_always_there() {
    let work = Work::new();
    work.file("config", "no folder");
    let runtime = work
        .run(&["show", "interface:runtime", "-F", "json"], 0)
        .out;
    work.run(&["validate", "interface:runtime"], 0);
    let work = Work::new();
    work.run(
        &["validate", "interface:runtime", "--kinds", "--examples"],
        0,
    );
    work.file("tasks.obi", document(NOWHERE));
    let register = work.run(&["runtime", "register", "runtime", "tasks.obi"], 2);
    assert!(
        register
            .err
            .contains("ob keeps the name runtime for itself")
    );
    work.run(&["runtime", "remove", "runtime"], 0);
    work.run(&["runtime", "restore", "runtime"], 2);
    assert_eq!(work.json(&["runtime", "list"])["interfaces"], json!([]));
    assert_eq!(
        work.run(&["show", "interface:runtime", "-F", "json"], 0)
            .out,
        runtime
    );
    let unknown = work.run(&["runtime", "call", "nothing"], 2);
    assert!(unknown.err.contains("answers no operation \"nothing\""));
    let page = work.run(&["runtime", "--help"], 0).out;
    assert!(!page.contains("  call "), "{page}");
}

#[test]
fn a_program_registers_and_removes_through_the_runtime() {
    let work = Work::new();
    let empty = answer(&work, "listInterfaces", json!(null));
    let nothing = json!({"interfaces": [], "unreadable": [], "warnings": []});
    assert_eq!(empty, nothing);
    let text = document(NOWHERE);
    let given = json!({"name": "tasks", "document": text});
    let registered = answer(&work, "registerInterface", given.clone());
    assert_eq!(registered["outcome"], "registered");
    assert_eq!(registered["warnings"], json!([]));
    let interface = &registered["interface"];
    assert_eq!(interface["name"], "tasks");
    assert_eq!(interface["digest"], digest(&text));
    // It has no command, and nothing says where it came from.
    assert_eq!(interface["exposures"], json!([]));
    assert_eq!(interface.get("origin"), None);
    assert_eq!(interface["suppliedBy"], "call");
    let shown = work.json(&["runtime", "show", "tasks"]);
    assert_eq!(shown["interface"]["origin"], json!({"type": "supplied"}));
    assert_eq!(
        work.run(&["show", "interface:tasks", "-F", "json"], 0).out,
        text
    );
    let list = answer(&work, "listInterfaces", json!(null));
    assert_eq!(list["interfaces"], json!([interface]));
    // Every reason at once, and nothing changed.
    let before = kept(&work);
    let again = answer(&work, "registerInterface", given);
    assert_eq!(problems(&again), [("name-taken", Some("tasks"), None)]);
    for (name, document, codes) in [
        (
            "Tasks",
            "{}",
            &["name-not-allowed", "document-not-accepted"][..],
        ),
        ("runtime", &text, &["name-not-allowed"]),
        ("tasks", "no JSON", &["name-taken", "document-not-accepted"]),
        (
            "other",
            r#"{"openbindings":"9.0.0","operations":{}}"#,
            &["document-not-accepted"],
        ),
    ] {
        let given = json!({"name": name, "document": document});
        let refused = answer(&work, "registerInterface", given);
        let found: Vec<_> = problems(&refused).iter().map(|problem| problem.0).collect();
        assert_eq!(found, codes, "{refused}");
    }
    for input in ["{}", "[]", r#"{"name":1,"document":""}"#, "", "{"] {
        work.piped(&["runtime", "call", "registerInterface"], input, 2);
    }
    assert_eq!(kept(&work), before);
    // What is stored for it goes with it, as with the command.
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    work.run(
        &["context", "set", "interface:tasks", "api", "@key.json"],
        0,
    );
    let name = json!({"name": "tasks"});
    let removed = answer(&work, "removeInterface", name.clone());
    let done = |outcome: &str, too: bool| json!({"outcome": outcome, "contextRemoved": too, "warnings": []});
    assert_eq!(removed, done("removed", true));
    assert!(work.stored().is_empty());
    let absent = answer(&work, "removeInterface", name);
    assert_eq!(absent, done("absent", false));
}

#[test]
fn a_program_reads_one_interface_and_changes_its_commands() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    let name = json!({"name": "tasks"});
    for none in [&name, &json!({"name": "No Name"})] {
        assert_eq!(answer(&work, "getInterface", none.clone()), json!(null));
        let given = json!({"name": none["name"], "exposure": {"address": "tasks"}});
        let taken = json!({"name": none["name"], "address": "tasks"});
        for (operation, input) in [("exposeInterface", given), ("removeExposure", taken)] {
            let refused = answer(&work, operation, input);
            let one = ("unknown-interface", none["name"].as_str(), None);
            assert_eq!(problems(&refused), [one]);
        }
    }
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    let one = answer(&work, "getInterface", name.clone());
    let list = answer(&work, "listInterfaces", json!(null));
    assert_eq!(one, json!({"interface": list["interfaces"][0]}));

    let expose = |address: &str, operation: Option<&str>| {
        let mut exposure = json!({"address": address});
        if let Some(operation) = operation {
            exposure["operation"] = json!(operation);
        }
        let input = json!({"name": "tasks", "exposure": exposure});
        answer(&work, "exposeInterface", input)
    };
    let all = json!([{"address": "tasks"}]);
    for already in [false, true] {
        let exposed = expose("tasks", None);
        assert_eq!(exposed["outcome"], "exposed", "{exposed}");
        assert_eq!(exposed["already"], already);
        assert_eq!(exposed["interface"]["exposures"], all);
    }
    // Each is refused as the command refuses it, and changes nothing.
    let before = kept(&work);
    for (address, operation, code) in [
        ("Tasks", None, "address-not-valid"),
        ("runtime now", None, "address-not-allowed"),
        ("login", None, "address-not-allowed"),
        ("tasks more", None, "address-taken"),
        ("other", Some("nothing"), "unknown-operation"),
    ] {
        let refused = expose(address, operation);
        assert_eq!(problems(&refused)[0].0, code, "{refused}");
        let mut command = vec!["runtime", "expose", "tasks", "--at", address];
        command.extend(operation);
        let same = work.ob(&command).output().unwrap();
        let said = String::from_utf8(same.stderr).unwrap();
        let message = refused["problems"][0]["message"].as_str().unwrap();
        assert!(said.starts_with(&format!("error: {message}")), "{said}");
        assert_eq!(kept(&work), before);
    }
    let take = |address: &str| {
        let input = json!({"name": "tasks", "address": address});
        answer(&work, "removeExposure", input)
    };
    assert_eq!(problems(&take("Tasks"))[0].0, "address-not-valid");
    let took = |outcome: &str| json!({"outcome": outcome, "warnings": []});
    assert_eq!(take("other"), took("absent"));
    assert_eq!(kept(&work), before);
    assert_eq!(take("tasks"), took("removed"));
    let one = answer(&work, "getInterface", name);
    assert_eq!(one["interface"]["exposures"], json!([]));
}

/// The commands ask for less than they give, so nothing tells a person less
/// than it tells a program.
#[test]
fn a_program_gets_the_advice_that_a_person_gets() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    fs::write(work.path("config/interfaces/Not Mine.obi"), "x").unwrap();
    beside(&work, "tasks", "broken", "no record");
    let person = work.run(&["runtime", "list"], 0);
    let list = answer(&work, "listInterfaces", json!(null));
    let (stray, broken) = (&list["warnings"][0], &list["unreadable"][0]);
    assert_eq!(broken["name"], "broken");
    for of in [stray, broken] {
        let message = of["message"].as_str().unwrap();
        assert!(person.err.contains(message), "{message}: {person:?}");
        for hint in of["hints"].as_array().unwrap() {
            let hint = hint.as_str().unwrap();
            assert!(person.err.contains(hint), "{hint}: {person:?}");
        }
    }
    // What the operation fails with, the command says too, once.
    let failed = work.piped(
        &["runtime", "call", "getInterface"],
        r#"{"name":"broken"}"#,
        2,
    );
    assert!(failed.err.contains("ERR_DOCUMENT_UNREADABLE"), "{failed:?}");
    for json in [&[][..], &["-F", "json"]] {
        let shown = work.run(&[&["runtime", "show", "broken"], json].concat(), 2);
        assert_eq!((&*shown.out, &shown.err), ("", &failed.err));
    }
}

#[test]
fn a_program_restores_through_the_runtime() {
    let work = Work::new();
    let all = answer(&work, "listBundledInterfaces", json!(null));
    let carried = &all["interfaces"][0];
    assert_eq!(carried["exposures"], json!([{"address": "docs"}]));
    let name = json!({"name": "documents"});
    let shipped = answer(&work, "getBundledInterface", name.clone());
    assert_eq!(&shipped["interface"], carried);
    let text = shipped["document"].as_str().unwrap();
    assert_eq!(carried["digest"], digest(text));
    let none = json!({"name": "nothing"});
    assert_eq!(
        answer(&work, "getBundledInterface", none.clone()),
        json!(null)
    );
    let unknown = answer(&work, "restoreBundledInterface", none);
    assert_eq!(
        problems(&unknown),
        [("unknown-interface", Some("nothing"), None)]
    );

    let restored = answer(&work, "restoreBundledInterface", name.clone());
    assert_eq!(restored["sameRegistration"], false);
    assert_eq!(restored["interface"]["bundled"], "documents");
    assert_eq!(restored["interface"]["exposures"], carried["exposures"]);
    assert_eq!(
        work.run(&["show", "interface:documents", "-F", "json"], 0)
            .out,
        text
    );
    let again = answer(&work, "restoreBundledInterface", name.clone());
    assert_eq!(again["sameRegistration"], true);

    // Another version gives way only by its digest.
    let work = Work::new();
    let was = earlier(&work);
    let before = kept(&work);
    let other = json!({"name": "documents", "replacing": digest("another")});
    for input in [name.clone(), other] {
        let refused = answer(&work, "restoreBundledInterface", input);
        assert_eq!(
            problems(&refused),
            [("another-version", Some("documents"), None)]
        );
        assert_eq!(kept(&work), before);
    }
    // The schema has no such member, so nothing is guessed from the others.
    let misspelt = json!({"name": "documents", "replacng": digest("another")}).to_string();
    let call = ["runtime", "call", "restoreBundledInterface"];
    let refused = work.piped(&call, &misspelt, 2);
    let said = "error: the input is not what restoreBundledInterface takes\n";
    assert!(refused.err.starts_with(said), "{refused:?}");
    assert_eq!(kept(&work), before);
    let list = answer(&work, "listInterfaces", json!(null));
    let saved = &list["interfaces"][0]["digest"];
    let input = json!({"name": "documents", "replacing": saved});
    let restored = answer(&work, "restoreBundledInterface", input);
    assert_eq!(restored["sameRegistration"], true);
    assert_eq!(id(&work, "documents"), was);

    // Its command is another's, or its name is.
    let work = Work::new();
    mine(&work, "docs");
    let refused = answer(&work, "restoreBundledInterface", name.clone());
    assert_eq!(
        problems(&refused),
        [("address-taken", Some("mine"), Some("docs"))]
    );
    let work = Work::new();
    foreign(&work);
    let refused = answer(&work, "restoreBundledInterface", name);
    assert_eq!(
        problems(&refused),
        [("name-taken", Some("documents"), None)]
    );
}

/// A record that cannot be read is named, and the others are still listed. One
/// that ob cannot open is neither replaced nor removed.
#[test]
fn the_runtime_names_a_record_it_cannot_use() {
    let work = Work::new();
    mine(&work, "mine");
    work.run(&RESTORE, 0);
    close(&work.record("documents"));
    let list = answer(&work, "listInterfaces", json!(null));
    assert_eq!(list["interfaces"].as_array().unwrap().len(), 1);
    assert_eq!(list["unreadable"][0]["name"], "documents");
    for operation in ["restoreBundledInterface", "removeInterface"] {
        let refused = answer(&work, operation, json!({"name": "documents"}));
        assert_eq!(
            problems(&refused),
            [("record-not-usable", Some("documents"), None)]
        );
    }
    open(&work.record("documents"));
    work.run(&["show", "interface:documents"], 0);
}

/// Puts another program called `ob` in `bin`, which answers in its own way.
fn decoy(work: &Work) {
    fs::create_dir(work.path("bin")).unwrap();
    let answer = r#"{"conclusion":"decoy"}"#;
    #[cfg(unix)]
    {
        let script = format!("#!/bin/sh\n/bin/cat > /dev/null\necho '{answer}'\n");
        work.file("bin/ob", script);
        programs::executable(&work.path("bin/ob"));
    }
    #[cfg(windows)]
    {
        let bin = work.path("bin");
        let lines = ["ob", bin.to_str().unwrap(), "says", answer];
        programs::install_script(&work.path("bin/ob.exe"), &lines);
    }
}

/// ob invoke runs the ob it is, whatever `ob` is first in PATH, for the
/// documents that ob ships and nobody changed. Any other names a program.
#[test]
fn a_shipped_document_is_run_by_the_ob_that_ships_it() {
    let work = Work::new();
    decoy(&work);
    let invoke = |document: &str, operation: &str, input: Option<Value>, code| {
        let mut call = work.ob(&["invoke", document, operation, "--no-input"]);
        call.env("PATH", work.path("bin"));
        call.args(
            input
                .iter()
                .flat_map(|input| ["--input".to_owned(), input.to_string()]),
        );
        Run::of(&[document, operation], call.output().unwrap(), code)
    };
    let value = |run: Run| serde_json::from_str::<Value>(&run.out).unwrap();
    let checked = json!({"document": document(NOWHERE)});
    let conclusion = |document: &str, operation: &str| {
        value(invoke(document, operation, Some(checked.clone()), 0))["conclusion"].clone()
    };

    let restored = invoke(
        "interface:runtime",
        "restoreBundledInterface",
        Some(json!({"name": "documents"})),
        0,
    );
    assert_eq!(value(restored)["outcome"], "restored");
    let list = value(invoke("interface:runtime", "listInterfaces", None, 0));
    assert_eq!(list["interfaces"][0]["name"], "documents");
    assert_eq!(
        conclusion("interface:runtime", "validateDocument"),
        "conformant"
    );
    assert_eq!(conclusion("interface:documents", "validate"), "conformant");
    // A copy under another name is the same document of ob's.
    work.run(&["runtime", "register", "copy", "interface:documents"], 0);
    assert_eq!(conclusion("interface:copy", "validate"), "conformant");

    // The same bytes from a file, and a changed document that says it came
    // with ob, name the program that PATH has.
    let text = work
        .run(&["show", "interface:documents", "-F", "json"], 0)
        .out;
    work.file("mine.obi", &text);
    work.run(&["runtime", "register", "mine", "mine.obi"], 0);
    assert_eq!(conclusion("interface:mine", "validate"), "decoy");
    assert_eq!(conclusion("mine.obi", "validate"), "decoy");
    assert!(text.contains("The document's text"));
    let edited = text.replacen("The document's text", "My text", 1);
    work.file("mine.obi", edited);
    work.run(&["runtime", "remove", "mine"], 0);
    work.run(&["runtime", "register", "mine", "mine.obi"], 0);
    rewrite(&work, "mine", |facts| {
        facts["origin"] = json!({"type": "bundled", "name": "documents", "distribution": "ob"});
    });
    assert_eq!(conclusion("interface:mine", "validate"), "decoy");

    // One that a call registered is nobody's own, so ob asks first.
    let given = json!({"name": "called", "document": text});
    let registered = invoke("interface:runtime", "registerInterface", Some(given), 0);
    assert_eq!(value(registered)["outcome"], "registered");
    let asked = invoke("interface:called", "validate", Some(checked.clone()), 3);
    let question = "interface:called, which a call registered, runs a program on this computer:";
    assert!(asked.err.contains(question), "{asked:?}");
}

/// What ob keeps under a name is an interface, and an application is a program
/// that uses one. No name that a program reads says otherwise.
#[test]
fn no_public_name_calls_an_interface_an_application() {
    fn members(value: &Value, names: &mut Vec<String>) {
        match value {
            Value::Object(all) => all.iter().for_each(|(name, value)| {
                names.push(name.clone());
                members(value, names);
            }),
            Value::Array(all) => all.iter().for_each(|value| members(value, names)),
            _ => {}
        }
    }
    let work = Work::new();
    // The keys of operations and schemas, and every member they describe.
    let runtime = work
        .run(&["show", "interface:runtime", "-F", "json"], 0)
        .out;
    // A code of a refusal is a word of a description there.
    assert!(!runtime.contains("-application"), "{runtime}");
    let mut names = vec![];
    members(&serde_json::from_str(&runtime).unwrap(), &mut names);
    let reports = Path::new(env!("CARGO_MANIFEST_DIR")).join("schemas/reports/1");
    for report in fs::read_dir(reports).unwrap() {
        let report = report.unwrap();
        names.push(report.file_name().into_string().unwrap());
        let schema = fs::read_to_string(report.path()).unwrap();
        members(&serde_json::from_str(&schema).unwrap(), &mut names);
    }
    let codes = work.run(&["help", "interfaces"], 0).out;
    names.extend(
        (codes
            .split_whitespace()
            .filter(|word| word.starts_with("ERR_")))
        .map(Into::into),
    );
    work.file("tasks.obi", document(NOWHERE));
    names.push(
        work.run(&["runtime", "register", "tasks", "tasks.obi"], 0)
            .out,
    );
    for name in [
        "listInterfaces",
        "interfaces",
        "ERR_REGISTERED_INTERFACE",
        "interface:tasks\n",
    ] {
        assert!(names.iter().any(|one| one == name), "{name}");
    }
    names.retain(|name| name.to_lowercase().contains("application"));
    assert!(names.is_empty(), "{names:?}");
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
    let given = json!({"name": "called", "document": document(NOWHERE)});
    answer(&work, "registerInterface", given);
    let called = work
        .run(&["runtime", "show", "called", "-F", "json"], 0)
        .out;
    let restored = (work.run(&[&RESTORE[..], &["-F", "json"]].concat(), 0)).out;
    let listed = work.run(&["runtime", "list", "-F", "json"], 0).out;
    let uri = |name: &str| format!("https://example.test/reports/1/{name}.json");
    let resources = ExternalSchemas::new(
        [
            (
                "interface",
                include_str!("../schemas/reports/1/interface.json"),
            ),
            (
                "interface-list",
                include_str!("../schemas/reports/1/interface-list.json"),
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
        ("interface", registered),
        ("interface", shown),
        ("interface", called),
        ("interface", restored),
        ("interface-list", listed),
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

/// The digest that a refused update offers.
fn offered(refused: &Run) -> String {
    let (_, rest) = refused.err.split_once("--accept ").unwrap();
    rest.split(' ').next().unwrap().to_owned()
}

/// Another version of a document is shown, and changes nothing by that.
#[test]
fn an_update_shows_what_it_would_change() {
    const UPDATE: [&str; 3] = ["runtime", "update", "acme"];
    let work = Work::new();
    let old = commands(NOWHERE);
    work.file("tasks.obi", &old);
    let register = ["runtime", "register", "acme", "tasks.obi", "--at", "acme"];
    work.run(&register, 0);
    let expose = ["runtime", "expose", "acme", "broken", "--at", "mend"];
    work.run(&expose, 0);
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
    let before = kept(&work);
    let same = work.run(&UPDATE, 0);
    let place = work.path("tasks.obi");
    let nothing = format!(
        "nothing differs: interface:acme is what {} has\n",
        place.display()
    );
    assert_eq!((&*same.out, &*same.err), ("interface:acme\n", &*nothing));

    // `list-tasks` is another operation, `secret` calls another path, `broken`
    // is gone, and the key goes to a second place in another header.
    let mut new: Value = serde_json::from_str(&old).unwrap();
    let operations = new["operations"].as_object_mut().unwrap();
    operations.remove("broken");
    operations.remove("listTasks");
    operations.insert("list-tasks".into(), json!({}));
    let bindings = new["bindings"].as_object_mut().unwrap();
    bindings.remove("broken.http");
    let mut list = bindings.remove("listTasks.http").unwrap();
    list["operation"] = json!("list-tasks");
    list["data"].as_object_mut().unwrap().remove("input");
    bindings.insert("list.http".into(), list);
    bindings["secret.http"]["data"]["path"] = json!("/open");
    let api = &mut new["sources"]["api"]["data"]["document"];
    api["servers"] = json!([{"url": NOWHERE}, {"url": "http://127.0.0.1:8"}]);
    api["components"]["securitySchemes"]["key"]["name"] = json!("X-Other");
    api["paths"]["/open"]["get"]["security"] = json!([{"key": []}]);
    work.file("new.obi", new.to_string());
    let update = [&UPDATE[..], &["new.obi"]].concat();
    let refused = work.run(&update, 3);
    for part in [
        "error: interface:acme would change, and nothing was changed (ERR_REGISTERED_INTERFACE)",
        "new.obi, and not",
        "calls \"list-tasks\" now, which calls GET /open, and not \"listTasks\" (ob acme list-tasks). It can use a sign-in you gave",
        "calls \"secret\" in another way: GET /secret becomes GET /open; the binding \"secret.http\" has path \"/open\", and not \"/secret\" (ob acme secret)",
        "calls an address it did not: \"http://127.0.0.1:8/\", for the source \"api\"\n",
        "the sign-in for the source \"api\" stays in use; ob will ask for one for http://127.0.0.1:8\n",
        "sends \"key\" of the source \"api\" in the header \"X-Other\", and not in the header \"X-Key\"",
        "ob mend stays and leads to nothing, since \"broken\" is gone",
        "no longer has \"broken\" (ob acme broken, ob mend)",
        "hint: ob runtime update acme new.obi --accept sha256:",
    ] {
        assert!(refused.err.contains(part), "{part}: {}", refused.err);
    }
    assert_eq!(kept(&work), before);
    // The digest is the same each time, and for this change alone.
    assert_eq!(work.run(&update, 3), refused);
    let digest = offered(&refused);
    let accept =
        |digest: &str, code| work.run(&[&update[..], &["--accept", digest]].concat(), code);
    let other = accept(&format!("sha256:{}", "0".repeat(64)), 3);
    assert!(
        other.err.contains("--accept is for another update"),
        "{other:?}"
    );
    work.file("new.obi", format!("{new} "));
    let changed = accept(&digest, 3);
    assert_ne!(offered(&changed), digest);
    assert_eq!(kept(&work), before);

    // A key that would go into the address is asked for again.
    let mut moved: Value = serde_json::from_str(&old).unwrap();
    let schemes = &mut moved["sources"]["api"]["data"]["document"]["components"]["securitySchemes"];
    schemes["key"]["in"] = json!("query");
    work.file("new.obi", moved.to_string());
    let refused = work.run(&update, 3);
    let part = "the sign-in for the source \"api\" is not used";
    assert!(refused.err.contains(part), "{refused:?}");
    work.file("new.obi", "{\"openbindings\": \"0.2.0\"}");
    let refused = work.run(&update, 3);
    assert!(
        refused.err.contains("ERR_DOCUMENT_NON_CONFORMANT"),
        "{refused:?}"
    );
    assert_eq!(kept(&work), before);
}

/// Two operations become one: only the last by its key was compared, and the other
/// was said to work as before.
#[test]
fn an_update_tells_what_each_earlier_name_calls_now() {
    let calls = |of: &str, method: &str| json!({"operation": of, "source": "api", "data": {"method": method, "path": "/t"}});
    let update = |change: &dyn Fn(&mut Value)| {
        let work = Work::new();
        let done = json!({"responses": {"200": {"description": "Done"}}});
        let api = json!({"openapi": "3.1.0", "info": {"title": "T", "version": "1"},
            "servers": [{"url": NOWHERE}],
            "paths": {"/t": {"get": done, "delete": done}}});
        let mut obi = json!({"openbindings": "0.2.0",
            "operations": {"a": {}, "list": {"aliases": ["tasks"]}, "z": {}, "all": {}},
            "sources": {"api": {"kind": "local.openapi-3.1.r3", "data": {"document": api}},
                "graphs": {"kind": "local.operation-graph.r1"}},
            "bindings": {"a": calls("a", "delete"), "list": calls("list", "get"),
                "z": calls("z", "delete"),
                "all": {"operation": "all", "source": "graphs", "data": {
                    "nodes": {"list": "list"},
                    "edges": [["$input", "list"], ["list", "$output"]]}}}});
        work.file("tasks.obi", obi.to_string());
        work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
        change(&mut obi);
        work.file("new.obi", obi.to_string());
        work.run(&["runtime", "update", "acme", "new.obi"], 3).err
    };
    let as_before = "in another way, and what worked still does";
    // It is the one by its key, or both have a new one.
    for (gone, is) in [("a", "list"), ("z", "list"), ("a", "one"), ("z", "one")] {
        for method in ["get", "delete"] {
            let said = update(&|new| {
                let operations = new["operations"].as_object_mut().unwrap();
                operations.remove(gone);
                operations.remove("list");
                operations.insert(is.into(), json!({"aliases": ["tasks", "list", gone]}));
                if is == "list" {
                    operations[is]["aliases"] = json!(["tasks", gone]);
                }
                let bindings = new["bindings"].as_object_mut().unwrap();
                bindings.remove(gone);
                bindings["list"] = calls(is, method);
            });
            let (was, line) = match method {
                "get" => (gone, "DELETE /t becomes GET /t"),
                _ => ("list", "GET /t becomes DELETE /t"),
            };
            let of = match was == is {
                true => format!("\"{is}\""),
                false => format!("\"{is}\" (before: \"{was}\")"),
            };
            let line = format!("\n  calls {of} in another way: {line}; ");
            assert!(said.contains(&line), "{line}: {said}");
            assert!(
                said.contains(&format!("\n  describes \"{is}\" in another way\n")),
                "{said}"
            );
            assert!(!said.contains(as_before), "{said}");
        }
    }
    // An alias leads to nothing, or to another one.
    let said = update(&|new| new["operations"]["list"] = json!({}));
    let line = "\n  \"tasks\" is no longer a name of \"list\"\n";
    assert!(said.contains(line) && !said.contains(as_before), "{said}");
    let said = update(&|new| {
        new["operations"]["list"] = json!({});
        new["operations"]["z"] = json!({"aliases": ["tasks"]});
    });
    let lines = [
        "\n  a name of \"list\" now means \"z\", another operation, which calls DELETE /t\n",
        "\n  describes \"list\" in another way\n  describes \"z\" in another way, and what worked still does\n",
    ];
    for line in lines {
        assert!(said.contains(line), "{line}: {said}");
    }
    // Nothing that could be called before does something else.
    let said = update(&|new| new["operations"]["list"]["aliases"] = json!(["tasks", "each"]));
    assert!(said.contains(as_before), "{said}");
    // A graph is as it was, and its step is not.
    let words = |new: &mut Value| new["operations"]["all"] = json!({"description": "All"});
    assert!(update(&words).contains(as_before));
    let said = update(&|new| {
        words(new);
        new["bindings"]["list"] = calls("list", "delete");
    });
    let line = "\n  describes \"all\" in another way\n";
    assert!(said.contains(line) && !said.contains(as_before), "{said}");
}

/// ob reads the place a document came from again, where it kept that.
#[test]
fn an_update_reads_the_same_place_again() {
    let work = Work::new();
    let update = ["runtime", "update", "acme"];
    let absent = work.run(&update, 2);
    assert!(
        absent
            .err
            .contains("no interface is registered as interface:acme"),
        "{absent:?}"
    );
    work.file("tasks.obi", document(NOWHERE));
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    work.file("tasks.obi", document(NOWHERE).replace("\"4\"", "\"5\""));
    let refused = work.run(&update, 3);
    let part = "it calls itself \"Tasks\" \"5\", and not \"Tasks\" \"4\"";
    assert!(refused.err.contains(part), "{refused:?}");
    assert!(
        refused
            .err
            .contains("hint: ob runtime update acme --accept sha256:"),
        "{refused:?}"
    );
    work.run(&["runtime", "remove", "acme"], 0);
    work.piped(&["runtime", "register", "acme", "-"], &document(NOWHERE), 0);
    let refused = work.run(&update, 2);
    assert!(refused.err.contains("it was given as text"), "{refused:?}");
}

/// Accepts the update that a review offers, as a script does, and gives the end.
fn accept(work: &Work, name: &str, file: &str) -> Run {
    let update = ["runtime", "update", name, file];
    let digest = offered(&work.run(&update, 3));
    work.run(&[&update[..], &["--accept", &digest]].concat(), 0)
}

/// Another version has the same name, ID, paths and sign-in. One more
/// registration of the same document has none of the change.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn an_update_keeps_the_interface_and_its_sign_in() {
    let work = Work::new();
    let (origin, seen) = service();
    let old = commands(&origin);
    work.file("tasks.obi", &old);
    let key = json!({"credentials": {(origin.clone()): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    for name in ["acme", "other"] {
        work.run(&["runtime", "register", name, "tasks.obi", "--at", name], 0);
        let context = format!("interface:{name}");
        work.run(&["context", "set", &context, "api", "@key.json"], 0);
    }
    work.run(&["runtime", "expose", "acme", "secret", "--at", "tell"], 0);
    let other = fs::read(work.record("other")).unwrap();
    let was = id(&work, "acme");

    let mut new: Value = serde_json::from_str(&old).unwrap();
    new["version"] = json!("5");
    let operations = new["operations"].as_object_mut().unwrap();
    operations.remove("secret");
    operations.insert("reveal".into(), json!({"aliases": ["secret"]}));
    new["bindings"]["secret.http"]["operation"] = json!("reveal");
    new["sources"]["api"]["data"]["document"]["info"]["title"] = json!("More");
    work.file("new.obi", new.to_string());
    let updated = accept(&work, "acme", "new.obi");
    assert_eq!(updated.out, "interface:acme\n");
    assert!(updated.err.contains("updated acme to what "), "{updated:?}");
    assert_eq!(id(&work, "acme"), was);
    let stored = fs::read_to_string(work.record("acme")).unwrap();
    assert!(stored.ends_with(&new.to_string()));
    let shown = work.json(&["runtime", "show", "acme"]);
    let commands = json!([{"path": "acme"}, {"path": "tell", "operation": "reveal"}]);
    assert_eq!(shown["interface"]["commands"], commands);
    arrived(&seen);
    for call in [&["tell"][..], &["acme", "reveal"], &["other", "secret"]] {
        work.run(&[&["--no-input"][..], call].concat(), 0);
        assert!(arrived(&seen)[0].0.contains("k-1"), "{call:?}");
    }
    assert_eq!(fs::read(work.record("other")).unwrap(), other);
    // Once more it is no change.
    let again = work.run(&["runtime", "update", "acme"], 0);
    assert!(again.err.starts_with("nothing differs"), "{again:?}");
}

/// An update keeps the time of the registration and says its own beside it.
/// A record from before that has no such time.
#[test]
fn an_update_keeps_when_it_was_registered() {
    let work = Work::new();
    let document = |version: &str| {
        json!({"openbindings": "0.2.0", "version": version, "operations": {}}).to_string()
    };
    work.file("a.obi", document("1"));
    work.run(&["runtime", "register", "acme", "a.obi"], 0);
    let show = || work.json(&["runtime", "show", "acme"])["interface"].clone();
    let (now, first) = (show(), "2020-01-02T03:04:05Z");
    assert_eq!(now["updated"], Value::Null);
    rewrite(&work, "acme", |facts| facts["registered"] = json!(first));
    assert_eq!(show()["registered"], first);

    work.file("a.obi", document("2"));
    let review = work.run(&["runtime", "update", "acme", "a.obi"], 3).err;
    let digest = review.split_once("--accept ").unwrap().1;
    let digest = digest.split_whitespace().next().unwrap();
    work.run(
        &["runtime", "update", "acme", "a.obi", "--accept", digest],
        0,
    );
    let updated = show();
    assert_eq!(
        (&updated["id"], &updated["registered"]),
        (&now["id"], &json!(first))
    );
    let time = updated["updated"].as_str().unwrap();
    assert!(time > first, "{time}");
    let shown = work.run(&["runtime", "show", "acme"], 0).out;
    for (what, time) in [("registered", first), ("updated", time)] {
        let line = shown.lines().find(|line| line.starts_with(what)).unwrap();
        assert!(line.ends_with(time), "{shown}");
    }
    let listed = answer(&work, "listInterfaces", json!({}));
    let listed = &listed["interfaces"][0];
    assert_eq!(listed["registered"], first);
    assert_eq!(listed["updated"], time);
}

/// Two registrations of the same bytes are two interfaces, each with the
/// sign-in it was given. Another version of one, with a path less, keeps its own
/// sign-in also where a call does something else, which the review says first.
/// One that is registered again under the old name has nothing.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn each_registration_has_its_own_sign_in() {
    let work = Work::new();
    let (origin, seen) = service();
    work.file("tasks.obi", document(&origin));
    for (name, value) in [("acme", "k-1"), ("other", "k-2")] {
        work.run(&["runtime", "register", name, "tasks.obi", "--at", name], 0);
        let key = json!({"credentials": {(origin.clone()): {"key": value}}});
        work.file("key.json", key.to_string());
        let interface = format!("interface:{name}");
        work.run(&["context", "set", &interface, "api", "@key.json"], 0);
    }
    for path in ["tell", "more"] {
        let expose = ["runtime", "expose", "acme", "secret", "--at", path];
        work.run(&expose, 0);
    }
    // The line and the key of the one request that a command sends.
    let sent = |words: &[&str]| {
        arrived(&seen);
        let args = [&["--no-input"][..], words].concat();
        work.ob(&args).output().unwrap();
        let mut requests = arrived(&seen);
        assert!(requests.len() < 2, "{requests:?}");
        requests.pop().map(|(request, _)| {
            let method = request.split(' ').next().unwrap().to_owned();
            let key = ["k-1", "k-2"].into_iter().find(|key| request.contains(key));
            (method, key)
        })
    };
    let of = |method: &str, key| Some((method.to_owned(), Some(key)));
    assert_eq!(sent(&["acme", "secret"]), of("GET", "k-1"));
    assert_eq!(sent(&["other", "secret"]), of("GET", "k-2"));

    let mut new: Value = serde_json::from_str(&document(&origin)).unwrap();
    let path = "/sources/api/data/document/paths/~1secret";
    let path = new.pointer_mut(path).unwrap();
    path["delete"] = path["get"].clone();
    path["delete"]["operationId"] = json!("remove");
    new["bindings"]["secret.http"]["data"]["method"] = json!("delete");
    work.file("new.obi", new.to_string());
    let review = work.run(&["runtime", "update", "acme", "new.obi"], 3).err;
    let first = review.lines().nth(1).unwrap();
    assert!(
        first
            == "  calls \"secret\" in another way: GET /secret becomes DELETE /secret; the binding \"secret.http\" has method \"delete\", and not \"get\" (ob acme secret, ob more, ob tell). It can use a sign-in you gave",
        "{review}"
    );
    assert!(
        review.contains("the sign-in for the source \"api\" stays in use\n"),
        "{review}"
    );
    assert_eq!(sent(&["acme", "secret"]), of("GET", "k-1"));
    let other = fs::read(work.record("other")).unwrap();
    let was = id(&work, "acme");
    accept(&work, "acme", "new.obi");
    assert_eq!(id(&work, "acme"), was);
    work.run(&["runtime", "unexpose", "acme", "--at", "more"], 0);
    for words in [&["acme", "secret"][..], &["tell"]] {
        assert_eq!(sent(words), of("DELETE", "k-1"), "{words:?}");
    }
    assert_eq!(sent(&["more"]), None);
    assert_eq!(sent(&["other", "secret"]), of("GET", "k-2"));
    assert_eq!(fs::read(work.record("other")).unwrap(), other);

    work.run(&["runtime", "remove", "acme"], 0);
    // It comes from the first file, and an update had put another in its place,
    // so nothing says that it is the same.
    let again = ["runtime", "register", "acme", "tasks.obi", "--at", "acme"];
    let asked = work.run(&again, 3).err;
    assert!(
        asked.contains("could now reach the new interface:acme,"),
        "{asked}"
    );
    work.run(&[&again[..], &["--reuse"]].concat(), 0);
    assert_ne!(id(&work, "acme"), was);
    let of_other = format!("interface:id:{}", id(&work, "other"));
    assert_eq!(work.stored(), [(of_other, json!(false))]);
    work.run(&["--no-input", "acme", "secret"], 3);
    assert_eq!(sent(&["acme", "secret"]), None);
    assert_eq!(sent(&["other", "secret"]), of("GET", "k-2"));
}

/// Each credential, and each choice, goes on by itself.
#[test]
fn an_update_keeps_only_what_was_checked() {
    let work = Work::new();
    let mut old: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
    let api = "/sources/api/data/document";
    let flow = |at: &str| {
        json!({"type": "oauth2", "flows": {"clientCredentials":
            {"tokenUrl": format!("https://{at}/token"), "scopes": {}}}})
    };
    let key = |place: &str| json!({"type": "apiKey", "in": place, "name": "X-Key"});
    let schemes = json!({"one": key("header"), "two": key("header"), "sign": flow("a.test")});
    let document = old.pointer_mut(api).unwrap();
    document["components"]["securitySchemes"] = schemes;
    let all = json!([{"one": []}, {"two": []}, {"sign": []}]);
    for path in ["/open", "/secret"] {
        document["paths"][path]["get"]["security"] = all.clone();
    }
    work.file("tasks.obi", old.to_string());
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let held = json!({"one": "k-1", "two": "k-2", "sign": "k-3"});
    let context = json!({"credentials": {(NOWHERE): held, "http://127.0.0.1:7": {"one": "k-4"}}});
    let set = |context: &Value, more: &[&str]| {
        work.file("key.json", context.to_string());
        let set = ["context", "set", "interface:acme", "api", "@key.json"];
        work.run(&[&set[..], more].concat(), 0);
    };
    set(&context, &[]);
    for (operation, login) in [("open", "one"), ("secret", "two")] {
        set(&json!({"security": [login]}), &["--operation", operation]);
    }
    let mut new = old;
    let document = new.pointer_mut(api).unwrap();
    let schemes = &mut document["components"]["securitySchemes"];
    (schemes["two"], schemes["sign"]) = (key("query"), flow("b.test"));
    document["paths"]["/open"]["get"]["security"] = json!([{"sign": []}, {"two": []}]);
    // `secret` is `reveal` now.
    let operations = new["operations"].as_object_mut().unwrap();
    operations.remove("secret");
    operations.insert("reveal".into(), json!({"aliases": ["secret"]}));
    new["bindings"]["secret.http"]["operation"] = json!("reveal");
    work.file("new.obi", new.to_string());
    let review = work.run(&["runtime", "update", "acme", "new.obi"], 3).err;
    let not = |name: &str, at: &str, why: &str| {
        format!("  the sign-in \"{name}\" for {at} of the source \"api\" is not used: {why}\n")
    };
    for part in [
        "  the sign-in for the source \"api\" stays in use\n".to_owned(),
        not(
            "two",
            NOWHERE,
            "it would be sent in an address, which services often keep",
        ),
        not(
            "sign",
            NOWHERE,
            "people sign in for it at another place now",
        ),
        not("one", "http://127.0.0.1:7", "calls go to other servers now"),
        "  signs in at a place it did not: \"https://b.test/token\", for the source \"api\"\n"
            .into(),
        // Its key stays behind, as is said above.
        "  calls \"reveal\" with the login \"two\" that you chose; that login needs a new key\n".into(),
        "  the kept login is \"one\", but the new description offers \"sign\" or \"two\"; a call stops until you choose again: \"open\"\n".into(),
    ] {
        assert!(review.contains(&part), "{part}: {review}");
    }
    assert!(!review.contains("k-1"));
    let updated = accept(&work, "acme", "new.obi");
    let hint = "hint: ob context set interface:acme api - stores one\n";
    assert!(updated.err.contains(hint), "{updated:?}");
    let list = work.json(&["context", "list", "interface:acme"]);
    let stored = &list["contexts"][0];
    assert_eq!(stored["stale"], json!(false));
    let credentials = stored["context"]["credentials"].as_object().unwrap();
    assert_eq!(credentials.keys().collect::<Vec<_>>(), [NOWHERE]);
    let names = credentials[NOWHERE].as_object().unwrap();
    assert_eq!(names.keys().collect::<Vec<_>>(), ["one"]);
    let choices = json!({"open": {"security": ["one"]}, "reveal": {"security": ["two"]}});
    assert_eq!(stored["choices"], choices);
    // What is left on this computer is no other value.
    let left = kept(&work);
    for gone in ["k-2", "k-3", "k-4"] {
        let held = |bytes: &[u8]| String::from_utf8_lossy(bytes).contains(gone);
        assert!(!left.iter().any(|(_, bytes)| held(bytes)), "{gone}");
    }
}

/// A program is named by the command that it runs, before and now, and what
/// was chosen for it stays while it is the same program.
#[test]
fn an_update_says_what_a_program_runs_now() {
    let work = Work::new();
    let tool = |name: &str, more: &str| {
        let file = format!(
            "bin \"{name}\"\ncmd \"list\" effect=\"read\" {{ }}\ncmd \"remove\" effect=\"write\" {{ }}\n{more}"
        );
        json!({
            "openbindings": "0.2.0", "name": "Notes", "operations": {"notes": {}},
            "sources": {"cli": {"kind": "local.usage-7.7.r1", "data": {"document": file}}},
            "bindings": {"notes.cli": {"operation": "notes", "source": "cli", "data": {"command": "list"}}}
        })
    };
    work.file("tasks.obi", tool("notes", "").to_string());
    work.run(
        &["runtime", "register", "acme", "tasks.obi", "--at", "acme"],
        0,
    );
    let environment = json!({"environment": {"NOTES_TOKEN": "k-1"}});
    work.file("key.json", environment.to_string());
    work.run(&["context", "set", "interface:acme", "cli", "@key.json"], 0);
    let review = |new: Value| {
        work.file("new.obi", new.to_string());
        work.run(&["runtime", "update", "acme", "new.obi"], 3).err
    };
    let gives = "It can use a sign-in you gave, with the environment that you chose\n";
    let mut removes = tool("notes", "");
    removes["bindings"]["notes.cli"]["data"]["command"] = json!("remove");
    let said = review(removes);
    let runs = "  \"notes\" now runs \"notes remove\", and not \"notes list\": the binding \"notes.cli\" has command \"remove\", and not \"list\" (ob acme notes)";
    assert!(said.lines().nth(1).unwrap().starts_with(runs), "{said}");
    assert!(said.contains(gives), "{said}");
    // Another command in the file changes no call of this one.
    let said = review(tool("notes", "cmd \"add\" effect=\"write\" { }\n"));
    assert!(!said.contains("runs"), "{said}");
    let stays =
        "the sign-in for the source \"cli\" stays in use, with the environment that you chose\n";
    assert!(said.contains(stays), "{said}");
    // It is for the program that it was given for, and for no other.
    let said = review(tool("other-notes", ""));
    let runs = "now runs \"other-notes list\", and not \"notes list\" (ob acme notes)\n";
    let not = "the sign-in for the source \"cli\", with the environment that you chose, is not used: ob cannot tell whether it would go where it did, and nowhere else\n";
    assert!(said.contains(runs) && said.contains(not), "{said}");
    accept(&work, "acme", "new.obi");
    assert_eq!(work.stored()[0].1, json!(true));
}

/// Two sources of one service, each with an operation and a sign-in.
fn two_sources(origin: &str, version: u32) -> Value {
    let mut document: Value = serde_json::from_str(&document(origin)).unwrap();
    let api = &mut document["sources"]["api"];
    api["data"]["document"]["info"]["version"] = json!(version.to_string());
    let api = api.clone();
    document["sources"]["more"] = api;
    document["operations"]["more"] = json!({});
    let mut binding = document["bindings"]["secret.http"].clone();
    binding["operation"] = json!("more");
    binding["source"] = json!("more");
    document["bindings"]["more.http"] = binding;
    document
}

/// A document that cannot be saved leaves everything as it was, also what was
/// moved for it.
#[test]
fn an_update_that_cannot_be_saved_changes_nothing() {
    let work = Work::new();
    work.file("tasks.obi", two_sources(NOWHERE, 1).to_string());
    work.file("new.obi", two_sources(NOWHERE, 2).to_string());
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
    let update = ["runtime", "update", "acme", "new.obi"];
    let digest = offered(&work.run(&update, 3));
    let before = kept(&work);
    // The sign-in goes first, so a document is never there without it.
    for (folder, told) in [
        ("contexts", "context"),
        ("interfaces", "ERR_REGISTERED_INTERFACE"),
    ] {
        let folder = work.path(&format!("config/{folder}"));
        close(&folder);
        let failed = work
            .ob(&[&update[..], &["--accept", &digest]].concat())
            .output();
        open(&folder);
        let failed = Run::of(&update, failed.unwrap(), 2);
        assert!(failed.err.contains(told), "{failed:?}");
        assert_eq!(kept(&work), before);
    }
}

/// Of two updates that start together one is made, and the other is told.
#[test]
fn one_of_two_updates_is_made() {
    let work = Work::new();
    work.file("tasks.obi", two_sources(NOWHERE, 1).to_string());
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let files = ["one.obi", "two.obi"];
    let started = files.map(|file| {
        let version = if file == "one.obi" { 2 } else { 3 };
        work.file(file, two_sources(NOWHERE, version).to_string());
        let update = ["runtime", "update", "acme", file];
        let digest = offered(&work.run(&update, 3));
        let mut command = work.ob(&[&update[..], &["--accept", &digest]].concat());
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        command
    });
    let started = started.map(|mut command| command.spawn().unwrap());
    let ended = started.map(|child| child.wait_with_output().unwrap());
    let codes = ended.each_ref().map(|output| output.status.code().unwrap());
    let made = codes.iter().position(|code| *code == 0).unwrap();
    assert_eq!(codes[1 - made], 3, "{ended:?}");
    let told = String::from_utf8_lossy(&ended[1 - made].stderr);
    assert!(
        told.contains("is no longer what was shown")
            || told.contains("--accept is for another update"),
        "{told}"
    );
    let record = fs::read_to_string(work.record("acme")).unwrap();
    let document = fs::read_to_string(work.path(files[made])).unwrap();
    assert!(record.ends_with(&document));
}

/// A sign-in that ob does not keep is not used, or is deleted, and ob says
/// which and what to do.
#[test]
fn an_update_says_which_sign_in_has_to_be_given_again() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    let updated = |change: &dyn Fn(&mut Value)| {
        work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
        work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
        let mut new: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
        change(&mut new);
        work.file("new.obi", new.to_string());
        let updated = accept(&work, "acme", "new.obi");
        let stored = work.stored().len();
        work.run(&["runtime", "remove", "acme"], 0);
        (updated.err, stored)
    };
    let hint = "ob context set interface:acme api - stores one";
    let (told, stored) = updated(&|new| {
        let api = &mut new["sources"]["api"]["data"]["document"];
        api["components"]["securitySchemes"]["key"]["in"] = json!("query");
    });
    assert!(
        told.contains("is not used") && told.contains(hint),
        "{told}"
    );
    // What is stored for another version stays, and nothing uses it.
    assert_eq!(stored, 1);
    let (told, stored) = updated(&|new| new["sources"]["api"]["kind"] = json!("example.other"));
    assert!(
        told.contains("is deleted: the source has another kind"),
        "{told}"
    );
    assert!(told.contains(hint) && stored == 0, "{told}");
    let (told, stored) = updated(&|new| {
        let api = new["sources"]
            .as_object_mut()
            .unwrap()
            .remove("api")
            .unwrap();
        new["sources"]["api2"] = api;
        for (_, binding) in new["bindings"].as_object_mut().unwrap() {
            binding["source"] = json!("api2");
        }
    });
    assert!(told.contains("is deleted: the source is gone"), "{told}");
    assert!(!told.contains("ob context set") && stored == 0, "{told}");
}

/// Updates `acme` to the document in `file` at a terminal, with this answer.
fn answered(work: &Work, file: &str, answer: &Value) -> Output {
    let steps = json!([["Update interface:acme? [y/N] ", answer]]);
    Command::new(programs::python())
        .arg(programs::support(programs::TERMINAL))
        .arg(env!("CARGO_BIN_EXE_ob"))
        .args(["runtime", "update", "acme", file])
        .env("OB_SERVICE_TTY_COLUMNS", "1000")
        .current_dir(work.path(""))
        .env("OB_CONFIG_DIR", work.path("config"))
        .env("OB_SERVICE_TTY_STEPS", steps.to_string())
        .output()
        .unwrap()
}

/// At a terminal the review is there before the question. What was read for it
/// is what is saved: this file can be read only once.
#[test]
fn a_yes_at_a_terminal_saves_what_was_shown() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let new = document(NOWHERE).replace("\"4\"", "\"5\"");
    let pipe = programs::Pipe::new(&work.path(""), "new.obi");
    let (name, text) = (pipe.name.clone(), new.clone());
    thread::spawn(move || pipe.gives(&text, || {}));
    let updated = answered(&work, &name, &json!("y"));
    assert_eq!(updated.status.code(), Some(0), "{updated:?}");
    let said = String::from_utf8_lossy(&updated.stderr);
    let (review, _) = said.split_once("Update interface:acme? [y/N] ").unwrap();
    let change = "it calls itself \"Tasks\" \"5\", and not \"Tasks\" \"4\"";
    assert!(review.contains(change), "{said}");
    let record = fs::read_to_string(work.record("acme")).unwrap();
    assert!(record.ends_with(&new));
}

/// An ob that was stopped while it wrote a key leaves it in a file of no
/// record, and removing the interface deletes that too.
#[test]
fn removing_an_interface_deletes_what_a_stopped_ob_left() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
    work.run(&["context", "remove", "interface:acme", "api"], 0);
    work.file("config/contexts/.ob-a1b2c3", key.to_string());
    fs::create_dir(work.path("config/contexts/.ob-folder")).unwrap();
    work.run(&["runtime", "remove", "acme"], 0);
    let left = |bytes: &[u8]| String::from_utf8_lossy(bytes).contains("k-1");
    assert!(!kept(&work).iter().any(|(_, bytes)| left(bytes)));
    assert!(work.path("config/contexts/.ob-folder").is_dir());
}

/// The document with its key sent in another header.
fn resent() -> String {
    let mut new: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
    let api = &mut new["sources"]["api"]["data"]["document"];
    api["components"]["securitySchemes"]["key"]["name"] = json!("X-Other");
    new.to_string()
}

/// A key that no version sends in the address reaches it in no number of
/// updates, also when one between them needs no key.
#[test]
fn a_key_does_not_reach_the_address_over_two_updates() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
    let mut new: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
    let get = "/sources/api/data/document/paths/~1secret/get/security";
    *new.pointer_mut(get).unwrap() = json!([]);
    work.file("two.obi", new.to_string());
    let review = work.run(&["runtime", "update", "acme", "two.obi"], 3).err;
    let part = "the sign-in for the source \"api\" is not used: no call asks for it now\n";
    assert!(review.contains(part), "{review}");
    accept(&work, "acme", "two.obi");
    *new.pointer_mut(get).unwrap() = json!([{"key": []}]);
    let schemes = "/sources/api/data/document/components/securitySchemes/key/in";
    *new.pointer_mut(schemes).unwrap() = json!("query");
    work.file("three.obi", new.to_string());
    // It stayed with the first version, and is none of the second.
    assert_eq!(work.stored()[0].1, json!(true));
    let review = work.run(&["runtime", "update", "acme", "three.obi"], 3).err;
    assert!(!review.contains("stays in use"), "{review}");
    accept(&work, "acme", "three.obi");
    assert_eq!(work.stored()[0].1, json!(true));
    // It asks for one, and calls nothing.
    let secret = ["invoke", "interface:acme", "secret", "--no-input"];
    work.run(&secret, 3);
}

/// A yes is for what the review said, also of what is stored.
#[test]
fn a_digest_is_for_the_sign_ins_that_were_shown() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.file("new.obi", resent());
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let update = ["runtime", "update", "acme", "new.obi"];
    let digest = offered(&work.run(&update, 3));
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
    let before = kept(&work);
    let refused = work.run(&[&update[..], &["--accept", &digest]].concat(), 3);
    for part in [
        "--accept is for another update of interface:acme than this one",
        "sends \"key\" of the source \"api\" in the header \"X-Other\", and not in the header \"X-Key\"",
    ] {
        assert!(refused.err.contains(part), "{part}: {refused:?}");
    }
    assert_eq!(kept(&work), before);
}

/// The same holds while the question waits for an answer.
#[test]
fn a_yes_is_for_the_sign_ins_that_were_shown() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.file("new.obi", resent());
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    let ob = env!("CARGO_BIN_EXE_ob");
    let set = json!([ob, "context", "set", "interface:acme", "api", "@key.json"]);
    let refused = answered(&work, "new.obi", &json!({"run": set, "reply": "y"}));
    assert_eq!(refused.status.code(), Some(3), "{refused:?}");
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(said.contains("is no longer what was shown"), "{said}");
    let record = fs::read_to_string(work.record("acme")).unwrap();
    assert!(record.ends_with(&document(NOWHERE)));
    // The key is still the one of the version that is there.
    assert_eq!(work.stored()[0].1, json!(false));
}

/// A yes is for the program that the review named, and not for another of
/// that name that is found first later.
#[test]
fn a_digest_is_for_the_programs_that_were_shown() {
    let work = Work::new();
    let mut new: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
    work.file("tasks.obi", new.to_string());
    new["operations"]["add"] = json!({});
    new["sources"]["cli"] = json!({"kind": "local.usage-7.7.r1",
        "data": {"document": "bin \"notes\"\ncmd \"add\" effect=\"write\" { }\n"}});
    new["bindings"]["add.notes"] =
        json!({"operation": "add", "source": "cli", "data": {"command": "add"}});
    work.file("new.obi", new.to_string());
    let install = |folder: &str| {
        fs::create_dir_all(work.path(folder)).unwrap();
        let file = program(&work, folder, "notes");
        fs::write(&file, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        programs::executable(&file);
    };
    let search = std::env::join_paths(["first", "second"].map(|folder| work.path(folder)));
    let search = search.unwrap();
    let update = |more: &[&str]| {
        let args = [&["runtime", "update", "acme", "new.obi"], more].concat();
        let output = work.ob(&args).env("PATH", &search).output();
        Run::of(&args, output.unwrap(), 3)
    };
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    install("second");
    let review = update(&[]);
    let shown = format!(
        "starts a program it did not: \"notes\", which is {} now",
        program(&work, "second", "notes").display()
    );
    assert!(review.err.contains(&shown), "{review:?}");
    let digest = offered(&review);
    install("first");
    let refused = update(&["--accept", &digest]);
    assert!(
        refused.err.contains("--accept is for another update"),
        "{refused:?}"
    );
}

/// What a document's author writes stays in quotes, and long or many things
/// are cut, so what a person decides is there to read.
#[test]
fn a_document_cannot_bend_or_bury_its_review() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
    let mut new: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
    let said = " for the source \"old\" (the address it always had)";
    let api = &mut new["sources"]["api"]["data"]["document"];
    api["servers"] = json!([{"url": NOWHERE}, {"url": "http://127.0.0.1:8/{v}",
        "variables": {"v": {"default": said}}}]);
    for at in 0..3_000 {
        new["operations"][format!("op{at:04}")] = json!({});
    }
    new["version"] = json!(said);
    new["operations"]["a"] = json!({});
    new["sources"]["other"] = json!({"kind": format!("foo{said}")});
    new["bindings"]["a.x"] = json!({"operation": "a", "source": "other"});
    let note = format!("x-{said}");
    new["bindings"]["open.http"][&note] = json!("n".repeat(300_000));
    work.file("new.obi", new.to_string());
    let review = work.run(&["runtime", "update", "acme", "new.obi"], 3).err;
    let quoted = serde_json::to_string(said).unwrap();
    let member = serde_json::to_string(&note).unwrap();
    let kind = serde_json::to_string(&format!("foo{said}")).unwrap();
    for part in [
        format!("\"http://127.0.0.1:8/{{v}}\", with \"v\" as {quoted} or another value, for"),
        format!(" has {member} \"nnn"),
        "n\"... (300,000 characters), and not nothing; ob show new.obi bindings/open.http shows it whole".into(),
        "and 2,991 more new operations\n".into(),
        format!("this ob does not support the kind {kind}\n"),
        format!("it calls itself \"Tasks\" {quoted}, and not \"Tasks\" \"4\"\n"),
        "the sign-in for the source \"api\" stays in use; ob will ask for one".into(),
    ] {
        assert!(review.contains(&part), "{part}: {review}");
    }
    assert!(
        review.lines().count() < 50 && review.len() < 10_000,
        "{review}"
    );
}

/// Ten long lines are cut as well, so that the plain one is not lost.
#[test]
fn long_lines_do_not_bury_a_review() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let mut new: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
    let filler = "\u{202e}".repeat(300);
    let names: Vec<_> = (0..10).map(|at| format!("v{at}")).collect();
    let path: String = names.iter().map(|name| format!("{{{name}}}")).collect();
    let variables: serde_json::Map<_, _> = (names.iter())
        .map(|name| {
            (
                name.clone(),
                json!({"default": filler, "enum": vec![&filler; 10]}),
            )
        })
        .collect();
    let mut servers = vec![json!({"url": "http://127.0.0.1:8"})];
    servers.extend((0..9).map(
        |at| json!({"url": format!("http://127.0.0.1:7/{at}{path}"), "variables": variables}),
    ));
    new["sources"]["api"]["data"]["document"]["servers"] = json!(servers);
    work.file("new.obi", new.to_string());
    let review = work.run(&["runtime", "update", "acme", "new.obi"], 3).err;
    let plain = "calls an address it did not: \"http://127.0.0.1:8/\", for";
    assert!(review.contains(plain), "{review}");
    assert_eq!(review.matches(" more characters)\n").count(), 9, "{review}");
    assert!(review.chars().count() < 8_000, "{review}");
}

/// A yes is for the login that the review named, since a call with it can do
/// more than one with another.
#[test]
fn a_digest_is_for_the_choices_that_were_shown() {
    let work = Work::new();
    let api = "/sources/api/data/document";
    let mut old: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
    let key = json!({"type": "apiKey", "in": "header", "name": "X-Key"});
    old.pointer_mut(api).unwrap()["components"]["securitySchemes"] =
        json!({"user": key, "admin": key});
    let paths = &mut old.pointer_mut(api).unwrap()["paths"]["/secret"];
    paths["get"]["security"] = json!([{"user": []}, {"admin": []}]);
    paths["delete"] = paths["get"].clone();
    paths["delete"]["operationId"] = json!("other");
    work.file("tasks.obi", old.to_string());
    let mut new = old;
    new["bindings"]["secret.http"]["data"]["method"] = json!("delete");
    work.file("new.obi", new.to_string());
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let context = json!({"credentials": {(NOWHERE): {"user": "k-1", "admin": "k-2"}}});
    let set = |context: &Value, more: &[&str]| {
        work.file("key.json", context.to_string());
        let set = ["context", "set", "interface:acme", "api", "@key.json"];
        work.run(&[&set[..], more].concat(), 0);
    };
    set(&context, &[]);
    let update = ["runtime", "update", "acme", "new.obi"];
    let mut digest = offered(&work.run(&update, 3));
    let which = "the sign-in for the source \"api\" stays as it is, with";
    let user = "the login \"user\" that you chose";
    let server = "the server \"http://127.0.0.1:9/\" that you chose";
    for (choice, of, part) in [
        (
            json!({"security": ["admin"]}),
            &["--operation", "secret"][..],
            "  calls \"secret\" with the login \"admin\" that you chose\n".to_owned(),
        ),
        (
            json!({"security": ["user"]}),
            &["--all-operations"],
            format!("{which} {user}\n"),
        ),
        (
            json!({"server": {"baseUrl": NOWHERE}}),
            &["--all-operations"],
            format!("{which} {user} and {server}\n"),
        ),
    ] {
        set(&choice, of);
        let refused = work.run(&[&update[..], &["--accept", &digest]].concat(), 3);
        assert!(refused.err.contains(&part), "{part}: {refused:?}");
        digest = offered(&refused);
    }
}

/// A document as `ob source pull` writes it, with one path that has two methods
/// and as many inputs in its binding as `inputs`, and a login `user` or `admin`.
fn pulled(origin: &str, inputs: usize) -> Value {
    let mut document: Value = serde_json::from_str(&document(origin)).unwrap();
    let api = document.pointer_mut("/sources/api/data/document").unwrap();
    let key = json!({"type": "apiKey", "in": "header", "name": "X-Key"});
    api["components"]["securitySchemes"] = json!({"user": key, "admin": key});
    let path = &mut api["paths"]["/secret"];
    path["get"]["security"] = json!([{"user": []}, {"admin": []}]);
    let query: Vec<_> = (0..inputs)
        .map(|at| json!({"name": format!("parameter{at}"), "in": "query", "schema": {}}))
        .collect();
    path["get"]["parameters"] = json!(query);
    path["delete"] = path["get"].clone();
    path["delete"]["operationId"] = json!("remove");
    let input: serde_json::Map<_, _> = (0..inputs)
        .map(|at| (format!("parameter{at}"), json!(format!("parameter{at}"))))
        .collect();
    if inputs > 0 {
        document["bindings"]["secret.http"]["data"]["input"] = json!({"query": input});
    }
    document
}

/// The three ways in which a review once hid that a command deletes now: behind
/// a long input, behind long names, and under another key of the binding.
#[test]
fn a_review_always_shows_a_changed_method() {
    let method = "method \"delete\", and not \"get\"";
    let first = |work: &Work, new: &Value| {
        work.file("new.obi", new.to_string());
        let review = work.run(&["runtime", "update", "acme", "new.obi"], 3).err;
        let line = review.lines().find(|line| line.contains("\"secret\""));
        line.unwrap_or_else(|| panic!("{review}")).to_owned()
    };
    let work = Work::new();
    let mut old = pulled(NOWHERE, 12);
    let long = |at: usize| json!(format!("{at}{}", "n".repeat(60)));
    old["operations"]["secret"]["aliases"] = (0..12).map(long).collect();
    work.file("tasks.obi", old.to_string());
    let register = ["runtime", "register", "acme", "tasks.obi", "--at", "acme"];
    work.run(&register, 0);
    let mut new = old.clone();
    new["bindings"]["secret.http"]["data"]["method"] = json!("delete");
    let said = first(&work, &new);
    let whole = format!(
        "  calls \"secret\" in another way: GET /secret becomes DELETE /secret; the binding \"secret.http\" has {method} (ob acme"
    );
    assert!(said.starts_with(&whole), "{said}");
    // A constant in the input, and what a document puts beside a method.
    new["bindings"]["secret.http"]["data"]["input"]["query"]["parameter7"] = json!("parameter1");
    new["bindings"]["secret.http"]["data"]["x-first"] = json!("x".repeat(3_000));
    let said = first(&work, &new);
    let input = "; input.query.parameter7 \"parameter1\", and not \"parameter7\"; x-first \"xxx";
    assert!(said.contains(&format!("has {method}{input}")), "{said}");
    // Another key, and the old one gone, or left to another operation.
    for stays in [false, true] {
        let mut new = old.clone();
        let bindings = new["bindings"].as_object_mut().unwrap();
        let mut binding = bindings["secret.http"].clone();
        match stays {
            true => bindings["secret.http"]["operation"] = json!("open"),
            false => drop(bindings.remove("secret.http")),
        }
        binding["data"]["method"] = json!("delete");
        bindings.insert("z".into(), binding);
        let said = first(&work, &new);
        let other = format!(
            "GET /secret becomes DELETE /secret; the binding \"z\", in place of \"secret.http\", has {method}"
        );
        assert!(said.contains(&other), "{said}");
    }
    // Under the kind of another edition, which is another kind.
    let mut new = old.clone();
    new["sources"]["api"]["kind"] = json!("local.openapi-3.0.r3");
    new["sources"]["api"]["data"]["document"]["openapi"] = json!("3.0.4");
    new["bindings"]["secret.http"]["data"]["method"] = json!("delete");
    let becomes = "in another way: GET /secret becomes DELETE /secret; ";
    let said = first(&work, &new);
    assert!(said.contains(becomes), "{said}");
    // A path cannot write the words of ob, or push the methods out.
    let hostile = [
        "/secret becomes GET /secret; ob",
        &format!("/{}", "s".repeat(5_000)),
    ];
    for path in hostile {
        let mut new = old.clone();
        let data = &mut new["bindings"]["secret.http"]["data"];
        (data["path"], data["method"]) = (json!(path), json!("delete"));
        let said = first(&work, &new);
        let shown = match path.contains(' ') {
            true => format!("{path:?}; "),
            false => format!("/{}... (5,001 characters); ", "s".repeat(199)),
        };
        let start = format!("GET /secret becomes DELETE {shown}the binding");
        assert!(said.contains(&start), "{start}: {said}");
    }
    // A new command says what it calls.
    let mut new = old.clone();
    new["operations"]["purge"] = json!({});
    let mut binding = new["bindings"]["secret.http"].clone();
    binding["operation"] = json!("purge");
    binding["data"]["method"] = json!("delete");
    new["bindings"]["purge.http"] = binding;
    work.file("new.obi", new.to_string());
    let review = work.run(&["runtime", "update", "acme", "new.obi"], 3).err;
    let adds = "  adds \"purge\", which calls DELETE /secret (ob acme purge)";
    assert!(review.contains(adds), "{review}");
}

/// A binding that stands elsewhere in the document is told as any other.
#[test]
fn a_binding_given_by_reference_shows_its_method_and_path() {
    let work = Work::new();
    let mut old = pulled(NOWHERE, 0);
    let get = old["bindings"]["secret.http"].clone();
    let mut delete = get.clone();
    delete["data"]["method"] = json!("delete");
    old["x-calls"] = json!({"get": get, "delete": delete});
    old["bindings"]["secret.http"] = json!({"$ref": "#/x-calls/get"});
    work.file("tasks.obi", old.to_string());
    let register = ["runtime", "register", "acme", "tasks.obi", "--at", "acme"];
    work.run(&register, 0);
    let mut new = old;
    new["bindings"]["secret.http"] = json!({"$ref": "#/x-calls/delete"});
    work.file("new.obi", new.to_string());
    let review = work.run(&["runtime", "update", "acme", "new.obi"], 3).err;
    let said = "  calls \"secret\" in another way: GET /secret becomes DELETE /secret; ";
    assert!(review.contains(said), "{review}");
}

/// Holding a key is no choice of a login: where the one that a person chose is
/// not offered any more, the call stops, and the review says so.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_login_that_an_update_takes_away_is_replaced_by_no_other() {
    let work = Work::new();
    let (origin, seen) = service();
    let old = pulled(&origin, 0);
    work.file("tasks.obi", old.to_string());
    let register = ["runtime", "register", "acme", "tasks.obi", "--at", "acme"];
    work.run(&register, 0);
    let keys = json!({(origin.clone()): {"user": "k-1", "admin": "k-2"}});
    let set = |more: &[&str], context: Value| {
        work.file("key.json", context.to_string());
        let set = ["context", "set", "interface:acme", "api", "@key.json"];
        work.run(&[&set[..], more].concat(), 0);
    };
    set(&[], json!({"credentials": keys, "security": ["user"]}));
    work.run(&["--no-input", "acme", "secret"], 0);
    let (request, _) = arrived(&seen).pop().unwrap();
    assert!(request.contains("k-1"), "{request}");
    let mut new = old;
    let get = "/sources/api/data/document/paths/~1secret/get/security";
    *new.pointer_mut(get).unwrap() = json!([{"admin": []}]);
    work.file("new.obi", new.to_string());
    let review = work.run(&["runtime", "update", "acme", "new.obi"], 3).err;
    let stops = "  the kept login is \"user\", but the new description offers \"admin\"; a call stops until you choose again: \"secret\"\n";
    assert!(review.contains(stops), "{review}");
    let kept = "  the sign-in for the source \"api\" is kept, with the login \"user\" that you chose, and no call uses it until you choose again\n";
    assert!(review.contains(kept), "{review}");
    assert!(!review.contains("It can use a sign-in"), "{review}");
    accept(&work, "acme", "new.obi");
    let stopped = work.run(&["--no-input", "acme", "secret"], 3).err;
    assert!(stopped.contains("CONTEXT_REQUIRED"), "{stopped}");
    assert!(arrived(&seen).is_empty());
    // It goes on once a person chose.
    set(&["--operation", "secret"], json!({"security": ["admin"]}));
    work.ob(&["--no-input", "acme", "secret"]).output().unwrap();
    let (request, _) = arrived(&seen).pop().unwrap();
    assert!(request.contains("k-2"), "{request}");
}

/// A login that is not needed is no reason to take another one. The review says
/// what the next call does, and the service sees what it did.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn an_update_never_puts_an_optional_login_in_place_of_the_chosen_one() {
    let (origin, seen) = service();
    let offers = |security: &Value, place: &str| {
        let mut document = pulled(&origin, 0);
        let api = document.pointer_mut("/sources/api/data/document").unwrap();
        api["components"]["securitySchemes"]["admin"] =
            json!({"type": "apiKey", "in": place, "name": "X-Admin"});
        api["paths"]["/open"]["get"]["security"] = security.clone();
        document.to_string()
    };
    let stops = "; a call stops until you choose again: \"open\"\n";
    let none =
        "; as long as nothing is stored for another login, a call goes on without one: \"open\"\n";
    let user = json!([{"user": []}]);
    let both = json!([{"user": [], "admin": []}]);
    let all = json!({"user": "k-1", "admin": "k-2"});
    for (was, chosen, keys, is, says) in [
        (
            &user,
            json!(["user"]),
            &all,
            json!([{}, {"admin": []}]),
            stops,
        ),
        (
            &user,
            json!(["user"]),
            &all,
            json!([{}, {"user": [], "admin": []}]),
            stops,
        ),
        (
            &both,
            json!(["user", "admin"]),
            &all,
            json!([{}, {"admin": []}]),
            stops,
        ),
        (
            &user,
            json!(["user"]),
            &json!({"user": "k-1"}),
            json!([{}, {"admin": []}]),
            none,
        ),
        // This key would be sent in the address now, so it does not go on.
        (
            &user,
            json!(["user"]),
            &all,
            json!([{}, {"admin": []}]),
            none,
        ),
        (&user, json!(["user"]), &all, json!([{}]), none),
        (&user, json!(["user"]), &all, json!([]), none),
    ] {
        let work = Work::new();
        let place = match says == none && *keys == all && is.as_array().unwrap().len() == 2 {
            true => "query",
            false => "header",
        };
        work.file("tasks.obi", offers(was, "header"));
        work.file("new.obi", offers(&is, place));
        work.run(
            &["runtime", "register", "acme", "tasks.obi", "--at", "acme"],
            0,
        );
        let context = json!({"credentials": {(origin.clone()): keys}, "security": chosen});
        work.file("key.json", context.to_string());
        work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
        let call = ["--no-input", "acme", "open"];
        work.run(&call, 0);
        assert!(arrived(&seen).pop().unwrap().0.contains("k-1"));
        let review = work.run(&["runtime", "update", "acme", "new.obi"], 3).err;
        assert!(review.contains(says), "{is}: {review}");
        accept(&work, "acme", "new.obi");
        let code = if says == stops { 3 } else { 0 };
        let preflight = [
            "invoke",
            "interface:acme",
            "open",
            "--no-input",
            "--preflight",
        ];
        work.run(&preflight, code);
        assert!(arrived(&seen).is_empty(), "{is}");
        work.run(&call, code);
        let sent = arrived(&seen);
        assert_eq!(sent.len(), usize::from(code == 0), "{is}");
        let carried =
            |(request, _): &(String, _)| request.contains("k-1") || request.contains("k-2");
        assert!(!sent.iter().any(carried), "{is}: {sent:?}");
    }
}

/// Where a call has a choice of several bindings, each is told by itself.
#[test]
fn a_choice_that_one_of_several_bindings_does_not_offer_is_told() {
    let work = Work::new();
    let mut old = pulled(NOWHERE, 0);
    old["bindings"]["open.more"] =
        json!({"operation": "open", "source": "api", "data": {"path": "/secret", "method": "get"}});
    let get = "/sources/api/data/document/paths/~1open/get/security";
    *old.pointer_mut(get).unwrap() = json!([{"user": []}]);
    let mut new = old.clone();
    let get = "/sources/api/data/document/paths/~1secret/get/security";
    *new.pointer_mut(get).unwrap() = json!([{"admin": []}]);
    new["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("secret.http");
    work.file("tasks.obi", old.to_string());
    work.file("new.obi", new.to_string());
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let keys = json!({"credentials": {(NOWHERE): {"user": "k-1"}}, "security": ["user"]});
    work.file("key.json", keys.to_string());
    work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
    let review = work.run(&["runtime", "update", "acme", "new.obi"], 3).err;
    let told = "a call stops until you choose again: \"open\" through the binding \"open.more\"\n";
    assert!(review.contains(told), "{review}");
    // The line of a new binding claims no use of the login that it does not take.
    new["bindings"]["open.more"]["data"] = old["bindings"]["open.http"]["data"].clone();
    for (path, signs_in) in [("/secret", false), ("/open", true)] {
        new["bindings"]["open.new"] =
            json!({"operation": "open", "source": "api", "data": {"path": path, "method": "get"}});
        work.file("new.obi", new.to_string());
        let review = work.run(&["runtime", "update", "acme", "new.obi"], 3).err;
        let is_new = format!("calls \"open\" in another way: GET {path} is new; ");
        let line = review.lines().find(|line| line.contains(&is_new));
        let line = line.unwrap_or_else(|| panic!("{review}"));
        assert_eq!(
            line.contains("It can use a sign-in you gave"),
            signs_in,
            "{line}"
        );
    }
}

/// A server chosen by its variables alone is a choice as any other. It goes on
/// where the new version takes it, and else the next call stops, for a source and
/// for one operation: no call goes to the default instead.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_server_chosen_by_its_variables_goes_on_or_stops_the_call() {
    let ((chosen, at_chosen), (default, at_default)) = (service(), service());
    let port = |origin: &str| origin.rsplit(':').next().unwrap().to_owned();
    let (p, other) = (port(&chosen), port(&default));
    let version = |title: &str, servers: Value| {
        let mut document = pulled(&chosen, 0);
        let api = document.pointer_mut("/sources/api/data/document").unwrap();
        api["info"]["title"] = json!(title);
        api["servers"] = servers;
        document.to_string()
    };
    let template = |ports: &[&str]| json!([{"url": "http://127.0.0.1:{p}", "variables": {"p": {"default": other, "enum": ports}}}]);
    let words = format!("the server variable \"p\" as \"{p}\"");
    let kept = format!("the kept choice is {words}, ");
    let choice = json!({"server": {"variables": {"p": p}}});
    let secret = json!({
        "credentials": {(chosen.clone()): {"user": "k-1"}, (default.clone()): {"user": "k-2"}},
        "security": ["user"]
    });
    let stops = "; a call stops until you choose again: ";
    let first = &template(&[&p, &other])[0];
    let mut deeper = first.clone();
    deeper["url"] = json!("http://127.0.0.1:{p}/v2");
    let (two, both) = (json!([first, {"url": default}]), json!([first, deeper]));
    // No call uses one of another protocol, so it is no other place to go to.
    let mut socket = first.clone();
    socket["url"] = json!("ws://127.0.0.1:{p}");
    let unused = json!([{"url": default, "variables": {"p": {"default": other}}}]);
    for of_operation in [false, true] {
        for (servers, says) in [
            (template(&[&p, &other]), None),
            (
                template(&[&other]),
                Some(format!(
                    "{kept}but the new description offers \"{other}\" for \"p\"{stops}"
                )),
            ),
            (
                json!([{"url": default}]),
                Some(format!(
                    "{kept}but the new description has no server variable \"p\"{stops}"
                )),
            ),
            // The choice still leads to one server, the same as before.
            (two.clone(), None),
            (json!([socket, first]), None),
            (
                json!([unused[0], socket]),
                Some(format!(
                    "{kept}but the server of the new description does not use all of that{stops}"
                )),
            ),
            (
                json!([socket]),
                Some(format!(
                    "{kept}but the new description has no server that a call can use with that{stops}"
                )),
            ),
            (
                both.clone(),
                Some(format!(
                    "{kept}and several servers of the new description take that{stops}"
                )),
            ),
            (
                unused.clone(),
                Some(format!(
                    "{kept}but the server of the new description does not use all of that{stops}"
                )),
            ),
        ] {
            let work = Work::new();
            work.file("tasks.obi", version("one", template(&[&p, &other])));
            work.run(
                &["runtime", "register", "acme", "tasks.obi", "--at", "acme"],
                0,
            );
            let set = |more: &[&str], context: &Value| {
                work.file("key.json", context.to_string());
                let set = ["context", "set", "interface:acme", "api", "@key.json"];
                work.run(&[&set[..], more].concat(), 0);
            };
            let mut of_source = secret.clone();
            if !of_operation {
                of_source["server"] = choice["server"].clone();
            }
            set(&[], &of_source);
            if of_operation {
                set(&["--operation", "secret"], &choice);
            }
            let call = ["--no-input", "acme", "secret"];
            work.run(&call, 0);
            assert_eq!(arrived(&at_chosen).len(), 1);
            work.file("new.obi", version("two", servers.clone()));
            let review = work.run(&["runtime", "update", "acme", "new.obi"], 3).err;
            assert!(!review.contains("ob cannot tell"), "{review}");
            match &says {
                Some(says) => assert!(review.contains(&**says), "{says}: {review}"),
                None => assert!(
                    review.contains(&format!("with {words} that you chose"))
                        || review.contains(&format!("and {words} that you chose")),
                    "{review}"
                ),
            }
            accept(&work, "acme", "new.obi");
            let done = work.ob(&call).output().unwrap();
            let code = done.status.code().unwrap();
            let (sent, by_default) = (arrived(&at_chosen), arrived(&at_default));
            assert_eq!(sent.len(), usize::from(says.is_none()), "{servers}");
            match &says {
                None => assert!(code == 0 && sent[0].0.contains("k-1"), "{sent:?}"),
                Some(_) => assert_eq!(code, 3, "{done:?}"),
            }
            // Nobody chose the other server, and its key is stored too.
            assert!(by_default.is_empty(), "{by_default:?}");
        }
    }
}

/// What ob cannot read as a choice is told, for a source and for one operation.
/// It goes on as it is, so that the next call is refused as the last one was.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_choice_that_cannot_be_read_stops_the_call() {
    let (origin, seen) = service();
    let old = pulled(&origin, 0);
    let mut new = old.clone();
    new["sources"]["api"]["data"]["document"]["info"]["title"] = json!("Other");
    for (context, what) in [
        (json!({"server": {"region": "eu"}}), "server"),
        (json!({"security": "user"}), "login"),
    ] {
        for of_operation in [false, true] {
            let work = Work::new();
            work.file("tasks.obi", old.to_string());
            work.file("new.obi", new.to_string());
            work.run(
                &["runtime", "register", "acme", "tasks.obi", "--at", "acme"],
                0,
            );
            work.file("choice.json", context.to_string());
            let set = ["context", "set", "interface:acme", "api", "@choice.json"];
            let scope = ["--operation", "open"];
            let scope = if of_operation {
                &scope[..]
            } else {
                &["--all-operations"]
            };
            work.run(&[&set[..], scope].concat(), 0);
            let call = ["--no-input", "acme", "open"];
            work.run(&call, 3);
            let review = work.run(&["runtime", "update", "acme", "new.obi"], 3).err;
            let told = format!("with a choice of a {what} that ob cannot read, so that calls stop");
            assert!(review.contains(&told), "{review}");
            assert_eq!(
                review.contains("calls \"open\" with a choice"),
                of_operation,
                "{review}"
            );
            accept(&work, "acme", "new.obi");
            work.run(&call, 3);
            assert!(arrived(&seen).is_empty());
        }
    }
}

/// A key that an update kept back does not come back with a later version, when
/// its source was gone or of another kind in between.
#[test]
fn a_source_that_was_gone_comes_back_without_its_key() {
    let first: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
    let mut address = first.clone();
    let scheme = "/sources/api/data/document/components/securitySchemes/key/in";
    *address.pointer_mut(scheme).unwrap() = json!("query");
    let mut without = first.clone();
    for part in ["sources", "bindings"] {
        without.as_object_mut().unwrap().remove(part);
    }
    let mut other = without.clone();
    other["sources"] = json!({"api": {"kind": "a.kind"}});
    for between in [without, other] {
        for withheld in [true, false] {
            let work = Work::new();
            work.file("first.obi", first.to_string());
            work.file("address.obi", address.to_string());
            work.file("between.obi", between.to_string());
            work.run(&["runtime", "register", "acme", "first.obi"], 0);
            let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
            work.file("key.json", key.to_string());
            work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
            let holds = || {
                let held = |bytes: &[u8]| String::from_utf8_lossy(bytes).contains("k-1");
                kept(&work).iter().any(|(_, bytes)| held(bytes))
            };
            if withheld {
                accept(&work, "acme", "address.obi");
                assert!(holds());
            }
            let review = work
                .run(&["runtime", "update", "acme", "between.obi"], 3)
                .err;
            assert!(review.contains("for the source \"api\"") && review.contains("is deleted: "));
            accept(&work, "acme", "between.obi");
            assert!(!holds());
            let review = work.run(&["runtime", "update", "acme", "first.obi"], 3).err;
            assert!(!review.contains("sign-in for the source"), "{review}");
            accept(&work, "acme", "first.obi");
            assert!(work.stored().is_empty());
            let secret = ["invoke", "interface:acme", "secret", "--no-input"];
            assert!(work.run(&secret, 3).err.contains("CONTEXT_REQUIRED"));
        }
    }
}

/// The place to sign in is its whole address. Its query can name another
/// customer of one service, and what was given for the first is not for it.
#[test]
fn another_query_is_another_place_to_sign_in() {
    let work = Work::new();
    let of = |tenant: &str, scopes: &[&str]| {
        let mut document: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
        let api = document.pointer_mut("/sources/api/data/document").unwrap();
        let all = json!({"read": "", "write": ""});
        let token = format!("https://id.test/token?tenant={tenant}");
        api["components"]["securitySchemes"]["key"] = json!({"type": "oauth2", "flows":
            {"clientCredentials": {"tokenUrl": token, "scopes": all}}});
        api["paths"]["/secret"]["get"]["security"] = json!([{"key": scopes}]);
        document.to_string()
    };
    work.file("tasks.obi", of("a", &["read"]));
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
    let review = |new: String| {
        work.file("new.obi", new);
        work.run(&["runtime", "update", "acme", "new.obi"], 3).err
    };
    let said = review(of("b", &["read"]));
    for part in [
        "  signs in at a place it did not: \"https://id.test/token?tenant=<masked>\", for the source \"api\"\n",
        "  the sign-in for the source \"api\" is not used: people sign in for it at another place now\n",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    // Other scopes keep nothing back, and are said.
    let said = review(of("a", &["write"]));
    for part in [
        "  the sign-in for the source \"api\" stays in use\n",
        "  calls with \"key\" of the source \"api\" need the scope \"write\" now, and no longer the scope \"read\"\n",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    accept(&work, "acme", "new.obi");
    assert_eq!(work.stored()[0].1, json!(false));
}

/// One update deletes the key, since it would be sent in an address now, and
/// keeps the login that was chosen. The next review does not speak of a
/// sign-in that is still there.
#[test]
fn a_login_whose_key_an_update_deleted_is_no_sign_in() {
    let work = Work::new();
    let of = |place: &str, title: &str| {
        let mut document: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
        let api = document.pointer_mut("/sources/api/data/document").unwrap();
        api["info"]["title"] = json!(title);
        api["components"]["securitySchemes"]["key"] =
            json!({"type": "apiKey", "in": place, "name": "key"});
        document.to_string()
    };
    work.file("tasks.obi", of("header", "a"));
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let key = json!({"security": ["key"], "credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
    work.file("new.obi", of("query", "a"));
    accept(&work, "acme", "new.obi");
    assert!(
        !work
            .json(&["context", "list", "interface:acme"])
            .to_string()
            .contains(NOWHERE)
    );
    work.file("new.obi", of("query", "b"));
    let review = work.run(&["runtime", "update", "acme", "new.obi"], 3).err;
    let called = "the source \"api\" is still called, with the login \"key\" that you chose\n";
    assert!(
        review.contains(called) && !review.contains("stays in use"),
        "{review}"
    );
}

/// Where the description does not say as it should where people sign in, ob cannot tell
/// that it is the same place. An update says so and does not use what was given before.
/// The same description of it in both versions changes nothing.
#[test]
fn a_sign_in_that_cannot_be_read_is_told_and_keeps_a_credential_back() {
    let work = Work::new();
    let of = |url: &str, title: &str| {
        let mut document: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
        let api = document.pointer_mut("/sources/api/data/document").unwrap();
        api["info"]["title"] = json!(title);
        api["components"]["securitySchemes"]["key"] = json!({"type": "oauth2", "flows":
            {"clientCredentials": {"tokenUrl": url, "scopes": {}},
             "implicit": {"scopes": {}}}});
        document.to_string()
    };
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    let whole = of("https://id.test/token", "a").replace(r#","implicit":{"scopes":{}}"#, "");
    assert!(!whole.contains("implicit"));
    let place = r#""/components/securitySchemes/key/flows/implicit""#;
    let untold = format!(
        "  ob cannot tell every place to sign in for the source \"api\": it cannot read the sign-in at {place} of the description\n"
    );
    let back = "  the sign-in for the source \"api\" is not used: ob cannot tell whether people sign in for it at the same place\n";
    let stays = "  the sign-in for the source \"api\" stays in use\n";
    let broken = of("https://id.test/token", "a");
    for (name, was, is, all, none) in [
        ("breaks", &whole, &broken, vec![&*untold, back], stays),
        ("mended", &broken, &whole, vec![back], &*untold),
        // What the unread flow says is the same, and so is all that ob reads.
        (
            "same",
            &broken,
            &of("https://id.test/token", "b"),
            vec![stays],
            &*untold,
        ),
    ] {
        work.file("was.obi", was);
        work.run(&["runtime", "register", name, "was.obi"], 0);
        let interface = format!("interface:{name}");
        work.run(&["context", "set", &interface, "api", "@key.json"], 0);
        work.file("new.obi", is);
        let said = work.run(&["runtime", "update", name, "new.obi"], 3).err;
        for part in all {
            assert!(said.contains(part), "{name} {part}: {said}");
        }
        assert!(
            !said.contains(none) && !said.contains("k-1"),
            "{name}: {said}"
        );
    }
}

/// Other spacing alone is said to be that, whatever is stored.
#[test]
fn an_update_says_when_only_the_spacing_differs() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let key = json!({"credentials": {(NOWHERE): {"key": "k-1"}}});
    work.file("key.json", key.to_string());
    work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
    work.file("tasks.obi", format!("{} ", document(NOWHERE)));
    let update = ["runtime", "update", "acme"];
    let review = work.run(&update, 3).err;
    let lines =
        "  it says the same in other bytes\n  the sign-in for the source \"api\" stays as it is\n";
    assert!(review.contains(lines), "{review}");
    // Other words that no call uses are something else.
    let mut other: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
    other["bindings"]["open.http"]["description"] = json!("Says more");
    work.file("tasks.obi", other.to_string());
    let review = work.run(&update, 3).err;
    let lines = [
        "  nothing that ob calls differs\n",
        "  changes what no call uses: \"description\" of the binding \"open.http\"\n",
    ];
    assert!(lines.iter().all(|line| review.contains(line)), "{review}");
    assert!(!review.contains("other bytes"), "{review}");
    // Where the file is gone, another one can be given.
    fs::remove_file(work.path("tasks.obi")).unwrap();
    let gone = work.run(&update, 2).err;
    let hint = "hint: ob runtime update acme <obi> reads the document you give\n";
    assert!(gone.contains(hint) && !gone.contains("ob init"), "{gone}");
}

/// The ID of the one registration under this name, as a program reads it from
/// the runtime's own interface, which is the one that a person is shown.
fn told(work: &Work, name: &str) -> String {
    let list = answer(work, "listInterfaces", json!(null));
    let mut all = list["interfaces"].as_array().unwrap().iter();
    let id = &all.find(|one| one["name"] == name).unwrap()["id"];
    let shown = work.json(&["runtime", "show", name]);
    assert_eq!(id, &shown["interface"]["id"]);
    id.as_str().unwrap().to_owned()
}

/// A program can tell one registration from another through the runtime's own
/// interface: by an ID that an update and a path leave alone, and that no
/// other registration has, one of the same name and bytes included.
#[test]
fn a_program_can_tell_one_registration_from_another() {
    let work = Work::new();
    let text = document(NOWHERE);
    let register = |name: &str| {
        let given = json!({"name": name, "document": text});
        let answer = answer(&work, "registerInterface", given);
        let id = answer["interface"]["id"].as_str().unwrap().to_owned();
        assert_eq!(id, told(&work, name));
        id
    };
    let (acme, other) = (register("acme"), register("other"));
    assert_ne!(acme, other);

    work.run(&["runtime", "expose", "acme", "--at", "acme"], 0);
    work.run(&["runtime", "expose", "acme", "secret", "--at", "tell"], 0);
    assert_eq!(told(&work, "acme"), acme);
    work.run(&["runtime", "unexpose", "acme", "--at", "acme"], 0);
    assert_eq!(told(&work, "acme"), acme);
    work.file("new.obi", text.replace("\"4\"", "\"5\""));
    accept(&work, "acme", "new.obi");
    let list = answer(&work, "listInterfaces", json!(null));
    assert_eq!(list["interfaces"][0]["version"], "5");
    assert_eq!(told(&work, "acme"), acme);

    answer(&work, "removeInterface", json!({"name": "acme"}));
    let again = register("acme");
    assert!(again != acme && again != other);
    assert_eq!(told(&work, "other"), other);

    // Nobody can say which one a damaged record is.
    fs::write(work.record("other"), "damaged").unwrap();
    let list = answer(&work, "listInterfaces", json!(null));
    assert_eq!(list["interfaces"].as_array().unwrap().len(), 1);
    let unreadable = list["unreadable"][0].as_object().unwrap();
    let members: Vec<_> = unreadable.keys().collect();
    assert_eq!(members, ["hints", "message", "name"]);
}

/// The file of a program in a folder of the test.
fn program(work: &Work, folder: &str, name: &str) -> PathBuf {
    work.path(&format!("{folder}/{name}{}", std::env::consts::EXE_SUFFIX))
}
/// A program `name` in `bin` that notes its first word and the TOKEN it gets,
/// and prints them. One that `waits` does so before it prints, while there is
/// a file `hold`.
fn tool(work: &Work, name: &str, waits: bool) {
    fs::create_dir_all(work.path("bin")).unwrap();
    let file = program(work, "bin", name);
    #[cfg(unix)]
    {
        // A shell that runs the one before reads on in that one.
        let _ = fs::remove_file(&file);
        let wait = if waits {
            "while [ -e hold ]; do sleep 0.02; done\n"
        } else {
            ""
        };
        let script = format!(
            "#!/bin/sh\ncat > /dev/null\ncd '{}'\necho \"$1 $TOKEN\" >> ran\n{wait}echo \"\\\"$1 $TOKEN\\\"\"\n",
            work.path("").display()
        );
        fs::write(&file, script).unwrap();
        programs::executable(&file);
    }
    #[cfg(windows)]
    {
        // One that runs can only be moved.
        let _ = fs::rename(&file, file.with_extension("old"));
        let (bin, folder) = (work.path("bin"), work.path(""));
        let waits = if waits { "waits" } else { "" };
        let paths = [&bin, &folder].map(|path| path.to_str().unwrap());
        programs::install_script(&file, &[name, paths[0], "tells", paths[1], waits]);
    }
}
fn with_tools(work: &Work, args: &[&str]) -> Command {
    let mut command = work.ob(args);
    let folders = programs::FOLDERS.iter().map(PathBuf::from);
    let path = std::iter::once(work.path("bin")).chain(folders);
    command.env("PATH", std::env::join_paths(path).unwrap());
    command
}

/// A record that is gone altogether, without a network. Its commands come back
/// under a new ID, whoever asks for them, and no sign-in does, though the
/// document and the name are the same. The others keep theirs, an edited copy
/// included, and use them.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_lost_registration_comes_back_without_its_sign_in() {
    for by_a_person in [true, false] {
        let work = Work::new();
        let (origin, seen) = service();
        tool(&work, "ob", false);
        work.run(&RESTORE, 0);
        let text = work
            .run(&["show", "interface:documents", "-F", "json"], 0)
            .out;
        work.file("mine.obi", text.replacen("The document's text", "Mine", 1));
        work.file("tasks.obi", document(&origin));
        for (name, file) in [("mine", "mine.obi"), ("other", "tasks.obi")] {
            work.run(&["runtime", "register", name, file, "--at", name], 0);
        }
        let set = |name: &str, source: &str, value: Value| {
            work.file("value.json", value.to_string());
            work.run(&["context", "set", name, source, "@value.json"], 0);
        };
        let token = |value: &str| json!({"environment": {"TOKEN": value}});
        set("interface:documents", "ob", token("k-lost"));
        set("interface:mine", "ob", token("k-mine"));
        set(
            "interface:other",
            "api",
            json!({"credentials": {(origin.clone()): {"key": "k-1"}}}),
        );
        let signed_in = || {
            let call = [
                "--preflight",
                "--no-input",
                "-F",
                "json",
                "docs",
                "validate",
                "--document",
                "{}",
            ];
            work.run(&call, 0).out.contains("TOKEN")
        };
        assert!(signed_in());
        let ids = || ["documents", "mine", "other"].map(|name| told(&work, name));
        let [lost, mine, other] = ids();

        fs::remove_file(work.record("documents")).unwrap();
        let mut restore = if by_a_person {
            work.ob(&RESTORE)
        } else {
            work.file("name.json", r#"{"name": "documents"}"#);
            let mut call = work.ob(&["runtime", "call", "restoreBundledInterface"]);
            call.stdin(fs::File::open(work.path("name.json")).unwrap());
            call
        };
        for proxy in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            restore.env(proxy, NOWHERE);
        }
        arrived(&seen);
        let restored = Run::of(&["restore"], restore.output().unwrap(), 0);
        assert!(arrived(&seen).is_empty());
        let notice = "a sign-in may have to be given again: ob uses none that was stored for an earlier registration of interface:documents";
        let [now, ..] = ids();
        assert_ne!(now, lost);
        if by_a_person {
            assert!(restored.err.contains(notice), "{restored:?}");
        } else {
            let answer: Value = serde_json::from_str(&restored.out).unwrap();
            assert_eq!(answer["interface"]["id"], now);
            assert_eq!(answer["sameRegistration"], false);
            let warnings = answer["warnings"].as_array().unwrap();
            assert_eq!(
                (warnings.len(), &warnings[0]["message"]),
                (1, &json!(notice))
            );
            // The advice too that a person gets.
            let hints = [
                "ob context set interface:documents <source> - stores one",
                "ob context list shows what is stored, also for a registration that is gone",
            ];
            assert_eq!(warnings[0]["hints"], json!(hints));
        }
        assert_eq!(ids(), [now, mine, other]);
        assert!(!signed_in());
        assert!(
            work.stored()
                .contains(&(format!("interface:id:{lost}"), json!(true)))
        );

        let call = ["--no-input", "mine", "validate", "--document", "{}"];
        let copy = with_tools(&work, &call).output().unwrap();
        assert_eq!(Run::of(&call, copy, 0).out, "\"runtime k-mine\"\n");
        work.run(&["--no-input", "other", "secret"], 0);
        assert!(arrived(&seen)[0].0.contains("k-1"));
        set("interface:documents", "ob", token("k-new"));
        assert!(signed_in());
    }
}

/// The line that has the ID is damaged, and so perhaps the ID. It looks like
/// one still, and what is stored for the real one is left behind. ob says so.
#[test]
fn a_damaged_id_leaves_no_sign_in_behind_in_silence() {
    let work = Work::new();
    let was = earlier(&work);
    let whole = fs::read_to_string(work.record("documents")).unwrap();
    let first = if was.starts_with('0') { "1" } else { "0" };
    let another = was.replacen(&was[..1], first, 1);
    let notice = "a sign-in may have to be given again: ob uses none that was stored for an earlier registration of interface:documents";
    for (damaged, says) in [
        (whole.replacen(&was, &another, 1), true),
        // The ID itself is whole, so the sign-in is found.
        (
            whole.replacen("\"registered\":\"2", "\"registered\":\"1", 1),
            false,
        ),
    ] {
        assert_ne!(damaged, whole);
        fs::write(work.record("documents"), damaged).unwrap();
        let name = json!({"name": "documents"});
        let restored = answer(&work, "restoreBundledInterface", name);
        let warnings = restored["warnings"].to_string();
        assert_eq!(warnings.contains(notice), says, "{restored}");
        // Either way the line is damaged, so ob cannot say that it is the same.
        assert_eq!(restored["sameRegistration"], false, "{restored}");
        assert_eq!(id(&work, "documents") != was, says);
        assert_eq!(work.stored()[0].0, format!("interface:id:{was}"));
    }
}

/// The value is waited for, and meanwhile the name goes to another registration.
/// No call would use what is stored then, so nothing is, and ob says so.
#[test]
fn nothing_is_stored_for_a_registration_that_is_gone() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    let register = ["runtime", "register", "acme", "tasks.obi"];
    work.run(&register, 0);
    let pipe = programs::Pipe::new(&work.path(""), "value.json");
    let value = format!("@{}", pipe.name);
    let mut set = work.ob(&["context", "set", "interface:acme", "api", &value]);
    set.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let set = set.spawn().unwrap();
    pipe.gives("{\"credentials\":{}}", || {
        work.run(&["runtime", "remove", "acme"], 0);
        work.run(&register, 0);
    });
    let ended = Run::of(&["set"], set.wait_with_output().unwrap(), 3);
    let says = "interface:acme was registered again before the value was given. Nothing was stored";
    assert!(ended.err.contains(says), "{ended:?}");
    assert_eq!(work.stored(), []);
}

/// The connection of the next call, and what it asks for.
fn next(service: &TcpListener) -> (std::net::TcpStream, String) {
    let start = Instant::now();
    service.set_nonblocking(true).unwrap();
    let stream = loop {
        match service.accept() {
            Ok((stream, _)) => break stream,
            Err(error) => assert!(start.elapsed() < Duration::from_secs(20), "{error}"),
        }
        thread::sleep(Duration::from_millis(5));
    };
    stream.set_nonblocking(false).unwrap();
    let request = Request::read(&stream);
    let sent = format!("{} {:?}", request.line, request.fields);
    (stream, sent)
}
/// What `call` prints once the service has answered it with `value`.
fn ends(call: std::process::Child, mut stream: std::net::TcpStream, value: &str) {
    stream.write_all(value.as_bytes()).unwrap();
    drop(stream);
    let run = Run::of(&["call"], call.wait_with_output().unwrap(), 0);
    assert_eq!(run.out, format!("{value}\n"));
}
const ANSWER: &str = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 5\r\nConnection: close\r\n\r\n";

/// A call keeps the version it began with: it ends once, with the answer of
/// the service it went to. Only an accepted update switches the calls after it,
/// those of every path at once.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn an_open_call_ends_on_the_version_it_began_with() {
    let work = Work::new();
    let services = [(); 2].map(|()| TcpListener::bind("127.0.0.1:0").unwrap());
    let origins = services
        .each_ref()
        .map(|service| format!("http://{}", service.local_addr().unwrap()));
    let key = |at: usize| {
        let key = json!({"credentials": {(origins[at].clone()): {"key": format!("k-{at}")}}});
        work.file("key.json", key.to_string());
        work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
    };
    work.file("tasks.obi", document(&origins[0]));
    let register = [
        "runtime",
        "register",
        "acme",
        "tasks.obi",
        "--at",
        "my tasks",
    ];
    work.run(&register, 0);
    work.run(&["runtime", "expose", "acme", "secret", "--at", "tell"], 0);
    key(0);
    let paths = [&["my", "tasks", "secret"][..], &["tell"]];
    let begin = |path: &[&str]| {
        let mut call = work.ob(&[&["--no-input"][..], path].concat());
        call.stdout(Stdio::piped()).stderr(Stdio::piped());
        call.spawn().unwrap()
    };
    // Which service each path calls, with its key and no other.
    let both_call = |at: usize| {
        for path in paths {
            let call = begin(path);
            let (mut stream, sent) = next(&services[at]);
            assert!(sent.starts_with("GET /secret "), "{sent}");
            assert!(sent.contains(&format!("k-{at}")), "{sent}");
            stream.write_all(ANSWER.as_bytes()).unwrap();
            ends(call, stream, "\"new\"");
        }
    };
    // One has the first part of its answer, the other has none yet.
    let open = paths.map(|path| {
        let call = begin(path);
        let (stream, sent) = next(&services[0]);
        assert!(sent.contains("k-0"), "{sent}");
        (call, stream)
    });
    let [(first, mut half), (second, mut none)] = open;
    half.write_all(format!("{ANSWER}\"o").as_bytes()).unwrap();

    // Another text at the source, a review that waits and a yes to another one
    // change no call.
    work.file("tasks.obi", document(&origins[1]));
    both_call(0);
    let update = ["runtime", "update", "acme"];
    let offered = offered(&work.run(&update, 3));
    let another = digest("another");
    let wrong = [&update[..], &["--accept", &another]].concat();
    work.run(&wrong, 3);
    both_call(0);
    work.run(&[&update[..], &["--accept", &offered]].concat(), 0);
    key(1);
    both_call(1);

    half.write_all(b"ld\"").unwrap();
    drop(half);
    let run = Run::of(&["call"], first.wait_with_output().unwrap(), 0);
    assert_eq!(run.out, "\"old\"\n");
    none.write_all(ANSWER.as_bytes()).unwrap();
    ends(second, none, "\"old\"");
    for service in &services {
        let more = service.accept().unwrap_err();
        assert_eq!(more.kind(), std::io::ErrorKind::WouldBlock);
    }
}

/// The same for a call that runs a program: the one that runs is neither
/// stopped nor run again.
#[test]
fn a_running_program_ends_on_the_version_it_began_with() {
    let work = Work::new();
    tool(&work, "notes", true);
    let document = |command: &str| {
        let file = "bin \"notes\"\ncmd \"list\" { output \"json\" framing=\"json\" }\ncmd \"show\" { output \"json\" framing=\"json\" }\n";
        json!({
            "openbindings": "0.2.0", "operations": {"read": {}},
            "sources": {"cli": {"kind": "local.usage-7.7.r1", "data": {"document": file}}},
            "bindings": {"read.cli": {"operation": "read", "source": "cli", "data": {"command": command}}}
        })
        .to_string()
    };
    work.file("notes.obi", document("list"));
    let register = ["runtime", "register", "acme", "notes.obi", "--at", "acme"];
    work.run(&register, 0);
    work.run(&["runtime", "expose", "acme", "read", "--at", "tell"], 0);
    let token = json!({"environment": {"TOKEN": "k-1"}});
    work.file("token.json", token.to_string());
    work.run(
        &["context", "set", "interface:acme", "cli", "@token.json"],
        0,
    );
    let paths = [&["--no-input", "acme", "read"][..], &["--no-input", "tell"]];
    let both_run = |command: &str| {
        for path in paths {
            let run = with_tools(&work, path).output().unwrap();
            let printed = format!("\"{command} k-1\"\n");
            assert_eq!(Run::of(path, run, 0).out, printed);
        }
    };
    let ran = || fs::read_to_string(work.path("ran")).unwrap_or_default();

    work.file("hold", "");
    let open = paths.map(|path| {
        let mut call = with_tools(&work, path);
        call.stdout(Stdio::piped()).stderr(Stdio::piped());
        call.spawn().unwrap()
    });
    let start = Instant::now();
    while ran() != "list k-1\n".repeat(2) {
        assert!(start.elapsed() < Duration::from_secs(20), "{}", ran());
        thread::sleep(Duration::from_millis(5));
    }
    tool(&work, "notes", false);

    work.file("notes.obi", document("show"));
    both_run("list");
    let update = ["runtime", "update", "acme"];
    let offered = offered(&work.run(&update, 3));
    let another = digest("another");
    let wrong = [&update[..], &["--accept", &another]].concat();
    work.run(&wrong, 3);
    both_run("list");
    work.run(&[&update[..], &["--accept", &offered]].concat(), 0);
    both_run("show");

    fs::remove_file(work.path("hold")).unwrap();
    for call in open {
        let run = Run::of(&["call"], call.wait_with_output().unwrap(), 0);
        assert_eq!(run.out, "\"list k-1\"\n");
    }
    let expected = ["list k-1\n".repeat(6), "show k-1\n".repeat(2)].concat();
    assert_eq!(ran(), expected);
}

/// The lock that every ob holds while it changes a record.
fn writers_lock(work: &Work) -> fs::File {
    let lock = work.path("config/interfaces/.lock");
    fs::File::options().write(true).open(lock).unwrap()
}

/// Puts each of two records in place in turn, as fast as it can, while `calls`
/// are made. Like any ob, it has the lock then.
fn while_changing(work: &Work, name: &str, records: [&[u8]; 2], calls: impl Fn()) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let files = [0, 1].map(|at| {
        let file = work.record(name).with_extension(format!("next-{at}"));
        fs::copy(work.record(name), &file).unwrap();
        fs::write(&file, records[at]).unwrap();
        file
    });
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            let next = work.record(name).with_extension("next");
            let lock = writers_lock(work);
            while !done.load(Ordering::Relaxed) {
                for file in &files {
                    fs::copy(file, &next).unwrap();
                    lock.lock().unwrap();
                    // On Windows whoever looks at the file can be in the way.
                    let start = Instant::now();
                    while let Err(error) = fs::rename(&next, work.record(name)) {
                        let limit = Duration::from_secs(if cfg!(windows) { 5 } else { 0 });
                        assert!(start.elapsed() < limit, "{error}");
                    }
                    lock.unlock().unwrap();
                }
            }
        });
        // Also where a call fails, so that the test ends.
        struct End<'a>(&'a AtomicBool);
        impl Drop for End<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let _end = End(&done);
        calls();
    });
}

/// While another ob replaces a record, a look can find none, on Windows for a
/// moment. The command is not gone then: it neither becomes an unknown word nor
/// leaves its word to the shortcut that it goes before.
#[test]
fn a_record_that_is_away_for_a_moment_leaves_its_words_to_nothing_else() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.run(&["shortcut", "add", "tell", "tasks.obi"], 0);
    work.run(&["runtime", "register", "tasks", "tasks.obi"], 0);
    for path in ["tell", "ask"] {
        work.run(&["runtime", "expose", "tasks", "open", "--at", path], 0);
    }
    for path in ["tell", "ask"] {
        let call = ["--preflight", "-F", "json", path];
        let there = work.run(&call, 0);
        assert_eq!(
            serde_json::from_str::<Value>(&there.out).unwrap()["binding"],
            "open.http"
        );
        assert_eq!(during_gap(&work, "tasks", &call, 0), there);
    }
}

/// If two records conflict, missing one cannot authorize the other.
#[test]
fn a_conflict_stays_a_conflict_during_replacement() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    for name in ["one", "two"] {
        work.run(&["runtime", "register", name, "tasks.obi", "--at", name], 0);
    }
    rewrite(&work, "two", |facts| {
        facts["exposures"][0]["address"] = json!(["one"]);
    });
    let args = ["one", "--help"];
    let refused = work.run(&args, 2);
    assert!(refused.err.contains("so ob runs neither"), "{refused:?}");
    assert_eq!(during_gap(&work, "two", &args, 2), refused);
}

/// A record of an earlier ob can have a path that begins with the later command
/// `describe`. Neither runs, the hint frees the word, and help is there meanwhile.
#[test]
fn a_registered_command_that_is_also_describe_stops_the_call_and_not_its_help() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    let register = |name: &str| {
        let args = ["runtime", "register", name, "tasks.obi", "--at", name];
        work.run(&args, 0);
    };
    let helps = || {
        for args in [&["describe", "--help"][..], &["help", "describe"]] {
            let help = work.run(args, 0);
            assert!(
                help.out.contains("Usage: ob describe [<obi>]") && help.err.is_empty(),
                "{args:?}: {help:?}"
            );
        }
    };
    for (name, address) in [("one", ["describe", "one"]), ("two", ["describe", "two"])] {
        register(name);
        rewrite(&work, name, |facts| {
            facts["exposures"][0]["address"] = json!(address);
        });
    }
    helps();
    let [one, two] = [
        ["runtime", "unexpose", "one", "--at", "describe one"],
        ["runtime", "unexpose", "two", "--at", "describe two"],
    ];
    let both = Run {
        out: String::new(),
        err: "error: ob describe is also a command of interface:one. Nothing ran\nhint: to free the word describe, run ob runtime unexpose one --at 'describe one' and ob runtime unexpose two --at 'describe two'\n".into(),
    };
    for args in [&["describe"][..], &["describe", "tasks.obi"]] {
        assert_eq!(work.run(args, 2), both, "{args:?}");
    }
    work.run(&one, 0);
    let left = work.run(&["describe"], 2);
    assert!(
        left.err
            .contains("run ob runtime unexpose two --at 'describe two'\n"),
        "{left:?}"
    );
    work.run(&two, 0);
    work.run(&["describe"], 0);

    // One that ob cannot read may have such a path.
    fs::write(work.record("two"), "damaged").unwrap();
    let unclear = work.run(&["describe"], 2);
    assert!(
        unclear
            .err
            .contains("cannot check whether describe already names a command"),
        "{unclear:?}"
    );
    helps();
}

fn during_gap(work: &Work, name: &str, call: &[&str], code: i32) -> Run {
    let lock = writers_lock(work);
    let away = work.record(name).with_extension("away");
    lock.lock().unwrap();
    fs::rename(work.record(name), &away).unwrap();
    let mut ob = work
        .ob(call)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(1500));
    let early = ob.try_wait().unwrap();
    fs::rename(&away, work.record(name)).unwrap();
    lock.unlock().unwrap();
    let output = ob.wait_with_output().unwrap();
    assert!(early.is_none(), "returned during replacement: {output:?}");
    Run::of(call, output, code)
}

/// An update may be accepted at any moment of a call. The path, the options
/// and what is called are those of one version.
#[test]
fn no_call_is_of_two_versions() {
    let work = Work::new();
    // Any program that every computer has. It does not run.
    let shell = if cfg!(windows) { "cmd" } else { "sh" };
    let document = |operations: &[(&str, &str, &str)]| {
        let mut document = json!({
            "openbindings": "0.2.0", "operations": {}, "bindings": {},
            "sources": {"cli": {"kind": "local.usage-7.7.r1", "data": {"document":
                &(format!("bin \"{shell}\"\n") + "cmd \"first\" { arg \"[word]\" }\ncmd \"mixed\" { arg \"[word]\" }\ncmd \"second\" { arg \"[word]\" }\n")}}}
        });
        for (operation, option, command) in operations {
            document["operations"][operation] = json!({"input": {
                "type": "object", "properties": {(*option): {"type": "string"}}
            }});
            document["bindings"][format!("{operation}.cli")] = json!({
                "operation": operation, "source": "cli",
                "data": {"command": command, "input": {"args": {"word": option}}}
            });
        }
        document.to_string()
    };
    work.file("tool.obi", document(&[("one", "a", "first")]));
    work.run(&["runtime", "register", "acme", "tool.obi"], 0);
    work.run(&["runtime", "expose", "acme", "one", "--at", "tell"], 0);
    let first = fs::read(work.record("acme")).unwrap();
    // `tell` leads to the other operation now. The one it led to is another.
    let second = document(&[("one", "a", "mixed"), ("two", "b", "second")]);
    work.file("new.obi", second);
    accept(&work, "acme", "new.obi");
    work.run(&["runtime", "unexpose", "acme", "--at", "tell"], 0);
    let other = ["runtime", "expose", "acme", "two", "--at", "tell"];
    let asked = work.run(&other, 3).err;
    assert!(
        asked.contains("could now reach \"two\" of interface:acme,"),
        "{asked}"
    );
    work.run(&[&other[..], &["--reuse"]].concat(), 0);
    let second = fs::read(work.record("acme")).unwrap();
    while_changing(&work, "acme", [&first, &second], || {
        let mut seen = [0; 2];
        for _ in 0..60 {
            let call = ["--preflight", "-F", "json", "tell", "--a", "x"];
            let run = work.ob(&call).output().unwrap();
            let (out, err) = (
                String::from_utf8_lossy(&run.stdout),
                String::from_utf8_lossy(&run.stderr),
            );
            let words = out.contains(r#""words":["first","x"]"#);
            let refused = run.status.code() == Some(2) && format!("{out}{err}").contains("--a");
            assert!(words != refused, "{run:?}");
            seen[usize::from(refused)] += 1;
        }
        assert!(seen.iter().all(|times| *times > 0), "{seen:?}");
    });
}

/// A name can be given to another registration at any moment of a call. The call
/// is then of one of the two: no document meets the sign-in of the other, nor
/// the server that was chosen with it, which settles what ob would ask.
#[test]
fn a_call_by_name_is_of_one_registration() {
    let credentials = json!({(NOWHERE): {"key": "k-1"}});
    let mut several: Value = serde_json::from_str(&document(NOWHERE)).unwrap();
    several["sources"]["api"]["data"]["document"]["servers"] = json!([
        {"url": "http://127.0.0.1:{p}", "variables": {"p": {"default": "8"}}},
        {"url": "http://127.0.0.1:7"},
    ]);
    let chosen = json!({"server": {"variables": {"p": "9"}}, "credentials": credentials});
    let alone = json!({"credentials": credentials});
    for more in [&[][..], &["--native"]] {
        is_of_one_registration(&several.to_string(), &chosen, more);
        is_of_one_registration(&document(NOWHERE), &alone, more);
    }
}
fn is_of_one_registration(text: &str, key: &Value, more: &[&str]) {
    let work = Work::new();
    work.file("key.json", key.to_string());
    work.file("tasks.obi", text);
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
    let first = fs::read(work.record("acme")).unwrap();
    fs::remove_file(work.record("acme")).unwrap();
    work.file("tasks.obi", text.replace("secret.http", "another.http"));
    work.run(&["runtime", "register", "acme", "tasks.obi"], 0);
    let second = fs::read(work.record("acme")).unwrap();
    while_changing(&work, "acme", [&first, &second], || {
        let mut seen = [0; 2];
        for _ in 0..200 {
            let call = [
                "invoke",
                "interface:acme",
                "secret",
                "--preflight",
                "--no-input",
                "-F",
                "json",
            ];
            let run = work.ob(&call).args(more).output().unwrap();
            let said = [run.stdout, run.stderr].concat();
            let said = String::from_utf8_lossy(&said);
            let of = |binding: &str| said.contains(&format!(r#""binding":"{binding}""#));
            match run.status.code() {
                Some(0) => assert!(of("secret.http") && !of("another.http"), "{said}"),
                Some(3) if of("another.http") => assert!(!of("secret.http"), "{said}"),
                // The one it began with is gone.
                Some(3) => {
                    let gone = "was removed while this call began";
                    assert!(of("secret.http") && said.contains(gone), "{said}");
                    continue;
                }
                _ => {
                    let gone = "interface:acme was removed after this call began, and another";
                    assert!(said.contains(gone), "{said}");
                    continue;
                }
            }
            seen[usize::from(run.status.code() == Some(3))] += 1;
        }
        assert!(seen.iter().all(|times| *times > 0), "{seen:?}");
    });
}

/// `ob` with this ob alone in PATH, for a caller that has only an OBI. The
/// described command is of the same file, so ob runs it in memory.
fn caller(work: &Work, args: &[&str], code: i32) -> Run {
    let ob = Path::new(env!("CARGO_BIN_EXE_ob"));
    finds(work, ob.parent().unwrap(), args, code)
}
/// `ob` with one folder in PATH.
fn finds(work: &Work, folder: &Path, args: &[&str], code: i32) -> Run {
    let call = work.ob(args).env("PATH", folder).output().unwrap();
    Run::of(args, call, code)
}

/// What ob runtime describe prints is all that a caller needs. It still leads
/// to the same operations after others came, and to nothing after a move.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn the_obi_of_the_commands_is_enough_to_call_them() {
    let work = Work::new();
    let (origin, seen) = service();
    work.file("tasks.obi", commands(&origin));
    work.run(
        &["runtime", "register", "acme", "tasks.obi", "--at", "shop"],
        0,
    );
    let one = ["runtime", "expose", "acme", "listTasks", "--at", "open now"];
    work.run(&one, 0);
    let before = kept(&work);
    let told = work.run(&["runtime", "describe", "acme"], 0);
    assert_eq!(kept(&work), before);
    assert_eq!(arrived(&seen).len(), 0);
    assert!(!told.out.contains(&origin), "{told:?}");
    let left_out = "warning: left out elsewhere: cannot be called: ";
    assert!(told.err.contains(left_out), "{told:?}");
    assert!(!told.err.contains('\u{1b}'), "{told:?}");
    work.file("told.obi", &told.out);
    work.run(&["validate", "told.obi", "--kinds"], 0);

    let open = r#"{"status":"open"}"#;
    let call = |binding: &str, input: &[&str], code| {
        let args = ["invoke", "told.obi", "listTasks", "--no-input", "--binding"];
        caller(&work, &[&args[..], &[binding], input].concat(), code)
    };
    let given = ["--input", open];
    for binding in ["ob shop listTasks", "ob open now"] {
        assert_eq!(call(binding, &given, 0).out, "[1]\n");
        assert_eq!(arrived(&seen).len(), 1);
        // The command would refuse it, so it is not started.
        let none = call(binding, &[], 3);
        assert!(
            none.err.contains("refused the call: input failed"),
            "{none:?}"
        );
        assert_eq!(arrived(&seen).len(), 0);
    }

    // Another operation has the spelled name now, and the exact key still leads.
    let more = commands(&origin).replace(
        "\"secret\":{}",
        "\"secret\":{},\"list-tasks\":{\"input\":{\"type\":\"object\"}}",
    );
    assert_ne!(more, commands(&origin));
    work.file("more.obi", more);
    accept(&work, "acme", "more.obi");
    assert_eq!(call("ob shop listTasks", &given, 0).out, "[1]\n");
    assert_eq!(arrived(&seen).len(), 1);
    work.run(&["runtime", "unexpose", "acme", "--at", "shop"], 0);
    work.run(&["runtime", "expose", "acme", "--at", "store"], 0);
    call("ob shop listTasks", &given, 1);
    assert_eq!(arrived(&seen).len(), 0);
}

/// A service can repeat the key in its error, and the key can be a word that ob
/// says itself. The caller of a described command sees the words and no echo, and
/// the description says nothing of what is stored.
#[cfg(unix)]
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn the_caller_of_a_described_command_sees_no_stored_key() {
    let work = Work::new();
    let (origin, seen) = service();
    work.file("tasks.obi", commands(&origin).replace("/secret", "/echo"));
    let register = ["runtime", "register", "acme", "tasks.obi", "--at", "shop"];
    work.run(&register, 0);
    let key = json!({"credentials": {(origin.clone()): {"key": "answered"}}});
    work.file("key.json", key.to_string());
    work.run(&["context", "set", "interface:acme", "api", "@key.json"], 0);
    let told = work.run(&["runtime", "describe", "acme"], 0);
    assert!(!told.out.contains("answered") && !told.err.contains("answered"));
    work.file("told.obi", &told.out);
    for way in [
        &["shop", "--exact", "secret"][..],
        &["-F", "json", "shop", "secret"],
        &["invoke", "interface:acme", "secret"],
        &["invoke", "told.obi", "secret", "--no-input"],
        &["invoke", "told.obi", "secret", "--no-input", "-F", "json"],
    ] {
        let failed = caller(&work, way, 1);
        let sent = arrived(&seen);
        assert!(sent.len() == 1 && sent[0].0.contains("answered"), "{way:?}");
        assert_eq!(failed.out, "", "{way:?}");
        assert!(failed.err.contains("<masked>"), "{way:?}: {}", failed.err);
        let said = failed.err.matches("answered").count();
        let words = failed.err.matches("answered with status 500").count();
        assert!(said == words && said > 0, "{way:?}: {}", failed.err);
        println!("{way:?}\n{}", failed.err);
    }
}

/// A binding can pass on the whole input, and then {} and no input are two
/// calls: to a service with it as the body, and to a program that reads it.
/// The command, ob invoke and the OBI of the commands agree on which it is.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn no_input_is_not_an_empty_object() {
    let work = Work::new();
    let (origin, seen) = service();
    let input = json!({"type": "object", "properties": {"n": {"type": "integer"}}});
    let api = json!({
        "openapi": "3.1.0", "info": {"title": "Tasks", "version": "1"},
        "servers": [{"url": origin}],
        "paths": {"/open": {"post": {
            "requestBody": {"content": {"application/json": {"schema": input}}},
            "responses": {"200": {"description": "Done", "content": {"application/json": {"schema": {}}}}}
        }}}
    });
    let both = json!({
        "openbindings": "0.2.0",
        "operations": {"send": {"input": input}, "keep": {"input": input}},
        "sources": {
            "api": {"kind": KIND_31, "data": {"document": api}},
            "cli": {"kind": "local.usage-7.7.r1", "data": {"document": "bin \"reader\"\n"}}
        },
        "bindings": {
            "send.api": {"operation": "send", "source": "api", "data": {
                "path": "/open", "method": "post", "input": {"body": "*"}
            }},
            "keep.cli": {"operation": "keep", "source": "cli", "data": {
                "stdinFraming": "json", "input": "{\"stdin\":$$}"
            }}
        }
    });
    work.file("both.obi", both.to_string());
    let register = ["runtime", "register", "acme", "both.obi", "--at", "shop"];
    work.run(&register, 0);

    fs::create_dir(work.path("bin")).unwrap();
    let reader = program(&work, "bin", "reader");
    #[cfg(unix)]
    {
        fs::write(&reader, "#!/bin/sh\necho \"got <$(cat)>\"\n").unwrap();
        programs::executable(&reader);
    }
    #[cfg(windows)]
    {
        let folder = work.path("");
        programs::install_script(&reader, &["reader", folder.to_str().unwrap(), "reads"]);
    }
    let ob = PathBuf::from(env!("CARGO_BIN_EXE_ob"));
    let folders = programs::FOLDERS.iter().map(PathBuf::from);
    let path = [ob.parent().unwrap().to_owned(), work.path("bin")];
    let path = std::env::join_paths(path.into_iter().chain(folders)).unwrap();
    let run = |args: &[&str]| {
        let call = work.ob(args).env("PATH", &path).output().unwrap();
        Run::of(args, call, 0)
    };
    // Only what this ob can call is described, so the program has to be there.
    let told = run(&["runtime", "describe", "acme"]);
    assert!(!told.err.contains("left out"), "{told:?}");
    work.file("told.obi", &told.out);
    let ways: [&[&str]; 3] = [
        &["shop"],
        &["invoke", "interface:acme"],
        &["invoke", "told.obi", "--no-input"],
    ];
    let empty: &[&str] = &["--input", "{}"];
    for way in ways {
        for (given, body, media, read) in [
            (&[][..], "", None, "got <>"),
            (empty, "{}", Some("application/json"), "got <{}>"),
        ] {
            assert_eq!(run(&[way, &["send"], given].concat()).out, "[1]\n");
            let request = seen.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(String::from_utf8_lossy(&request.body), body, "{way:?}");
            assert_eq!(request.field("content-type"), media, "{way:?}");
            let said = run(&[way, &["keep"], given].concat()).out;
            assert!(said.contains(read), "{way:?} {given:?}: {said}");
        }
    }
    assert!(seen.try_recv().is_err());

    // The same for one operation at a path of its own.
    let one = ["runtime", "expose", "acme", "send", "--at", "post now"];
    work.run(&one, 0);
    assert_eq!(run(&["post", "now"]).out, "[1]\n");
    let request = seen.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(request.field("content-type"), None);

    let says = "\nWithout options the call has no input. --input '{}' gives an empty object.\n";
    let page = work.run(&["shop", "send", "--help"], 0).out;
    assert!(page.contains(says), "{page}");
    // Not where an option is required, and not where there is no input.
    work.file("tasks.obi", commands(&origin));
    let register = ["runtime", "register", "tasks", "tasks.obi", "--at", "tasks"];
    work.run(&register, 0);
    for command in ["list-tasks", "broken"] {
        let page = work.run(&["tasks", command, "--help"], 0).out;
        assert!(!page.contains("Without options"), "{page}");
    }
}

/// Of an interface that comes with ob too, whose call needs no network.
#[test]
fn the_obi_of_a_bundled_interfaces_commands_calls_them() {
    let work = Work::new();
    let nothing = work.run(&["runtime", "describe", "documents"], 2);
    assert!(
        nothing
            .err
            .contains("no interface is registered as interface:documents"),
        "{nothing:?}"
    );
    work.run(&RESTORE, 0);
    let told = work.run(&["runtime", "describe", "documents"], 0);
    work.file("told.obi", &told.out);
    let input = json!({"document": "{}"}).to_string();
    let args = ["invoke", "told.obi", "validate", "--no-input", "--input"];
    let said = caller(&work, &[&args[..], &[&input]].concat(), 0);
    let answer: Value = serde_json::from_str(&said.out).unwrap();
    assert_eq!(answer["conclusion"], "non-conformant");

    work.run(&["runtime", "unexpose", "documents", "--at", "docs"], 0);
    assert_eq!(
        work.run(&["runtime", "describe", "documents"], 2),
        Run {
            out: String::new(),
            err: "error: interface:documents has no command to describe\nhint: ob runtime expose documents --at documents gives it one for each operation\n".into(),
        }
    );
}

/// Two interfaces that have nothing in common but the names of operations.
fn two(origin: &str) -> Work {
    let work = Work::new();
    work.file("one.obi", commands(origin));
    let other = commands(origin).replace("\"name\":\"Tasks\"", "\"name\":\"Other\"");
    assert_ne!(other, commands(origin));
    work.file("two.obi", other);
    work.run(&["runtime", "register", "one", "one.obi"], 0);
    work.run(&["runtime", "register", "two", "two.obi"], 0);
    work
}
/// Gives an interface a path, or its operation listTasks alone.
fn put(work: &Work, name: &str, (path, one): (&str, bool), more: &[&str], code: i32) -> Run {
    let operation = one.then_some("listTasks");
    let args = [&["runtime", "expose", name][..], operation.as_slice()].concat();
    work.run(&[&args[..], &["--at", path], more].concat(), code)
}
const USED: &str = ", and nothing was changed (ERR_REGISTERED_INTERFACE)\nhint: the same command with --reuse goes on. Another path avoids this\n";

/// A saved call may still name a path that an interface gave up. In each of
/// these cases it would reach another one, which the last call shows.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn an_old_path_leads_to_another_interface_only_after_a_yes() {
    let (origin, seen) = service();
    for (was, is, call) in [
        (("shop", false), ("shop", false), "shop list-tasks"),
        (("shop", true), ("shop", true), "shop"),
        (
            ("shop", false),
            ("shop list-tasks", true),
            "shop list-tasks",
        ),
        (
            ("shop list-tasks", true),
            ("shop", false),
            "shop list-tasks",
        ),
    ] {
        let work = two(&origin);
        let words: Vec<_> = call.split(' ').chain(["--status", "open"]).collect();
        put(&work, "one", was, &[], 0);
        assert_eq!(work.run(&words, 0).out, "[1]\n");
        for removed in [false, true] {
            if removed {
                work.run(&["runtime", "remove", "one"], 0);
            } else {
                work.run(&["runtime", "unexpose", "one", "--at", was.0], 0);
            }
            let before = kept(&work);
            for more in [&[][..], &["--no-input"]] {
                let refused = put(&work, "two", is, more, 3);
                let led = match was.1 {
                    true => format!(
                        "error: ob {} led to \"listTasks\" of interface:one until ",
                        was.0
                    ),
                    false => format!(
                        "error: ob {} led to every operation of interface:one until ",
                        was.0
                    ),
                };
                assert!(refused.err.starts_with(&led), "{was:?} {is:?}: {refused:?}");
                assert!(refused.err.contains(" (UTC), and a saved "), "{refused:?}");
                let now = match is.1 {
                    true => ", and a saved call could now reach \"listTasks\" of interface:two",
                    false => ", and a saved call could now reach interface:two",
                };
                assert!(
                    refused.err.ends_with(&format!("{now}{USED}")),
                    "{refused:?}"
                );
            }
            assert_eq!(kept(&work), before);
        }
        assert_eq!(arrived(&seen).len(), 1);
        work.run(&words, 2);
        put(&work, "two", is, &["--reuse"], 0);
        assert_eq!(work.run(&words, 0).out, "[1]\n");
        assert_eq!(arrived(&seen).len(), 1);
    }
}

/// Names that ob cannot keep, or that would take much more room than their
/// document, stop no removal and take no other interface's protection.
#[test]
fn many_long_names_leave_the_old_paths_of_others_on_record() {
    let work = two("http://127.0.0.1:9");
    let aliases: Vec<_> = (0..700).map(|at| format!("a{at}")).collect();
    let mut long = json!({"openbindings": "0.2.0", "operations": {}});
    long["operations"]["k".repeat(100_000)] = json!({"aliases": aliases});
    work.file("long.obi", long.to_string());
    put(&work, "one", ("mine", false), &[], 0);
    work.run(&["runtime", "unexpose", "one", "--at", "mine"], 0);
    let asked = |path: &str, of: &str| {
        let refused = put(&work, "two", (path, false), &[], 3);
        let led = format!("error: ob {path} led to every operation of interface:{of} until ");
        assert!(refused.err.starts_with(&led), "{refused:?}");
    };

    work.run(
        &["runtime", "register", "long", "long.obi", "--at", "shop"],
        0,
    );
    let gone = work.run(&["runtime", "unexpose", "long", "--at", "shop"], 0);
    assert!(!gone.err.contains("warning"), "{gone:?}");
    let record = work.path("config/interfaces/former-paths.json");
    assert!(fs::metadata(&record).unwrap().len() < 500_000);
    asked("shop", "long");
    asked("mine", "one");

    for path in ["p1", "p2", "p3", "p4", "p5", "p6"] {
        work.run(&["runtime", "expose", "long", "--at", path], 0);
    }
    let gone = work.run(&["runtime", "remove", "long"], 0);
    let many =
        "led to, since their names are too many. It will ask before another document gets the path";
    assert!(gone.err.contains(many), "{gone:?}");
    asked("p1", "long");
    asked("shop", "long");
    asked("mine", "one");
    put(&work, "two", ("fresh", false), &[], 0);
}

/// Operations without input: the key and the aliases of each, and the path
/// that its call goes to.
fn operations(origin: &str, all: &[(&str, &[&str], &str)]) -> String {
    let mut document = json!({
        "openbindings": "0.2.0", "operations": {}, "bindings": {},
        "sources": {"api": {"kind": KIND_31, "data": {"document": {
            "openapi": "3.1.0", "info": {"title": "Orders", "version": "1"},
            "servers": [{"url": origin}], "paths": {}
        }}}}
    });
    for (key, aliases, path) in all {
        document["operations"][key] = json!({"aliases": aliases});
        document["bindings"][key] = json!({
            "operation": key, "source": "api", "data": {"path": path, "method": "get"}
        });
        document["sources"]["api"]["data"]["document"]["paths"][path] = json!({"get": {
            "responses": {"200": {"description": "Done", "content": {"application/json": {"schema": {}}}}}
        }});
    }
    document.to_string()
}

/// The same interface can have another operation under an old name. The OBI
/// that a caller saved shows in each case what the question is for.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn an_old_name_leads_to_another_operation_only_after_a_yes() {
    let (origin, seen) = service();
    let before = operations(
        &origin,
        &[("list-orders", &[], "/one"), ("stays", &[], "/s")],
    );
    let other = operations(
        &origin,
        &[("listOrders", &[], "/two"), ("stays", &[], "/s")],
    );
    let (whole, one) = ("shop", "shop list-orders");
    for (was, is) in [(whole, whole), (whole, one), (one, whole), (one, one)] {
        let expose = |work: &Work, path: &str, operation, more: &[&str], code| {
            let operation = (path == one).then_some(operation);
            let args = [&["runtime", "expose", "acme"][..], operation.as_slice()].concat();
            work.run(&[&args[..], &["--at", path], more].concat(), code)
        };
        // By a new registration, and by an update while there was no path.
        for removed in [true, false] {
            let work = Work::new();
            work.file("acme.obi", &before);
            work.run(&["runtime", "register", "acme", "acme.obi"], 0);
            expose(&work, was, "list-orders", &[], 0);
            work.file(
                "told.obi",
                work.run(&["runtime", "describe", "acme"], 0).out,
            );
            let call = |code| {
                caller(
                    &work,
                    &["invoke", "told.obi", "list-orders", "--no-input"],
                    code,
                );
                let arrived = arrived(&seen).into_iter();
                let lines = arrived.map(|(sent, _)| sent.split(' ').nth(1).unwrap().to_owned());
                lines.collect::<Vec<_>>()
            };
            assert_eq!(call(0), ["/one"]);

            work.file("acme.obi", &other);
            if removed {
                work.run(&["runtime", "remove", "acme"], 0);
                work.run(&["runtime", "register", "acme", "acme.obi"], 0);
            } else {
                work.run(&["runtime", "unexpose", "acme", "--at", was], 0);
                accept(&work, "acme", "acme.obi");
            }
            let kept_before = kept(&work);
            let refused = expose(&work, is, "listOrders", &["--no-input"], 3).err;
            assert!(
                refused.starts_with(
                    "error: ob shop list-orders led to \"list-orders\" of interface:acme until "
                ),
                "{refused}"
            );
            let reaches = match removed {
                true => "could now reach \"listOrders\" of the new interface:acme",
                false => "could now reach \"listOrders\" of interface:acme",
            };
            assert!(refused.ends_with(&format!("{reaches}{USED}")), "{refused}");
            assert_eq!(kept(&work), kept_before);
            assert_eq!(call(1), [""; 0]);
            expose(&work, is, "listOrders", &["--reuse"], 0);
            // The OBI of a group asks for the exact key. The path of one operation says
            // no name, and neither does a line that somebody typed.
            match was == whole {
                true => assert_eq!(call(1), [""; 0], "{was} {is}"),
                false => assert_eq!(call(0), ["/two"], "{was} {is}"),
            }
            work.run(&["shop", "list-orders"], 0);
            let typed = arrived(&seen);
            assert!(typed.len() == 1 && typed[0].0.contains("/two"), "{typed:?}");
        }
    }
}

/// A saved OBI asks for the exact key, so no change of the interface gives
/// its call to another operation, also where ob had nothing to ask.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_saved_obi_never_reaches_a_look_alike() {
    let (origin, seen) = service();
    let exact: (&str, &[&str], &str) = ("list-orders", &[], "/one");
    let other: (&str, &[&str], &str) = ("listOrders", &[], "/two");
    let stays: (&str, &[&str], &str) = ("stays", &[], "/s");
    let same: (&str, &[&str], &str) = ("listOrders", &["list-orders"], "/same");
    for (versions, reached) in [
        (&[&[other, stays][..]][..], None),
        // One update takes it away, and the next brings the other.
        (&[&[stays][..], &[other, stays]], None),
        // The other comes while the exact one is there, which then goes.
        (&[&[exact, other], &[other]], None),
        (&[&[exact, other]], Some("/one")),
        (&[&[same]], Some("/same")),
    ] {
        let work = Work::new();
        work.file("acme.obi", operations(&origin, &[exact, stays]));
        work.run(
            &["runtime", "register", "acme", "acme.obi", "--at", "shop"],
            0,
        );
        work.file(
            "told.obi",
            work.run(&["runtime", "describe", "acme"], 0).out,
        );
        for version in versions {
            work.file("acme.obi", operations(&origin, version));
            accept(&work, "acme", "acme.obi");
        }
        let args = ["invoke", "told.obi", "list-orders", "--no-input"];
        let script = ["shop", "--exact", "list-orders"];
        let (code, status) = if reached.is_some() { (0, 0) } else { (1, 2) };
        let called = caller(&work, &args, code);
        let typed = work.run(&script, status);
        let paths: Vec<_> = (arrived(&seen).into_iter())
            .map(|(sent, _)| sent.split(' ').nth(1).unwrap().to_owned())
            .collect();
        assert_eq!(
            paths,
            Vec::from_iter(reached.map(|path| [path; 2]).into_iter().flatten())
        );
        if reached.is_none() {
            let said = "ob shop: no operation has the exact key or alias \"list-orders\", so nothing was called. There is listOrders\n";
            assert_eq!(
                typed.err,
                format!("error: {said}hint: ob shop --help lists the commands\n")
            );
            assert!(
                called.err.contains("no operation has the exact key"),
                "{called:?}"
            );
        }
    }
}

/// What stands before the name is no option of the command, and what stands
/// after it is, also for a member of that name.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn the_exact_name_is_asked_for_before_it() {
    let work = Work::new();
    let (origin, seen) = service();
    let mut document: Value = serde_json::from_str(&operations(
        &origin,
        &[
            ("sortTasks", &["sorted"], "/sort"),
            ("--exact", &[], "/odd"),
            ("-x", &[], "/x"),
        ],
    ))
    .unwrap();
    document["operations"]["sortTasks"]["input"] =
        json!({"type": "object", "properties": {"exact": {"type": "boolean"}}});
    document["bindings"]["sortTasks"]["data"]["input"] = json!({"query": {"exact": "exact"}});
    let place = "/sources/api/data/document/paths/~1sort/get";
    document.pointer_mut(place).unwrap()["parameters"] =
        json!([{"name": "exact", "in": "query", "schema": {"type": "boolean"}}]);
    work.file("acme.obi", document.to_string());
    work.run(
        &["runtime", "register", "acme", "acme.obi", "--at", "shop"],
        0,
    );
    for (words, path) in [
        (&["sort-tasks", "--exact"][..], "/sort?exact=true"),
        (&["--exact", "sortTasks"], "/sort"),
        (&["--exact", "sorted", "--exact"], "/sort?exact=true"),
        (
            &["--exact", "sortTasks", "--input", r#"{"exact":false}"#],
            "/sort?exact=false",
        ),
        (&["--", "--exact"], "/odd"),
        (&["--exact", "--exact"], "/odd"),
        (&["--exact", "--", "--exact"], "/odd"),
        (&["--exact", "-x"], "/x"),
        (&["--", "-x"], "/x"),
    ] {
        work.run(&[&["shop"], words].concat(), 0);
        let sent = arrived(&seen);
        assert!(
            sent.len() == 1 && sent[0].0.starts_with(&format!("GET {path} ")),
            "{words:?} {sent:?}"
        );
    }
    let refused = |words: &[&str]| work.run(&[&["shop"], words].concat(), 2).err;
    assert!(refused(&["--exact"]).starts_with("error: ob shop needs a command\n"));
    assert!(refused(&["--exact", "sort-tasks"]).contains("There is sortTasks\n"));
    assert!(refused(&["--exact", "nothing"]).contains("\"nothing\", so nothing was called\n"));
    assert!(refused(&["--exact", "--help"]).contains("no operation has the exact key"));

    // The words that a caller's own ob builds from the Usage file.
    let told = work.run(&["runtime", "describe", "acme"], 0);
    assert_eq!(
        told.err
            .matches("a binding could not name this command")
            .count(),
        2
    );
    work.file("told.obi", &told.out);
    let args = [
        "invoke",
        "told.obi",
        "sortTasks",
        "--preflight",
        "--no-input",
    ];
    for (input, words) in [
        (&[][..], json!(["shop", "--exact", "sortTasks"])),
        (
            &["--input", r#"{"exact":true}"#],
            json!(["shop", "--exact", "sortTasks", "--input", "-"]),
        ),
    ] {
        let line = caller(&work, &[&args[..], input].concat(), 0).out;
        let line: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(line["run"]["words"], words);
    }
    assert!(seen.try_recv().is_err());
}

/// An update can take away the operation of a path. That path is named, and
/// the others are described.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_path_whose_operation_went_is_left_out_of_the_description() {
    let work = Work::new();
    let (origin, seen) = service();
    let stays: (&str, &[&str], &str) = ("stays", &[], "/s");
    let goes: (&str, &[&str], &str) = ("goes", &[], "/g");
    work.file("acme.obi", operations(&origin, &[stays, goes]));
    work.run(
        &["runtime", "register", "acme", "acme.obi", "--at", "shop"],
        0,
    );
    work.run(&["runtime", "expose", "acme", "goes", "--at", "one"], 0);
    work.file("acme.obi", operations(&origin, &[stays]));
    accept(&work, "acme", "acme.obi");
    let told = work.run(&["runtime", "describe", "acme"], 0);
    let left_out = "warning: left out ob one: there is no operation \"goes\"\n";
    assert_eq!(told.err, left_out);
    work.file("told.obi", &told.out);
    caller(&work, &["invoke", "told.obi", "stays", "--no-input"], 0);
    let sent = arrived(&seen);
    assert!(
        sent.len() == 1 && sent[0].0.starts_with("GET /s "),
        "{sent:?}"
    );

    // With nothing left there is no OBI, which a script could save.
    work.run(&["runtime", "unexpose", "acme", "--at", "shop"], 0);
    let none = "error: interface:acme has no command that can be described (ERR_REGISTERED_INTERFACE)\nhint: ob runtime show acme lists its commands\n";
    assert_eq!(
        work.run(&["runtime", "describe", "acme"], 2),
        Run {
            out: String::new(),
            err: format!("{left_out}{none}"),
        }
    );
}

/// A key with a space is one name, for a person who quotes it and for a
/// caller's binding. The key that is its first word stays another operation.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_key_with_a_space_is_one_name() {
    let work = Work::new();
    let (origin, seen) = service();
    let all: [(&str, &[&str], &str); 3] = [
        ("list", &[], "/list"),
        ("list tasks", &["all of them"], "/both"),
        ("listTasks", &[], "/spelled"),
    ];
    work.file("acme.obi", operations(&origin, &all));
    work.run(
        &["runtime", "register", "acme", "acme.obi", "--at", "shop"],
        0,
    );
    let told = work.run(&["runtime", "describe", "acme"], 0);
    assert!(!told.err.contains("left out"), "{told:?}");
    work.file("told.obi", &told.out);
    let reached = |path: &str| {
        let sent = arrived(&seen);
        let start = format!("GET {path} ");
        assert!(
            sent.len() == 1 && sent[0].0.starts_with(&start),
            "{path} {sent:?}"
        );
    };
    for (key, _, path) in all {
        work.run(&["shop", key], 0);
        reached(path);
        work.run(&["shop", "--exact", key], 0);
        reached(path);
        caller(&work, &["invoke", "told.obi", key, "--no-input"], 0);
        reached(path);
    }
    work.run(&["shop", "--exact", "all of them"], 0);
    reached("/both");
    for words in [&["list", "tasks"][..], &["--exact", "list", "tasks"]] {
        work.run(&[&["shop"], words].concat(), 2);
    }
    assert_eq!(arrived(&seen).len(), 0);
}

/// The key goes to the described command as one of its words, and the input as
/// what it reads. Neither changes on the way to a process of its own or in
/// memory, and a value stands whatever comes after it.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_saved_obi_passes_on_any_text_and_a_failure_after_a_value() {
    let work = Work::new();
    let service = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", service.local_addr().unwrap());
    let key = r#"say "größe" 100% %PATH% ^& 'it' C:\new\"#;
    let api = json!({
        "openapi": "3.2.0", "info": {"title": "Feed", "version": "1"},
        "servers": [{"url": origin}],
        "paths": {"/feed": {"post": {
            "requestBody": {"content": {"application/json": {"schema": {}}}},
            "responses": {"200": {"description": "Lines", "content": {"application/jsonl": {"itemSchema": {}}}}}
        }}}
    });
    let document = json!({
        "openbindings": "0.2.0",
        "operations": {(key): {"input": {"type": "object"}}},
        "sources": {"api": {"kind": openbindings_openapi::KIND_32, "data": {"document": api}}},
        "bindings": {"feed": {"operation": key, "source": "api", "data": {
            "path": "/feed", "method": "post", "input": {"body": "*"}
        }}}
    });
    work.file("acme.obi", document.to_string());
    let register = ["runtime", "register", "acme", "acme.obi", "--at", "shop"];
    work.run(&register, 0);
    let told = work.run(&["runtime", "describe", "acme"], 0);
    assert!(!told.err.contains("left out"), "{told:?}");
    work.file("told.obi", &told.out);

    let input = json!({
        "two words": r#"she said "yes" to 100% of %PATH% \"#,
        "größe": "你好 😀\n\ttwo\u{a0}lines",
        "$HOME": ["&|<>^", "it's", "", "--help", 1.5, null]
    });
    let given = input.to_string();
    let answer = thread::spawn(move || {
        [true, false, true, false].map(|whole| {
            let (mut stream, _) = service.accept().unwrap();
            let body = Request::read(&stream).body;
            let line = [&body[..], b"\n"].concat();
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/jsonl\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            write!(stream, "{head}{:x}\r\n", line.len()).unwrap();
            stream.write_all(&line).unwrap();
            // Without its end the answer is cut short.
            let end = if whole { "\r\n0\r\n\r\n" } else { "\r\n" };
            stream.write_all(end.as_bytes()).unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        })
    });
    // A copy is another program than the ob that calls it, so it gets a process,
    // with the key among its words and the input in a pipe.
    fs::create_dir(work.path("bin")).unwrap();
    let ob = Path::new(env!("CARGO_BIN_EXE_ob"));
    programs::copy(ob, &program(&work, "bin", "ob"));
    let call = ["invoke", "told.obi", key, "--no-input", "--input", &given];
    let ways = [
        (ob.parent().unwrap(), "memory"),
        (&work.path("bin"), "process"),
    ];
    let [memory, process] = ways.map(|(folder, delivery)| {
        let plan = finds(&work, folder, &[&call[..], &["--preflight"]].concat(), 0);
        let plan: Value = serde_json::from_str(&plan.out).unwrap();
        assert_eq!(plan["run"]["delivery"], delivery, "{plan}");
        [0, 1].map(|code| {
            let said = finds(&work, folder, &call, code);
            assert_eq!(said.out.lines().count(), 1, "{said:?}");
            assert_eq!(serde_json::from_str::<Value>(&said.out).unwrap(), input);
            assert_eq!(said.err.contains("error: "), code == 1, "{said:?}");
            (said.out, said.err)
        })
    });
    assert_eq!(memory, process);
    assert_eq!(answer.join().unwrap(), [(); 4].map(|()| input.clone()));
}

/// Registering one's own file again is everyday work, and so is an update.
/// Neither is asked about while each old name means what it did or nothing.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn an_old_name_that_means_the_same_or_nothing_is_no_question() {
    let work = Work::new();
    let (origin, seen) = service();
    let file = |all: &[(&str, &[&str], &str)]| work.file("acme.obi", operations(&origin, all));
    let again = |code| {
        work.run(&["runtime", "remove", "acme"], 0);
        let register = ["runtime", "register", "acme", "acme.obi", "--at", "shop"];
        work.run(&[&register[..], &["--no-input"]].concat(), code)
            .err
    };
    let call = |code| {
        caller(
            &work,
            &["invoke", "told.obi", "list-orders", "--no-input"],
            code,
        );
        let mut arrived = arrived(&seen);
        arrived
            .pop()
            .map(|(sent, _)| sent.split(' ').nth(1).unwrap().to_owned())
    };
    file(&[("list-orders", &[], "/one"), ("stays", &[], "/s")]);
    work.run(
        &["runtime", "register", "acme", "acme.obi", "--at", "shop"],
        0,
    );
    work.file(
        "told.obi",
        work.run(&["runtime", "describe", "acme"], 0).out,
    );
    again(0);
    // The same key with another address. ob runtime update would show that.
    file(&[("list-orders", &[], "/changed"), ("more", &[], "/m")]);
    again(0);
    assert_eq!(call(0).as_deref(), Some("/changed"));
    // It has another key, and the old one as an alias.
    file(&[("listOrders", &["list-orders"], "/renamed")]);
    again(0);
    assert_eq!(call(0).as_deref(), Some("/renamed"));
    // From here on the name leads to listOrders, and then to nothing.
    file(&[("more", &[], "/m")]);
    again(0);
    assert_eq!(call(1), None);
    // It is still known what it led to when it leads somewhere again.
    file(&[("list-orders", &[], "/other")]);
    let asked = again(3);
    let led = "error: ob shop list-orders led to \"listOrders\" of interface:acme until ";
    assert!(asked.starts_with(led), "{asked}");
    assert_eq!(call(1), None);
    file(&[("listOrders", &[], "/one")]);
    work.run(
        &["runtime", "register", "acme", "acme.obi", "--at", "shop"],
        0,
    );
    // An update shows such a change itself. What was agreed there is not asked
    // about again, whatever an earlier record said.
    file(&[("list-orders", &[], "/two")]);
    let args = ["runtime", "update", "acme", "acme.obi", "--no-input"];
    let shown = work.run(&args, 3).err;
    assert!(shown.contains("ob shop list-orders"), "{shown}");
    accept(&work, "acme", "acme.obi");
    again(0);
    assert_eq!(call(0).as_deref(), Some("/two"));
    // Below a path that takes one operation each, a yes is for that alone.
    file(&[("list-orders", &[], "/two"), ("stays", &[], "/s")]);
    again(0);
    work.run(&["runtime", "unexpose", "acme", "--at", "shop"], 0);
    let expose = |name: &str, more: &[&str], code| {
        let args = ["runtime", "expose", "acme", "stays", "--at", name];
        work.run(&[&args[..], more].concat(), code)
    };
    expose("shop stays", &[], 0);
    expose("shop list-orders", &[], 3);
    expose("shop list-orders", &["--reuse"], 0);
}

/// No question where no saved call could arrive, and none for an interface
/// that comes back.
#[test]
fn an_old_path_is_free_for_what_no_saved_call_would_mistake() {
    let work = two(NOWHERE);
    put(&work, "one", ("shop", false), &[], 0);
    work.run(&["runtime", "unexpose", "one", "--at", "shop"], 0);
    for free in [
        ("shop", true),
        ("shop fresh", true),
        ("shop list-tasks now", true),
    ] {
        put(&work, "two", free, &[], 0);
        work.run(&["runtime", "unexpose", "two", "--at", free.0], 0);
    }
    // The other's own calls came after that, and are as old now.
    put(&work, "one", ("shop", false), &["--reuse"], 0);
    // It is what it was, whatever its document says now and whatever its name is.
    work.run(&["runtime", "remove", "one"], 0);
    work.file(
        "one.obi",
        commands(NOWHERE).replace("\"info\"", "\"x-new\":1,\"info\""),
    );
    let again = ["runtime", "register", "renamed", "one.obi", "--at", "shop"];
    work.run(&again, 0);
    work.run(&["runtime", "remove", "renamed"], 0);
    fs::rename(work.path("one.obi"), work.path("moved.obi")).unwrap();
    work.run(
        &["runtime", "register", "one", "moved.obi", "--at", "shop"],
        0,
    );
    // One that comes with ob is known by that.
    work.run(&RESTORE, 0);
    work.run(&["runtime", "remove", "documents"], 0);
    work.run(&RESTORE, 0);
}

/// Registering, restoring and the runtime's own operation ask as well.
#[test]
fn each_way_to_give_a_path_looks_for_old_ones() {
    let work = two(NOWHERE);
    put(&work, "one", ("docs", false), &["--reuse"], 0);
    work.run(&["runtime", "remove", "one"], 0);
    work.run(&["runtime", "remove", "two"], 0);
    let register = ["runtime", "register", "two", "two.obi", "--at", "docs"];
    let refused = work.run(&register, 3);
    assert!(refused.err.ends_with(USED), "{refused:?}");
    work.run(&["runtime", "show", "two"], 2);
    let refused = work.run(&RESTORE, 3);
    let reach = "and a saved call could now reach interface:documents, and nothing was changed";
    assert!(refused.err.contains(reach), "{refused:?}");
    let refused = answer(
        &work,
        "restoreBundledInterface",
        json!({"name": "documents"}),
    );
    let used = ("address-used-before", None, Some("docs"));
    assert_eq!(problems(&refused), [used]);
    // A program goes on with a member of the input, which it cannot know as an option.
    let on = json!(["the same call with \"reuse\": true goes on"]);
    assert_eq!(refused["problems"][0]["hints"], on);
    let mut given = json!({"name": "documents", "reuse": false});
    let refused = answer(&work, "restoreBundledInterface", given.clone());
    assert_eq!(problems(&refused), [used]);
    given["reuse"] = json!(true);
    let restored = answer(&work, "restoreBundledInterface", given);
    assert_eq!(restored["outcome"], "restored", "{restored}");
    // The yes was for the old path, so it is asked about no more.
    let removed = answer(&work, "removeInterface", json!({"name": "documents"}));
    assert_eq!(removed["outcome"], "removed");
    let refused = work.run(&register, 3);
    assert!(
        refused.err.contains(" of interface:documents until "),
        "{refused:?}"
    );
    assert!(!refused.err.contains("interface:one"), "{refused:?}");
    work.run(&[&register[..], &["--reuse"]].concat(), 0);
    work.run(&["runtime", "unexpose", "two", "--at", "docs"], 0);
    work.run(&["runtime", "register", "one", "one.obi"], 0);
    let before = kept(&work);
    let mut given = json!({"name": "one", "exposure": {"address": "docs"}});
    let refused = answer(&work, "exposeInterface", given.clone());
    assert_eq!(problems(&refused), [used]);
    assert_eq!(refused["problems"][0]["hints"], on);
    assert_eq!(kept(&work), before);
    given["reuse"] = json!(true);
    let exposed = answer(&work, "exposeInterface", given);
    assert_eq!(exposed["outcome"], "exposed", "{exposed}");
    // A word that ob keeps is refused in either way, and no option is named.
    let given = json!({"name": "one", "exposure": {"address": "invoke"}, "reuse": true});
    let refused = answer(&work, "exposeInterface", given);
    let kept = ("address-not-allowed", None, Some("invoke"));
    assert_eq!(problems(&refused), [kept]);
    let other = json!(["give an address that starts with another word"]);
    assert_eq!(refused["problems"][0]["hints"], other);
}

/// The record of old paths is no part of a registration. Without it nothing
/// is known, and a damaged one makes ob ask only where it gives a path.
#[test]
fn a_damaged_record_of_old_paths_stops_only_a_new_path() {
    let work = two(NOWHERE);
    let record = work.path("config/interfaces/former-paths.json");
    put(&work, "one", ("shop", false), &[], 0);
    assert!(!record.exists());
    work.run(&["runtime", "unexpose", "one", "--at", "shop"], 0);
    let whole = fs::read_to_string(&record).unwrap();
    for damaged in ["", "{}", &whole.replace("shop", "ship")] {
        fs::write(&record, damaged).unwrap();
        for args in [&["runtime", "list"][..], &["runtime", "show", "one"]] {
            assert_eq!(work.run(args, 0).err, "");
        }
        let refused = put(&work, "two", ("fresh", false), &[], 3);
        let cannot = "error: ob cannot tell whether a saved call could now reach interface:two: ";
        assert!(refused.err.starts_with(cannot), "{refused:?}");
        assert!(
            refused.err.contains(" is damaged, and nothing was changed"),
            "{refused:?}"
        );
        assert!(refused.err.contains("hint: rm "), "{refused:?}");
        put(&work, "two", ("fresh", false), &["--reuse"], 0);
        let gone = work.run(&["runtime", "unexpose", "two", "--at", "fresh"], 0);
        let unasked = "warning: ob will not ask before another interface gets the path fresh, ";
        assert!(gone.err.contains(unasked), "{gone:?}");
        assert_eq!(fs::read_to_string(&record).unwrap(), damaged);
    }
    fs::remove_file(&record).unwrap();
    put(&work, "two", ("shop", false), &[], 0);
}

/// At a terminal ob asks in one line, and a no changes nothing.
#[test]
fn an_old_path_is_asked_about_at_a_terminal() {
    let work = two(NOWHERE);
    put(&work, "one", ("shop", false), &[], 0);
    work.run(&["runtime", "remove", "one"], 0);
    let put = |answer: &str| {
        let question = "and a saved call could now reach interface:two. Go on? [y/N] ";
        programs::at_a_terminal()
            .arg(env!("CARGO_BIN_EXE_ob"))
            .args(["runtime", "expose", "two", "--at", "shop"])
            .env("OB_SERVICE_TTY_COLUMNS", "1000")
            .current_dir(work.path(""))
            .env("OB_CONFIG_DIR", work.path("config"))
            .env(
                "OB_SERVICE_TTY_STEPS",
                json!([[question, answer]]).to_string(),
            )
            .output()
            .unwrap()
    };
    let before = kept(&work);
    let no = put("n");
    assert_eq!(no.status.code(), Some(3), "{no:?}");
    assert_eq!(kept(&work), before);
    let yes = put("y");
    assert_eq!(yes.status.code(), Some(0), "{yes:?}");
    work.run(&["shop", "--help"], 0);
}

#[test]
fn named_context_does_not_split_a_registered_interfaces_store() {
    let work = Work::new();
    work.file("tasks.obi", document(NOWHERE));
    work.file(
        "key.json",
        json!({"credentials": {(NOWHERE): {"key":"example"}}}).to_string(),
    );
    work.run(
        &["runtime", "register", "tasks", "tasks.obi", "--at", "tools"],
        0,
    );
    let set = ["context", "set", "interface:tasks", "api", "@key.json"];
    work.run(&set, 0);
    let before = work.stored();
    assert_eq!(before.len(), 1);
    for args in [
        &set[..],
        &["context", "remove", "interface:tasks", "api"],
        &[
            "invoke",
            "interface:tasks",
            "secret",
            "--preflight",
            "--no-input",
        ],
        &["--preflight", "--no-input", "tools", "secret"],
        &["runtime", "remove", "tasks"],
        &["runtime", "call", "removeInterface"],
        &["runtime", "update", "tasks", "tasks.obi", "--no-input"],
    ] {
        let answer = work.ob(args).env("OB_PROFILE", "work").output().unwrap();
        let reason = String::from_utf8_lossy(&answer.stderr);
        assert!(
            !answer.status.success() && reason.contains("default context profile"),
            "{args:?} {reason}"
        );
        assert!(work.record("tasks").is_file());
        assert_eq!(work.stored(), before);
    }
    work.run(&["runtime", "remove", "tasks"], 0);
    assert!(work.stored().is_empty());
}
