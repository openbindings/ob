//! What a run does when standard output cannot be written (R8, STYLE S4),
//! and how it writes to standard error (STYLE S2).
#[path = "support/job_contract.rs"]
mod job_contract;
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    process::{Command, Stdio},
    thread,
    time::Duration,
};
use tempfile::TempDir;

#[cfg(unix)]
const UNWRITTEN: &str = "cannot write standard output: file too large";
#[cfg(windows)]
const UNWRITTEN: &str = "cannot write standard output: permission denied";
/// A document in one line, with no final newline: what `ob show -F json`,
/// `ob fmt --canonical` and a filter print of it is no whole line.
const ONE_LINE: &str = r#"{"openbindings":"0.2.0","operations":{"one":{}}}"#;

struct Dir(TempDir);
impl Dir {
    fn new() -> Self {
        let dir = Self(tempfile::tempdir().unwrap());
        dir.put("one.obi.json", ONE_LINE);
        dir
    }
    fn put(&self, name: &str, text: &str) {
        fs::write(self.0.path().join(name), text).unwrap();
    }
    fn text(&self, name: &str) -> String {
        fs::read_to_string(self.0.path().join(name)).unwrap()
    }
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(self.0.path())
            .env("OB_CONFIG_DIR", self.0.path().join("config"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }
    /// ob with a standard output that is a file already as long as a file
    /// may be, as a full volume's is, while the run's own files are not. And
    /// that file.
    #[cfg(unix)]
    fn unwritable(&self) -> (Command, File) {
        use std::io::{Seek, SeekFrom};
        const LIMIT: u64 = 4 << 20;
        let mut full = File::create(self.0.path().join("full")).unwrap();
        full.seek(SeekFrom::Start(LIMIT)).unwrap();
        // A shell counts in blocks of 512 or 1,024 bytes.
        let limited = r#"trap "" XFSZ; ulimit -f 4096; exec "$@""#;
        let mut command = self.command("/bin/sh");
        command
            .args(["-c", limited, "sh", env!("CARGO_BIN_EXE_ob")])
            .stdout(full.try_clone().unwrap());
        (command, full)
    }
    /// Windows has no such limit. There ob may only read the file.
    #[cfg(windows)]
    fn unwritable(&self) -> (Command, File) {
        self.put("full", "");
        let full = File::open(self.0.path().join("full")).unwrap();
        let mut command = self.command(env!("CARGO_BIN_EXE_ob"));
        command.stdout(full.try_clone().unwrap());
        (command, full)
    }
    /// The status and standard error of a run whose standard output cannot
    /// be written.
    fn run(&self, args: &[&str], stdin: &str) -> (i32, String) {
        let (mut command, full) = self.unwritable();
        let mut child = command.args(args).stdin(Stdio::piped()).spawn().unwrap();
        // A run that stops first may read none of it.
        let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
        let output = child.wait_with_output().unwrap();
        assert_eq!(full.metadata().unwrap().len(), 0, "{args:?}");
        (
            output.status.code().unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }
    /// Standard output alone failed: exit 2, its one error line, which says
    /// `done`, and nothing else.
    fn fails(&self, args: &[&str], stdin: &str, done: &str) {
        let expected = format!("error: {UNWRITTEN}{done}\n");
        assert_eq!(self.run(args, stdin), (2, expected), "{args:?}");
    }
}

#[test]
fn a_result_that_cannot_be_written_is_no_verdict_and_no_success() {
    let dir = Dir::new();
    let unformatted = "{\"operations\":{},\n\"openbindings\":\"0.2.0\"}\n";
    dir.put("un.obi.json", unformatted);
    let one = "one.obi.json";
    let value = ["--operation", "one", "--input", "1"];
    for args in [
        &["validate", one][..],
        &["validate", one, "un.obi.json"],
        &["validate", one, "-F", "json"],
        &["validate", one, "--examples"],
        &["validate", one, "--kinds"],
        &[&["validate", one][..], &value].concat(),
        &["compat", one, one],
        &["compat", one, one, "-F", "json"],
        &["show", one],
        &["show", one, "one"],
        &["show", one, "one", "-F", "json"],
        &["fmt", "un.obi.json", "--check"],
        &["fmt", "un.obi.json", "--check", "-F", "json"],
        &["init", "-"],
        &["merge", "un.obi.json", one, "--dry-run", "-F", "json"],
        &["bundle", one, "-F", "json"],
        &["source", "pull", one, "--check"],
        &["context", "list"],
        &["context", "list", "-F", "json"],
        &["kind"],
        &["kind", "-F", "json"],
        &["kind", "local.openapi-3.1.r3"],
        &["kind", "no.such@1"],
        &["delegate", "list"],
        &["delegate", "list", "-F", "json"],
        // Every page, topic and script.
        &["--help"],
        &["-h"],
        &["--version"],
        &["help"],
        &["help", "output"],
        &["help", "validate"],
        &["validate", "--help"],
        &["validate", "-h"],
        &["help", "source"],
        &["completion", "bash"],
        &["completion", "zsh"],
        &["completion", "fish"],
        &["completion", "powershell"],
    ] {
        dir.fails(args, "", "");
    }
    let (code, said) = dir.run(&["source", "pull", one, "--check", "-F", "json"], "");
    let error = source_output_error(code, &said);
    assert_eq!(error["message"], UNWRITTEN);
    assert_eq!(error["mayHaveTakenEffect"], false);
    let args = [&["validate", one, "-F", "json"][..], &value].concat();
    assert_eq!(
        dir.run(&args, ""),
        (
            2,
            format!(
                "hint: add the input schema to operation one before checking input values\nerror: {UNWRITTEN}\n"
            )
        )
    );
    dir.fails(&["fmt", "-"], unformatted, "");
    dir.fails(&["merge", "-", one], unformatted, "");
    for (args, summary) in [
        (
            &["fmt", "un.obi.json", "--dry-run"][..],
            "would format un.obi.json (field order and whitespace)",
        ),
        (
            &["merge", "un.obi.json", one, "--dry-run"][..],
            "would add operation one",
        ),
    ] {
        assert_eq!(
            dir.run(args, ""),
            (2, format!("{summary}\nerror: {UNWRITTEN}\n"))
        );
    }
    assert_eq!(dir.text("un.obi.json"), unformatted);
}

/// Output with no final newline is only written when it is flushed.
#[test]
fn output_with_no_final_newline_that_cannot_be_written_fails_the_run() {
    let dir = Dir::new();
    let one = "one.obi.json";
    let other = ONE_LINE.replace("0.2.0", "0.9.0");
    dir.fails(&["show", one, "-F", "json"], "", "");
    dir.fails(&["show", "-", "-F", "json"], &other, "");
    dir.fails(&["fmt", one, "--canonical"], "", "");
    dir.fails(&["merge", "-", one], ONE_LINE, "");
    dir.fails(&["bundle", "-"], ONE_LINE, "");
    dir.fails(&["source", "pull", "-"], ONE_LINE, "");
}

#[cfg(unix)]
#[test]
fn a_dry_run_warns_about_terminal_escapes_before_its_hints() {
    let dir = Dir::new();
    let file = "one.obi.json";
    let api = json!({"openapi":"3.1.0","info":{"title":"Fixture","version":"1"},
    "servers":[{"url":"https://api.example.test"}],"paths":{
        "/read":{"get":{"operationId":"read","responses":{"200":{"description":"Done",
            "content":{"application/json":{"schema":{"type":"integer"}}}}}}},
        "/list":{"get":{"operationId":"list","summary":"Read \u{202e} items",
            "responses":{"204":{"description":"Done"}}}}
    }});
    dir.put("source.json", &api.to_string());
    let add = dir
        .command(env!("CARGO_BIN_EXE_ob"))
        .args(["source", "add", file, "api", "--from", "source.json"])
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );
    let pull = dir
        .command(env!("CARGO_BIN_EXE_ob"))
        .args(["source", "pull", file, "api", "--add", "read.api"])
        .output()
        .unwrap();
    assert!(
        pull.status.success(),
        "{}",
        String::from_utf8_lossy(&pull.stderr)
    );
    let mut doc: Value = serde_json::from_str(&dir.text(file)).unwrap();
    doc["operations"]["read"]["output"]["minimum"] = json!(1);
    let before = serde_json::to_string_pretty(&doc).unwrap();
    dir.put(file, &before);
    let result = dir
        .command("python3")
        .arg(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/support/stdout_terminal.py"),
        )
        .arg(env!("CARGO_BIN_EXE_ob"))
        .args(["source", "pull", file, "api", "--dry-run"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let diff = String::from_utf8(result.stdout).unwrap();
    assert!(diff.contains(r"Read \u202e items"), "{diff}");
    let log = String::from_utf8(result.stderr).unwrap();
    let summary = log.find("would add 1 operation and 1 binding").unwrap();
    let warning = log.find("shown escaped; redirect standard output").unwrap();
    let hint = log.find("hint:").unwrap();
    assert!(summary < warning && warning < hint, "{log}");
    assert_eq!(dir.text(file), before);
}

/// What the run did all the same follows the cause.
#[test]
fn a_run_that_wrote_a_file_says_so_when_its_report_cannot_be_written() {
    let dir = Dir::new();
    let unformatted = "{\"operations\":{},\n\"openbindings\":\"0.2.0\"}\n";
    for name in ["a.obi.json", "b.obi.json"] {
        dir.put(name, unformatted);
    }
    let formatted = |name: &str| format!("formatted {name} (field order and whitespace)\n");
    let error = |done: &str| format!("error: {UNWRITTEN}; {done}\n");
    // Each document's entry is written as it is judged: the second document
    // of the first run is left as it was.
    let json = ["fmt", "a.obi.json", "b.obi.json", "-F", "json"];
    let (code, said) = dir.run(&json, "");
    let expected = formatted("a.obi.json") + &error("a.obi.json was written");
    assert_eq!((code, said), (2, expected));
    assert_ne!(dir.text("a.obi.json"), unformatted);
    assert_eq!(dir.text("b.obi.json"), unformatted);
    // Two written before the one whose bytes are the output.
    dir.put("a.obi.json", unformatted);
    let (code, said) = dir.run(&["fmt", "a.obi.json", "b.obi.json", "-"], unformatted);
    let expected = formatted("a.obi.json")
        + &formatted("b.obi.json")
        + &error("a.obi.json and b.obi.json were written");
    assert_eq!((code, said), (2, expected));

    let one = "one.obi.json";
    let written = "; a.obi.json was written";
    dir.fails(&["merge", "a.obi.json", one, "-F", "json"], "", written);
    assert!(dir.text("a.obi.json").contains("\"one\""));
    // Merged already, it is written no more.
    dir.fails(&["merge", "a.obi.json", one, "-F", "json"], "", "");

    let content = json!({"application/json": {"schema": {}}});
    let list = json!({"get": {"operationId": "list", "responses": {"200": {
        "description": "ok", "content": content}}}});
    // A required header whose name cannot be sent is omitted on every pull.
    let page = json!({"get": {"operationId":"page", "parameters":[
        {"name":"bad header", "in":"header", "required":true, "schema":{"type":"string"}}
    ], "responses":{"200":{"description":"ok"}}}});
    let api = json!({"openapi": "3.1.0", "info": {"title": "Api", "version": "1"},
        "servers": [{"url": "http://127.0.0.1:9"}],
        "paths": {"/list": list, "/page": page}});
    let data = json!({ "document": api }).to_string();
    let kind = ["--kind", "local.openapi-3.1.r3", "--data"];
    let add = ["source", "add", "a.obi.json", "api", "-F", "json"];
    let (code, said) = dir.run(&[&add[..], &kind, &[&data]].concat(), "");
    let error = source_output_error(code, &said);
    assert_eq!(error["message"], format!("{UNWRITTEN}{written}"));
    assert_eq!(error["mayHaveTakenEffect"], true);
    assert_eq!(error["source"], "api");
    assert!(dir.text("a.obi.json").contains("\"sources\""));
    // The run's warnings are said, then its error (STYLE S2).
    let pull = ["source", "pull", "a.obi.json", "-F", "json"];
    for done in ["a.obi.json was written", ""] {
        let (code, said) = dir.run(&pull, "");
        assert!(said.starts_with("warning: "), "{said}");
        let sep = if done.is_empty() { "" } else { "; " };
        let error = source_output_error(code, &said);
        assert_eq!(error["message"], format!("{UNWRITTEN}{sep}{done}"));
        assert_eq!(error["mayHaveTakenEffect"], !done.is_empty());
        assert!(dir.text("a.obi.json").contains("\"list.api\""));
    }
    // A filter, whose document is nowhere, wrote nothing.
    let add = ["source", "add", "-", "api"];
    dir.fails(&[&add[..], &kind, &[&data]].concat(), ONE_LINE, "");
}

fn source_output_error(code: i32, stderr: &str) -> Value {
    assert_eq!(code, 2, "{stderr}");
    let report: Value = serde_json::from_str(stderr.lines().last().unwrap()).unwrap();
    assert_eq!(report["formatVersion"], 1);
    assert_eq!(report["code"], "ERR_OUTPUT");
    assert_eq!(
        report["hints"],
        json!(["give standard output a writable destination"])
    );
    report
}

/// A bundle's schema is fetched, so its write needs a socket.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_bundle_that_wrote_its_file_says_so() {
    let (origin, _) = serve(r#"{"type":"integer"}"#);
    let dir = Dir::new();
    let output = json!({"$ref": format!("{origin}/item.json")});
    let document = json!({"openbindings": "0.2.0", "operations": {"get": {"output": output}}});
    dir.put("b.obi.json", &document.to_string());
    let bundle = ["bundle", "b.obi.json", "-F", "json"];
    dir.fails(&bundle, "", "; b.obi.json was written");
    assert!(dir.text("b.obi.json").contains("\"schemas\""));
}

#[test]
fn a_registration_made_is_said_when_its_id_cannot_be_written() {
    let dir = Dir::new();
    let mut obi: Value = serde_json::from_str(job_contract::pull()).unwrap();
    let any = json!({"content": {"application/json": {"schema": {}}}});
    let mut paths = json!({});
    for key in obi["operations"].as_object().unwrap().clone().keys() {
        let name = key.rsplit('.').next().unwrap();
        let mut post = json!({"responses": {"200": any}});
        post["responses"]["200"]["description"] = "ok".into();
        if name != "listKinds" {
            post["requestBody"] = any.clone();
        }
        paths[format!("/{name}")] = json!({ "post": post });
        let mut data = json!({"path": format!("/{name}"), "method": "post"});
        if name != "listKinds" {
            data["input"] = json!({"body": "*"});
        }
        obi["bindings"][name] = json!({"operation": key, "source": "http", "data": data});
    }
    obi["sources"] = json!({"http": {"kind": "local.openapi-3.1.r3", "data": {"document": {
        "openapi": "3.1.0", "info": {"title": "Puller", "version": "1"},
        "servers": [{"url": "http://127.0.0.1:9"}], "paths": paths}}}});
    dir.put("delegate.obi.json", &obi.to_string());
    let add = ["delegate", "add", "--job", "pull", "delegate.obi.json"];
    dir.fails(&add, "", "; delegate d_0001 was registered");
    let json = [&add[..], &["-F", "json"]].concat();
    dir.fails(&json, "", "; delegate d_0002 was registered");
}

/// A server that answers every request with `body`, and the number of
/// requests it has read.
fn serve(body: &'static str) -> (String, std::sync::mpsc::Receiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (asked, requests) = std::sync::mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            for line in BufReader::new(stream.try_clone().unwrap()).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            let _ = asked.send(());
            // A call cancelled once its request was sent may have closed
            // its end, which is no failure of the server's.
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (origin, requests)
}
/// A document whose operation `list` a service at `origin` answers, and
/// `secret` only with context.
fn service(origin: &str) -> String {
    let answer = json!({"200": {"description": "ok", "content": {"application/json": {
        "schema": {}
    }}}});
    let api = json!({
        "openapi": "3.1.0",
        "info": {"title": "Api", "version": "1"},
        "servers": [{"url": origin}],
        "components": {"securitySchemes": {
            "key": {"type": "apiKey", "in": "header", "name": "X-Key"}
        }},
        "paths": {
            "/list": {"get": {"operationId": "list", "responses": answer}},
            "/secret": {"get": {"security": [{"key": []}], "responses": answer}}
        }
    });
    let binding = |path: &str| {
        json!({"operation": path, "source": "api",
            "data": {"path": format!("/{path}"), "method": "get"}})
    };
    json!({
        "openbindings": "0.2.0",
        "operations": {"list": {}, "secret": {}},
        "sources": {"api": {"kind": "local.openapi-3.1.r3", "data": {"document": api}}},
        "bindings": {"list.api": binding("list"), "secret.api": binding("secret")}
    })
    .to_string()
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn an_opened_call_whose_output_cannot_be_written_may_have_taken_effect() {
    let (origin, requests) = serve("{\"items\":[]}");
    let dir = Dir::new();
    dir.put("s.obi.json", &service(&origin));
    let using = "using binding list.api\n";
    let unsaid = format!(
        "error: {UNWRITTEN}; the call may have taken effect\nhint: keep the output reader open and check the service before retrying\n"
    );
    // The frames begin with the binding closing its input, which can come
    // before the request is sent, so only a call without --frames is sure
    // to reach the service. ob has exited, so a request it sent is on its
    // way, and one second is time enough to take it.
    let reached = |frames: &[&str]| match frames {
        [] => requests.recv_timeout(Duration::from_secs(10)).unwrap(),
        _ => requests.recv_timeout(Duration::from_secs(1)).unwrap_or(()),
    };
    for frames in [&[][..], &["--frames"]] {
        let call = [&["invoke", "s.obi.json", "list"][..], frames].concat();
        let (code, said) = dir.run(&call, "");
        assert_eq!(code, 1, "{call:?}: {said}");
        assert_eq!(
            said.replace(&format!("  {UNWRITTEN}\n"), ""),
            format!("{using}{unsaid}"),
            "{call:?}"
        );
        reached(frames);
    }
    // Nothing is sent to answer --preflight, or in a call refused before it
    // opens, whose own error and status its lost frame does not change.
    dir.fails(&["invoke", "s.obi.json", "list", "--preflight"], "", "");
    let refused = ["invoke", "s.obi.json", "secret", "--frames"];
    let (code, said) = dir.run(&refused, "");
    let lines: Vec<&str> = said.lines().collect();
    assert_eq!((code, lines[0]), (3, "using binding secret.api"));
    assert!(lines[1].ends_with(" (CONTEXT_REQUIRED)"), "{said}");
    assert_eq!(lines[2], format!("  {UNWRITTEN}"));
    let missing = "  missing login for operation secret: key (no credential)";
    assert_eq!(lines[3], missing);
    assert!(lines[4].starts_with("hint: ") && lines.len() == 5, "{said}");
    assert!(requests.try_recv().is_err());
    // Closing the result reader after an invocation opens still fails delivery.
    for frames in [&[][..], &["--frames"]] {
        let call = [&["invoke", "s.obi.json", "list"][..], frames].concat();
        let (code, said) = dir.unread(&call);
        assert_eq!(code, 1, "{call:?}: {said}");
        assert!(
            said.contains("the output reader closed before ob could deliver the result"),
            "{said}"
        );
        assert!(
            said.contains("keep the output reader open and check the service before retrying"),
            "{said}"
        );
        reached(frames);
    }
    let (code, said) = dir.unread(&refused);
    assert_eq!(code, 3, "{said}");
    assert!(said.contains(" (CONTEXT_REQUIRED)\n"), "{said}");
}

impl Dir {
    /// The status and standard error of a run whose standard output's
    /// reader went away before it wrote, as `grep -q` or `head` does once
    /// it has read enough.
    fn unread(&self, args: &[&str]) -> (i32, String) {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let mut command = self.command(env!("CARGO_BIN_EXE_ob"));
        let output = command.args(args).stdout(writer).output().unwrap();
        let said = String::from_utf8(output.stderr).unwrap();
        (output.status.code().unwrap(), said)
    }
}

/// A reader that went away ends the run's output quietly, as it did, and
/// leaves the run's answer: a pipeline under `set -o pipefail` whose reader
/// stops early, such as `ob validate x | grep -q`, keeps a non-conformant
/// document's 1. A run that had only output to give is done.
#[test]
fn a_reader_that_went_away_leaves_the_answer() {
    let dir = Dir::new();
    for args in [
        &["show", "one.obi.json"][..],
        &["show", "one.obi.json", "-F", "json"],
        &["show", "one.obi.json", "one"],
        &["fmt", "one.obi.json", "--canonical"],
        &["validate", "one.obi.json"],
        &["kind"],
        &["help", "output"],
        &["completion", "bash"],
        &["source", "pull", "one.obi.json", "--check"],
    ] {
        assert_eq!(dir.unread(args), (0, String::new()), "{args:?}");
    }
    dir.put(
        "no.obi.json",
        r#"{"openbindings":"0.2.0","operations":{"one":{"x":1}}}"#,
    );
    dir.put(
        "un.obi.json",
        "{\"operations\":{},\n\"openbindings\":\"0.2.0\"}\n",
    );
    let typed =
        |t: &str| json!({"openbindings": "0.2.0", "operations": {"one": {"input": {"type": t}}}});
    dir.put("string.obi.json", &typed("string").to_string());
    dir.put("integer.obi.json", &typed("integer").to_string());
    // A source that no longer offers secret: its binding is unmatched.
    let mut drift: Value = serde_json::from_str(&service("http://127.0.0.1:9")).unwrap();
    let paths = &mut drift["sources"]["api"]["data"]["document"]["paths"];
    paths.as_object_mut().unwrap().remove("/secret");
    dir.put("drift.obi.json", &drift.to_string());
    for args in [
        &["validate", "no.obi.json"][..],
        &["validate", "no.obi.json", "-F", "json"],
        // The documents after the one the reader left are checked too.
        &["validate", "one.obi.json", "no.obi.json"],
        &["compat", "string.obi.json", "integer.obi.json"],
        &[
            "compat",
            "string.obi.json",
            "integer.obi.json",
            "-F",
            "json",
        ],
        &["fmt", "un.obi.json", "one.obi.json", "--check"],
        &["fmt", "un.obi.json", "--check", "-F", "json"],
        &["source", "pull", "drift.obi.json", "--check"],
        &["source", "pull", "drift.obi.json", "--check", "-F", "json"],
    ] {
        // Nothing says the reader went away; a hint ob gave before it
        // found out stays given.
        let (code, said) = dir.unread(args);
        assert_eq!(code, 1, "{args:?}: {said}");
        assert!(
            said.lines().all(|line| line.starts_with("hint: ")),
            "{args:?}: {said}"
        );
    }
    // An error's status stays, and so does its line, which is not output.
    dir.put("s.obi.json", &service("http://127.0.0.1:9"));
    let (code, said) = dir.unread(&["invoke", "s.obi.json", "absent", "--frames"]);
    assert_eq!(code, 2, "{said}");
    assert!(
        said.starts_with("error: no operation named \"absent\""),
        "{said}"
    );
    let (code, said) = dir.unread(&["invoke", "s.obi.json", "secret", "--preflight"]);
    assert_eq!(code, 3, "{said}");
    assert!(said.contains(" (CONTEXT_REQUIRED)\n"), "{said}");
}

/// Standard error's reader going away (`ob ... 2>&1 >out | head -1`) changes
/// neither the exit status nor the result: a failure is never a success.
#[test]
fn an_error_output_no_one_reads_leaves_the_status_and_the_result() {
    let dir = Dir::new();
    let no = r#"{"openbindings":"0.2.0","operations":{"one":{"x":1}}}"#;
    dir.put("no.obi.json", no);
    dir.put("s.obi.json", &service("http://127.0.0.1:9"));
    for (args, status) in [
        // Wrong words, and what is not there.
        (&["vlidate"][..], 2),
        (&["validate", "--nope"], 2),
        (&["validate", "missing.json"], 2),
        (&["validate", "missing.json", "-F", "json"], 2),
        (&["show", "one.obi.json", "onw"], 2),
        (&["fmt", "missing.json"], 2),
        (&["kind", "local.openapi-3.1.r4"], 1),
        (&["bundle", "missing.json"], 2),
        (&["source", "pull", "missing.json"], 2),
        (&["delegate", "add", "one.obi.json"], 2),
        // Answers, each with an error, a hint or a warning beside it. The
        // documents after it are checked too.
        (&["validate", "no.obi.json"], 1),
        (&["validate", "missing.json", "no.obi.json"], 2),
        (&["merge", "one.obi.json", "no.obi.json", "--dry-run"], 3),
        (&["fmt", "one.obi.json", "--check"], 1),
        (&["fmt", "one.obi.json", "--dry-run"], 0),
        // Calls that end before a request.
        (&["invoke", "s.obi.json", "absent"], 2),
        (&["invoke", "s.obi.json", "secret", "--preflight"], 3),
        (&["invoke", "s.obi.json", "secret", "-F", "json"], 3),
    ] {
        let read = dir.command(env!("CARGO_BIN_EXE_ob")).args(args).output();
        let read = read.unwrap();
        assert_eq!(read.status.code(), Some(status), "{args:?}: {read:?}");
        assert!(!read.stderr.is_empty(), "{args:?}: nothing to leave unread");
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let mut unread = dir.command(env!("CARGO_BIN_EXE_ob"));
        let unread = unread.args(args).stderr(writer).output().unwrap();
        assert_eq!(unread.status.code(), Some(status), "{args:?}");
        assert_eq!(unread.stdout, read.stdout, "{args:?}");
    }
    // The change is made, though its summary goes nowhere.
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut init = dir.command(env!("CARGO_BIN_EXE_ob"));
    let init = init.args(["init", "new.obi.json"]).stderr(writer).output();
    assert_eq!(init.unwrap().status.code(), Some(0));
    assert!(dir.text("new.obi.json").contains("0.2.0"));
}

/// Each write to standard error of a run, whose standard error is a socket
/// that keeps them apart.
#[cfg(unix)]
fn writes(dir: &Dir, args: &[&str]) -> Vec<String> {
    use std::os::{fd::OwnedFd, unix::net::UnixDatagram};
    let (reader, writer) = UnixDatagram::pair().unwrap();
    let mut command = dir.command(env!("CARGO_BIN_EXE_ob"));
    command.args(args).stderr(OwnedFd::from(writer));
    command.output().unwrap();
    drop(command);
    reader.set_nonblocking(true).unwrap();
    let mut writes = Vec::new();
    let mut bytes = [0; 8192];
    while let Ok(n) = reader.recv(&mut bytes) {
        if n == 0 {
            break;
        }
        writes.push(String::from_utf8(bytes[..n].to_vec()).unwrap());
    }
    writes
}

/// Runs that share a standard error never tear a message: its line, its
/// details and its hints are written at once.
#[cfg(unix)]
#[test]
fn a_message_on_standard_error_is_written_at_once() {
    let dir = Dir::new();
    dir.put("s.obi.json", &service("http://127.0.0.1:9"));
    let un = "{\"operations\":{},\n\"openbindings\":\"0.2.0\"}\n";
    dir.put("un.obi.json", un);
    let no = "{\"openbindings\":\"0.2.0\",\"operations\":{\"one\":{\"x\":1}},\"title\":1}\n";
    dir.put("no.obi.json", no);
    let starts = |args: &[&str], expected: &[&[&str]]| {
        let writes = writes(&dir, args);
        assert_eq!(writes.len(), expected.len(), "{args:?}: {writes:?}");
        for (text, lines) in writes.iter().zip(expected) {
            assert!(text.ends_with('\n'), "{args:?}: {text:?}");
            let shown: Vec<&str> = text.lines().collect();
            assert_eq!(shown.len(), lines.len(), "{args:?}: {text:?}");
            for (shown, start) in shown.iter().zip(*lines) {
                assert!(shown.starts_with(start), "{args:?}: {text:?}");
            }
        }
    };
    // Usage, an unknown name, and a command the surface removed.
    let hinted: &[&[&str]] = &[&["error: ", "hint: "]];
    starts(&["vlidate"], hinted);
    starts(&["rename"], hinted);
    starts(&["fmt", "--wat"], hinted);
    starts(&["fmt", "un.obi.json", "-q"], hinted);
    starts(&["fmt", "http://a.invalid/b"], hinted);
    starts(&["show", "one.obi.json", "onw"], hinted);
    let schema = ["show", "one.obi.json", "schemas/Task"];
    starts(&schema, hinted);
    starts(&["validate", "nope.obi.json"], hinted);
    let of = ["validate", "one.obi.json", "--operation", "onw"];
    starts(&[&of[..], &["--input", "1"]].concat(), hinted);
    starts(&["bundle", "http://a.invalid/b"], hinted);
    let finding = &[&["error: ", "  no.obi.json:", "  1 other finding", "hint: "][..]];
    starts(&["merge", "one.obi.json", "no.obi.json"], finding);
    starts(&["source", "pull", "one.obi.json", "--wat"], hinted);
    starts(&["source", "pull", "no.obi.json"], finding);
    starts(&["delegate", "add", "one.obi.json"], hinted);
    starts(
        &["kind", "local.openapi-3.1.r4"],
        &[
            &["hint: did you mean local.openapi-3.2.r4?"],
            &["hint: did you mean local.openapi-3.1.r3?"],
            &["hint: did you mean local.openapi-3.0.r3?"],
        ],
    );
    // An error's details, as many lines as it has, and its hints.
    let no_binding = ["invoke", "s.obi.json", "list", "--binding", "wat"];
    starts(&no_binding, &[&["error: ", "  list.api "]]);
    starts(
        &["invoke", "one.obi.json", "one"],
        &[&["error: ", "hint: ", "hint: "]],
    );
    starts(
        &["invoke", "s.obi.json", "secret"],
        &[
            &["using binding secret.api"],
            &[
                "error: ",
                "  missing login for operation secret: key (no credential)",
                "hint: ",
            ],
        ],
    );
    // A warning and what explains it, then the error.
    starts(
        &["show", "no.obi.json", "onw"],
        &[&["warning: "], &["error: ", "hint: "]],
    );
    // Summaries, and what an edit of one line each says.
    starts(&["fmt", "un.obi.json"], &[&["formatted un.obi.json "]]);
    starts(&["fmt", "un.obi.json"], &[&["no change"]]);
    starts(&["init", "new.obi.json"], &[&["wrote new.obi.json"]]);
    starts(&["merge", "un.obi.json", "one.obi.json"], &[&["added "]]);
    starts(&["bundle", "un.obi.json"], &[&["no change"]]);
    starts(
        &["context", "remove", "s.obi.json", "api"],
        &[&["already absent: "]],
    );
    starts(&["delegate", "remove", "d_0001"], &[&["already absent: "]]);
}
