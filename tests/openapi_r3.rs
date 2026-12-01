//! CLI acceptance at the boundary between ob and the pinned adapter.
use openbindings::Document;
use openbindings_openapi::{KIND_30, KIND_31};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::{Command, Output, Stdio},
    thread::{self, JoinHandle},
    time::Duration,
};

struct Work(tempfile::TempDir);

impl Work {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn configure(&self, command: &mut Command) {
        command
            .current_dir(self.0.path())
            .env("OB_CONFIG_DIR", "config");
        for key in [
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
            command.env_remove(key);
        }
    }

    fn ob(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
        self.configure(&mut command);
        command.args(args);
        command
    }

    fn run(&self, args: &[&str], code: i32) -> Output {
        let output = self.ob(args).output().unwrap();
        expect(&output, code);
        output
    }

    fn file(&self, name: &str, contents: impl AsRef<[u8]>) {
        fs::write(self.0.path().join(name), contents).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.path().join(name)).unwrap()
    }

    fn filter(&self, args: &[&str], input: &[u8], code: i32) -> Output {
        let mut child = self
            .ob(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        expect(&output, code);
        output
    }

    #[cfg(unix)]
    fn terminal(&self, args: &[&str], steps: &[(&str, &str)], code: i32) -> Output {
        let mut command = Command::new("python3");
        self.configure(&mut command);
        let output = command
            .arg(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/support/service_terminal.py"),
            )
            .arg(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .env(
                "OB_SERVICE_TTY_STEPS",
                serde_json::to_string(steps).unwrap(),
            )
            .output()
            .unwrap();
        expect(&output, code);
        output
    }
}

fn expect(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        notes(output)
    );
}

fn notes(output: &Output) -> &str {
    std::str::from_utf8(&output.stderr).unwrap()
}

fn api(version: &str, origin: &str, paths: Value) -> Value {
    json!({
        "openapi": version, "info": {"title": "Fixture API", "version": "1"},
        "servers": [{"url": origin}], "paths": paths
    })
}

fn get() -> Value {
    json!({"operationId":"read", "responses":{"204":{"description":"Done"}}})
}

fn document(kind: &str, source: Value, binding: Value) -> Value {
    json!({
        "openbindings":"0.2.0",
        "operations":{"read":{}},
        "sources":{"api":{"kind":kind,"data":source}},
        "bindings":{"read.http":{"operation":"read","source":"api","data":binding}}
    })
}

#[test]
fn both_editions_add_pull_describe_and_are_suggested() {
    let work = Work::new();
    for (kind, version) in [(KIND_30, "3.0.4"), (KIND_31, "3.1.0")] {
        let description = api(
            version,
            "https://example.test",
            json!({"/read":{"get":get()}}),
        );
        let described = work.run(&["kind", kind, "-F", "json"], 0);
        let info: Value = serde_json::from_slice(&described.stdout).unwrap();
        assert_eq!(info["kind"], kind);
        assert_eq!(info["preview"], true);
        assert_eq!(info["supports"].as_array().unwrap().len(), 3);
        work.run(&["init", "sample.obi.json", "--name", version], 0);
        work.file("source.json", json!({"document":description}).to_string());
        work.run(
            &[
                "source",
                "add",
                "sample.obi.json",
                "api",
                "--kind",
                kind,
                "--data",
                "@source.json",
            ],
            0,
        );
        work.run(&["source", "pull", "sample.obi.json", "api"], 0);
        work.run(&["source", "pull", "sample.obi.json", "api", "--check"], 0);
        let validated = work.run(&["validate", "sample.obi.json", "--kinds"], 0);
        assert!(validated.stderr.is_empty(), "{}", notes(&validated));
        let written: Value = serde_json::from_str(&work.read("sample.obi.json")).unwrap();
        assert_eq!(written["sources"]["api"]["data"]["document"], description);
        assert_eq!(written["bindings"]["read.api"]["data"]["path"], "/read");
        fs::remove_file(work.0.path().join("sample.obi.json")).unwrap();
    }
    let described = work.run(&["kind", "openapi"], 1);
    for kind in ["example.openapi@1", KIND_31, KIND_30] {
        assert!(notes(&described).contains(&format!("did you mean {kind}?")));
    }
    work.run(&["init", "sample.obi.json"], 0);
    let added = work.run(
        &[
            "source",
            "add",
            "sample.obi.json",
            "api",
            "--kind",
            "openapi",
        ],
        3,
    );
    for kind in [KIND_31, KIND_30] {
        assert!(notes(&added).contains(&format!("did you mean {kind}?")));
    }
}

#[test]
fn raw_openapi_hints_use_the_edition_of_the_description() {
    let work = Work::new();
    let description = api(
        "3.0.4",
        "https://example.test",
        json!({"/read":{"get":get()}}),
    );
    work.file("raw.json", description.to_string());
    let checked = work.run(&["validate", "raw.json"], 1);
    assert!(notes(&checked).contains(
        "jq '{document: .}' raw.json | ob source add '<obi>' '<key>' --kind local.openapi-3.0.r3 --data -"
    ), "{}", notes(&checked));
    work.run(&["init", "sample.obi.json"], 0);
    let added = work.run(
        &[
            "source",
            "add",
            "sample.obi.json",
            "api",
            "--kind",
            KIND_31,
            "--data",
            "@raw.json",
        ],
        2,
    );
    assert!(notes(&added).contains(
        "jq '{document: .}' raw.json | ob source add sample.obi.json api --kind local.openapi-3.0.r3 --data -"
    ), "{}", notes(&added));
}

#[test]
fn validate_locates_static_problems_and_warns_of_profiles_and_unreadable_sources() {
    let work = Work::new();
    let basic = api(
        "3.1.0",
        "https://example.test",
        json!({"/read":{"get":get()}}),
    );
    let mut fixture = document(
        KIND_31,
        json!({"document":basic.to_string()}),
        json!({"path":"/read","method":"post"}),
    );
    fixture["sources"]["missingData"] = json!({"kind":KIND_31});
    fixture["sources"]["yaml"] = json!({"kind":KIND_31,"data":{"document":"openapi: 3.1.0\ninfo: {title: Fixture, version: '1'}\npaths: {}\n"}});
    fixture["sources"]["unusableServer"] = json!({"kind":KIND_31, "data":{"document":api(
        "3.1.0", "http://", json!({"/bad":{"get":get()}}),
    )}});
    // Every server names a scheme the kinds exclude, but a base URL given
    // as context still calls it: no warning that this ob cannot.
    fixture["sources"]["ftpOnly"] = json!({"kind":KIND_31, "data":{"document":api(
        "3.1.0", "ftp://files.example.test", json!({"/files":{"get":get()}}),
    )}});
    fixture["sources"]["excludedMedia"] = json!({"kind":KIND_31, "data":{"document":api(
        "3.1.0", "https://example.test", json!({"/bad":{"post":{
            "requestBody":{"required":true,"content":{"multipart/mixed":{}}}, "responses":get()["responses"]
        }}}),
    )}});
    for (binding, source, data) in [
        (
            "absentPath",
            "api",
            json!({"path":"/absent","method":"get"}),
        ),
        (
            "inputExpr",
            "api",
            json!({"path":"/read","method":"get","input":"$"}),
        ),
        (
            "outputExpr",
            "api",
            json!({"path":"/read","method":"get","output":"$"}),
        ),
        (
            "failureExpr",
            "api",
            json!({"path":"/read","method":"get","failure":"$"}),
        ),
        (
            "duplicateOutput",
            "api",
            json!({"path":"/read","method":"get",
            "output":{"body":"same","header":{"x-id":"same"}}}),
        ),
        (
            "unmatchedMedia",
            "api",
            json!({"path":"/read","method":"get","media":"text/plain"}),
        ),
        (
            "unusableMap",
            "api",
            json!({"path":"/read","method":"get","input":{"query":{"undeclared":"x"}}}),
        ),
        (
            "missing",
            "missingData",
            json!({"path":"/read","method":"get"}),
        ),
        ("yamlFirst", "yaml", json!({"path":"/read","method":"get"})),
        ("yamlLast", "yaml", json!({"path":"/read","method":"get"})),
        (
            "server",
            "unusableServer",
            json!({"path":"/bad","method":"get"}),
        ),
        (
            "ftpOnly",
            "ftpOnly",
            json!({"path":"/files","method":"get"}),
        ),
        (
            "media",
            "excludedMedia",
            json!({"path":"/bad","method":"post"}),
        ),
    ] {
        fixture["bindings"][binding] = json!({"operation":"read","source":source,"data":data});
    }
    fixture["operations"]["stringInput"] = json!({"input":{"type":"string"}});
    fixture["bindings"]["native"] = json!({
        "operation":"stringInput","source":"api","data":{"path":"/read","method":"get"}
    });
    work.file("check.obi.json", fixture.to_string());
    let output = work.run(&["validate", "check.obi.json", "--kinds", "-F", "json"], 1);
    let report = String::from_utf8(output.stdout.clone()).unwrap();
    for text in [
        "has no POST operation at /read",
        "has no path /absent",
        "binding-data-invalid",
        "/bindings/unmatchedMedia/data/media",
        "/bindings/unusableMap/data/input",
        "/bindings/inputExpr/data/input",
        "/bindings/outputExpr/data/output",
        "/bindings/failureExpr/data/failure",
        "server-profile-unimplemented",
        "request-media-excluded",
        "openbindings.openapi.missing-source-data",
        "openbindings.openapi.yaml-document-unimplemented",
        "the native HTTP request: path, query, header, cookie and body",
    ] {
        assert!(report.contains(text), "missing {text}: {report}");
    }
    assert_eq!(
        notes(&output)
            .matches("openbindings.openapi.yaml-document-unimplemented")
            .count(),
        1
    );
    assert!(!notes(&output).contains("pull"), "{}", notes(&output));
    assert!(
        !report.contains("server-scheme-excluded") && !report.contains("/bindings/ftpOnly"),
        "{report}"
    );
}

#[test]
fn source_add_uses_the_layout_that_pull_will_read() {
    let work = Work::new();
    let limit = openbindings_openapi::Options::default()
        .limits
        .document_bytes;
    let mut description = api(
        "3.1.0",
        "https://example.test",
        json!({"/read":{"get":get()}}),
    );
    let add = |file, code| {
        work.run(
            &[
                "source",
                "add",
                file,
                "api",
                "--kind",
                KIND_31,
                "--data",
                "@source.json",
            ],
            code,
        )
    };
    let persisted = |name| {
        let doc = Document::parse(work.read(name)).unwrap();
        doc.value()
            .at("/sources/api/data/document")
            .unwrap()
            .text()
            .len()
    };
    let init = |name| {
        work.run(&["init", name], 0);
        assert!(work.read(name).lines().count() > 1);
    };
    init("probe.obi.json");
    description["x-padding"] = "x".repeat(1024).into();
    work.file("source.json", json!({"document":description}).to_string());
    add("probe.obi.json", 0);
    let fixed_bytes = persisted("probe.obi.json") - 1024;
    for (name, bytes, code) in [("at.obi.json", limit, 0), ("over.obi.json", limit + 1, 2)] {
        init(name);
        let original = work.read(name);
        description["x-padding"] = "x".repeat(bytes - fixed_bytes).into();
        assert!(description.to_string().len() <= limit);
        work.file("source.json", json!({"document":description}).to_string());
        let result = add(name, code);
        if code == 0 {
            assert_eq!(persisted(name), bytes);
            work.run(&["source", "pull", name, "api"], 0);
            work.run(&["source", "pull", name, "api", "--check"], 0);
        } else {
            assert!(
                notes(&result).contains("openbindings.openapi.document-limit"),
                "{}",
                notes(&result)
            );
            assert_eq!(work.read(name), original);
        }
    }
}

#[test]
fn a_replacement_over_the_limit_writes_nothing_and_one_at_it_keeps_a_written_description() {
    let work = Work::new();
    let limit = openbindings_openapi::Options::default()
        .limits
        .document_bytes;
    let grouped = |n: usize| {
        let digits = n.to_string();
        let groups: Vec<_> = digits
            .as_bytes()
            .rchunks(3)
            .rev()
            .map(|group| std::str::from_utf8(group).unwrap())
            .collect();
        groups.join(",")
    };
    let mut description = api(
        "3.1.0",
        "https://example.test",
        json!({"/read":{"get":get()}}),
    );
    let mut supply = |padding: usize| {
        description["x-padding"] = "x".repeat(padding).into();
        work.file("source.json", json!({"document":description}).to_string());
        description.to_string().len()
    };
    let add = |extra: &[&str], code| {
        let mut args = vec![
            "source",
            "add",
            "doc.obi.json",
            "api",
            "--kind",
            KIND_31,
            "--data",
            "@source.json",
            "--replace",
        ];
        args.extend_from_slice(extra);
        work.run(&args, code)
    };
    let persisted = || {
        let doc = Document::parse(work.read("doc.obi.json")).unwrap();
        doc.value()
            .at("/sources/api/data/document")
            .unwrap()
            .text()
            .len()
    };
    work.run(&["init", "doc.obi.json"], 0);
    supply(1024);
    add(&[], 0);
    let fixed = persisted() - 1024;
    // A description the author wrote, which a replacement keeps.
    let text = work.read("doc.obi.json");
    let kind = format!("\"kind\": \"{KIND_31}\"");
    assert!(text.contains(&kind), "{text}");
    work.file(
        "doc.obi.json",
        text.replacen(&kind, &format!("\"description\": \"Ours\", {kind}"), 1),
    );
    let before = work.read("doc.obi.json");
    assert!(supply(limit + 1 - fixed) <= limit);
    for extra in [&["--dry-run"][..], &[]] {
        let out = add(extra, 2);
        let said = notes(&out);
        assert!(
            said.contains("openbindings.openapi.document-limit")
                && said.contains(&format!("{} bytes in this OBI", grouped(limit + 1)))
                && said.contains(&format!("over the {} bytes", grouped(limit))),
            "{said}"
        );
        assert_eq!(work.read("doc.obi.json"), before);
    }
    supply(limit - fixed);
    add(&[], 0);
    assert_eq!(persisted(), limit);
    let doc: Value = serde_json::from_str(&work.read("doc.obi.json")).unwrap();
    assert_eq!(doc["sources"]["api"]["description"], "Ours");
    work.run(&["source", "pull", "doc.obi.json", "api"], 0);
}

#[test]
fn replacing_source_data_and_checking_pulled_bindings_answer_different_questions() {
    let work = Work::new();
    let mut description = api(
        "3.1.0",
        "https://example.test",
        json!({"/read":{"get":get()}}),
    );
    let add = |doc| {
        [
            "source",
            "add",
            doc,
            "api",
            "--kind",
            KIND_31,
            "--data",
            "@source.json",
        ]
    };
    work.file("source.json", json!({"document":description}).to_string());
    work.run(&["init", "sample.obi.json"], 0);
    work.run(&add("sample.obi.json"), 0);
    work.run(&["source", "pull", "sample.obi.json", "api"], 0);
    let original = work.read("sample.obi.json");

    description["info"]["version"] = "2".into();
    work.file("source.json", json!({"document":description}).to_string());
    let dry_run = work.run(
        &[&add("sample.obi.json")[..], &["--replace", "--dry-run"]].concat(),
        0,
    );
    assert!(notes(&dry_run).contains("would replace source api"));
    assert_eq!(work.read("sample.obi.json"), original);
    let replace_then_check = |code| {
        let replaced = work.filter(
            &[&add("-")[..], &["--replace"]].concat(),
            original.as_bytes(),
            0,
        );
        work.filter(
            &["source", "pull", "-", "api", "--check"],
            &replaced.stdout,
            code,
        );
    };
    replace_then_check(0);
    let mut moved = get();
    moved["operationId"] = "moved".into();
    description["paths"] = json!({"/moved":{"get":moved}});
    work.file("source.json", json!({"document":description}).to_string());
    replace_then_check(1);
}

#[test]
fn live_refusal_uses_the_actual_input_and_keeps_portable_error_data_empty() {
    let work = Work::new();
    let doc = document(
        KIND_31,
        json!({"document":api(
            "3.1.0", "https://example.test", json!({"/read":{"get":get()}}),
        )}),
        json!({"path":"/read","method":"get"}),
    );
    work.file("sample.obi.json", doc.to_string());
    let result = work.run(
        &[
            "invoke",
            "sample.obi.json",
            "read",
            "--input",
            "1",
            "--frames",
        ],
        3,
    );
    assert!(notes(&result).contains("input-not-native"));
    assert_eq!(
        std::str::from_utf8(&result.stdout).unwrap(),
        "{\"kind\":\"error\",\"error\":{\"code\":\"ERR_REFUSED\"}}\n"
    );
}

// The listener never forwards a request. It records the received request
// and answers it locally, including when acting as an HTTP proxy.
#[derive(Debug)]
struct Request {
    line: String,
    fields: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn read(stream: &TcpStream) -> Self {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut fields = Vec::new();
        loop {
            let mut field = String::new();
            let size = reader.read_line(&mut field).unwrap();
            if size == 0 || field == "\r\n" {
                break;
            }
            let (name, value) = field.split_once(':').unwrap();
            fields.push((name.to_ascii_lowercase(), value.trim().to_owned()));
        }
        let mut request = Self {
            line: line.trim_end().to_owned(),
            fields,
            body: vec![],
        };
        let len = request
            .field("content-length")
            .map_or(0, |v| v.parse().unwrap());
        request.body.resize(len, 0);
        reader.read_exact(&mut request.body).unwrap();
        request
    }

    fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.as_str())
    }
}

struct Server {
    origin: String,
    seen: std::sync::mpsc::Receiver<Request>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Server {
    fn start(response: impl Fn(&Request) -> (u16, Option<String>) + Send + 'static) -> Self {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let (send, seen) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let worker = thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                let (mut stream, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(err) => panic!("{err}"),
                };
                stream.set_nonblocking(false).unwrap();
                let request = Request::read(&stream);
                let (status, location) = response(&request);
                send.send(request).unwrap();
                let header =
                    location.map_or_else(String::new, |url| format!("Location: {url}\r\n"));
                write!(stream, "HTTP/1.1 {status} Test\r\n{header}Content-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            }
        });
        Self {
            origin,
            seen,
            stop,
            worker: Some(worker),
        }
    }

    fn request(&self) -> Request {
        self.seen.recv_timeout(Duration::from_secs(2)).unwrap()
    }

    fn empty(&self) {
        assert!(self.seen.try_recv().is_err());
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let result = self.worker.take().unwrap().join();
        if !thread::panicking() {
            result.unwrap();
        }
    }
}

fn write_call(
    work: &Work,
    kind: &str,
    version: &str,
    origin: &str,
    operation: Value,
    method: &str,
) {
    let doc = document(
        kind,
        json!({"document":api(version, origin, json!({"/read":{(method):operation}}))}),
        json!({"path":"/read","method":method}),
    );
    work.file("call.obi.json", doc.to_string());
}

const INVOKE: &[&str] = &["invoke", "call.obi.json", "read", "--timeout", "8s"];

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn proxy_routes_before_connecting_and_sends_the_native_user_agent() {
    let work = Work::new();
    let destination = Server::start(|_| (204, None));
    let proxy = Server::start(|_| (407, None));
    write_call(&work, KIND_30, "3.0.4", &destination.origin, get(), "get");
    let address = proxy.origin.strip_prefix("http://").unwrap();
    let proxy_url = format!("http://user:pass@{address}");
    let failed = work
        .ob(INVOKE)
        .env("HTTP_PROXY", &proxy_url)
        .output()
        .unwrap();
    expect(&failed, 1);
    assert!(notes(&failed).contains("answered with status 407"));
    assert!(notes(&failed).contains("openbindings.openapi.status"));
    let got = proxy.request();
    assert_eq!(
        got.line,
        format!("GET {}/read HTTP/1.1", destination.origin)
    );
    let agent = concat!("ob/", env!("CARGO_PKG_VERSION"));
    assert_eq!(got.field("user-agent"), Some(agent));
    assert_eq!(got.field("accept-encoding"), Some("identity"));
    assert_eq!(got.field("proxy-authorization"), Some("Basic dXNlcjpwYXNz"));
    destination.empty();

    let excepted = work
        .ob(INVOKE)
        .env("HTTP_PROXY", &proxy_url)
        .env("NO_PROXY", "127.0.0.1")
        .output()
        .unwrap();
    expect(&excepted, 0);
    let direct = destination.request();
    assert_eq!(direct.line, "GET /read HTTP/1.1");
    assert_eq!(direct.field("user-agent"), Some(agent));
    assert_eq!(direct.field("proxy-authorization"), None);
    proxy.empty();

    for invalid in ["socks5://127.0.0.1:3", "http://127.0.0.1:65536"] {
        let failed = work.ob(INVOKE).env("HTTP_PROXY", invalid).output().unwrap();
        expect(&failed, 3);
        assert!(
            notes(&failed).contains("nothing was sent"),
            "{}",
            notes(&failed)
        );
        destination.empty();
        proxy.empty();
    }

    let https = destination.origin.replacen("http:", "https:", 1);
    write_call(&work, KIND_31, "3.1.0", &https, get(), "get");
    let failed = work
        .ob(INVOKE)
        .env("HTTPS_PROXY", &proxy_url)
        .output()
        .unwrap();
    expect(&failed, 2);
    assert!(notes(&failed).contains("connection or TLS establishment failed"));
    let tunnel = proxy.request();
    assert!(tunnel.line.starts_with("CONNECT 127.0.0.1:"), "{tunnel:?}");
    assert_eq!(tunnel.field("user-agent"), Some(agent));
    assert_eq!(
        tunnel.field("proxy-authorization"),
        Some("Basic dXNlcjpwYXNz")
    );
    destination.empty();
}

fn post() -> Value {
    let mut operation = get();
    operation["requestBody"] =
        json!({"required":true,"content":{"application/json":{"schema":{}}}});
    operation
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn a_body_changing_origins_requires_terminal_consent_even_with_yes() {
    let work = Work::new();
    let other = Server::start(|_| (204, None));
    let target = format!("{}/next", other.origin);
    let first = Server::start(move |_| (307, Some(target.clone())));
    write_call(&work, KIND_31, "3.1.0", &first.origin, post(), "post");
    let args = [INVOKE, &["--input", r#"{"body":{"hello":1}}"#]].concat();
    let refused = work.run(&[&args[..], &["--yes"]].concat(), 1);
    assert!(notes(&refused).contains("needs confirmation at a terminal"));
    assert!(notes(&refused).contains("was already sent"));
    let sent = first.request();
    assert_eq!(sent.line, "POST /read HTTP/1.1");
    assert_eq!(sent.body, br#"{"hello":1}"#);
    other.empty();

    #[cfg(unix)]
    {
        let refused = work.terminal(&args, &[("? [y/N] ", "")], 1);
        assert!(notes(&refused).contains("Resend its body to"));
        assert!(notes(&refused).contains("redirect of the request body was declined"));
        assert_eq!(first.request().body, sent.body);
        other.empty();
        let agreed = work.terminal(&args, &[("? [y/N] ", "y")], 0);
        assert!(notes(&agreed).contains("was already sent"));
        assert_eq!(first.request().body, sent.body);
        let resent = other.request();
        assert_eq!(resent.line, "POST /next HTTP/1.1");
        assert_eq!(resent.body, sent.body);
        let silent = work.terminal(&[&args[..], &["--no-input"]].concat(), &[], 1);
        assert!(!notes(&silent).contains("Resend its body to"));
        assert_eq!(first.request().body, sent.body);
        other.empty();
    }

    // A 303 changes this POST to a GET and drops the body.
    let target = format!("{}/next", other.origin);
    let see_other = Server::start(move |_| (303, Some(target.clone())));
    write_call(&work, KIND_31, "3.1.0", &see_other.origin, post(), "post");
    work.run(&args, 0);
    assert_eq!(see_other.request().body, sent.body);
    let received = other.request();
    assert_eq!(received.line, "GET /next HTTP/1.1");
    assert!(received.body.is_empty());

    let same = Server::start(|request| {
        if request.line.starts_with("POST /read ") {
            (308, Some("/next".into()))
        } else {
            (204, None)
        }
    });
    write_call(&work, KIND_31, "3.1.0", &same.origin, post(), "post");
    work.run(&args, 0);
    assert_eq!(same.request().body, sent.body);
    assert_eq!(same.request().body, sent.body);
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn only_a_first_connection_failure_says_nothing_was_sent() {
    let work = Work::new();
    let reserved = TcpListener::bind("127.0.0.1:0").unwrap();
    let closed = format!("http://{}", reserved.local_addr().unwrap());
    drop(reserved);
    let good = Server::start(|_| (204, None));
    let redirected = format!("{closed}/next");
    let first = Server::start(move |_| (307, Some(redirected.clone())));
    for (origin, code) in [(&closed, 2), (&first.origin, 1)] {
        let mut doc = document(
            KIND_31,
            json!({"document":api(
                "3.1.0", origin, json!({"/read":{"get":get()}}),
            )}),
            json!({"path":"/read","method":"get"}),
        );
        doc["sources"]["alternative"] = json!({"kind":KIND_31,"data":{"document":api(
            "3.1.0", &good.origin, json!({"/read":{"get":get()}})
        )}});
        doc["bindings"]["read.other"] = json!({
            "operation":"read","source":"alternative","data":{"path":"/read","method":"get"}
        });
        work.file("call.obi.json", doc.to_string());
        let result = work.run(&[INVOKE, &["--binding", "read.http"]].concat(), code);
        assert!(notes(&result).contains("connection or TLS establishment failed"));
        assert_eq!(notes(&result).contains("nothing was sent"), code == 2);
        assert_eq!(notes(&result).contains("--binding read.other"), code == 2);
    }
    assert_eq!(first.request().line, "GET /read HTTP/1.1");
    good.empty();
}

#[cfg(unix)]
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn reauthentication_uses_the_real_query_and_bearer_challenge_and_hides_both_values() {
    let work = Work::new();
    let server = Server::start(|request| {
        let works = (request.line.contains("key=new-query")
            && request.field("authorization") == Some("Bearer new-token"))
            || (request.line.contains("key=old-query")
                && request.field("authorization") == Some("Bearer old-token")
                && request.field("x-anonymous-case") == Some("yes"));
        (if works { 204 } else { 401 }, None)
    });
    let mut operation = get();
    operation["security"] = json!([{"bearer":[],"queryKey":[]},{}]);
    operation["parameters"] =
        json!([{"name":"X-Anonymous-Case","in":"header","schema":{"type":"string"}}]);
    let mut description = api("3.1.0", &server.origin, json!({"/read":{"get":operation}}));
    description["components"] = json!({"securitySchemes":{
        "queryKey":{"type":"apiKey","in":"query","name":"key"},
        "bearer":{"type":"http","scheme":"bearer"}
    }});
    let doc = document(
        KIND_31,
        json!({"document":description}),
        json!({"path":"/read","method":"get"}),
    );
    work.file("call.obi.json", doc.to_string());
    let held = json!({"credentials":{(server.origin.clone()):{"bearer":"old-token","queryKey":"old-query"}}});
    work.file("held.json", held.to_string());
    work.run(&["context", "set", "call.obi.json", "api", "@held.json"], 0);
    let refreshed = work.terminal(
        INVOKE,
        &[
            ("not echoed):", "new-token"),
            ("not echoed):", "new-query"),
            ("[Y/n] ", "n"),
        ],
        0,
    );
    assert!(
        notes(&refreshed)
            .contains("rejected the credentials for bearer and queryKey, answering 401"),
        "{}",
        notes(&refreshed)
    );
    for secret in ["old-token", "old-query", "new-token", "new-query"] {
        assert!(!notes(&refreshed).contains(secret));
    }
    assert!(server.request().line.contains("key=old-query"));
    assert!(server.request().line.contains("key=new-query"));
    server.empty();

    let mut anonymous = held;
    anonymous["security"] = json!([]);
    work.file("anonymous.json", anonymous.to_string());
    let result = work.run(
        &[
            INVOKE,
            &[
                "--context",
                "@anonymous.json",
                "--no-input",
                "--input",
                r#"{"header":{"X-Anonymous-Case":"yes"}}"#,
            ],
        ]
        .concat(),
        0,
    );
    assert!(
        !notes(&result).contains("rejected the credentials"),
        "{}",
        notes(&result)
    );
    let before = server.request();
    assert_eq!(before.line, "GET /read HTTP/1.1");
    assert_eq!(before.field("authorization"), None);
    let after = server.request();
    assert!(after.line.contains("key=old-query"), "{after:?}");
    assert_eq!(after.field("authorization"), Some("Bearer old-token"));
    server.empty();
}

#[cfg(unix)]
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn an_actual_base_url_challenge_replaces_the_held_server_whole() {
    let work = Work::new();
    let server = Server::start(|_| (204, None));
    write_call(&work, KIND_31, "3.1.0", "/relative", get(), "get");
    work.file(
        "old.json",
        r#"{"server":{"url":"https://old.test/","variables":{}}}"#,
    );
    // The old URL no longer appears in this source's server list.
    work.run(&["context", "set", "call.obi.json", "api", "@old.json"], 0);
    let no_terminal = work.run(&[INVOKE, &["--preflight"]].concat(), 3);
    let prediction: Value = serde_json::from_slice(&no_terminal.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", notes(&no_terminal)));
    let schema = &prediction["challenge"]["schema"]["properties"]["server"];
    assert_eq!(schema["additionalProperties"], false);
    let answer = work.terminal(
        INVOKE,
        &[("baseUrl): ", &server.origin), ("[Y/n] ", "y")],
        0,
    );
    assert!(notes(&answer).contains("stored context for call.obi.json api"));
    work.run(INVOKE, 0);
    for _ in 0..2 {
        assert_eq!(server.request().line, "GET /read HTTP/1.1");
    }
}
