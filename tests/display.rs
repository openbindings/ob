//! What a diff, a value, a frame and a report show where standard output is
//! a terminal, and the exact bytes where it is not (R6, choice 77).
#![cfg(unix)]
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::Path,
    process::{Command, Stdio},
    thread,
};
use tempfile::TempDir;

#[path = "support/warnings.rs"]
mod warnings;

/// One of each kind of character a text view escapes, as a terminal shows it.
const HIDDEN: [(&str, &str); 7] = [
    ("\u{7f}", r"\u007f"),
    ("\u{9b}", r"\u009b"),
    ("\u{200b}", r"\u200b"),
    ("\u{2028}", r"\u2028"),
    ("\u{202e}", r"\u202e"),
    ("\u{2066}", r"\u2066"),
    ("\u{e0041}", r"\udb40\udc41"),
];
/// The joiners, which Persian, Hindi and emoji use, are never escaped.
const JOINERS: &str = "\u{200c}\u{200d}";

/// A text that holds them all.
fn hidden() -> String {
    let all: String = HIDDEN.iter().map(|(c, _)| *c).collect();
    format!("a{all}b{JOINERS}c")
}
fn shown(text: &str) -> String {
    HIDDEN
        .iter()
        .fold(text.to_owned(), |text, (c, shown)| text.replace(c, shown))
}
fn count(text: &str) -> usize {
    HIDDEN.iter().map(|(c, _)| text.matches(c).count()).sum()
}

struct Dir(TempDir);
impl Dir {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn put(&self, name: &str, document: &Value) {
        let text = serde_json::to_string_pretty(document).unwrap();
        fs::write(self.0.path().join(name), text + "\n").unwrap();
    }
    /// The status, standard output and standard error of a run whose standard
    /// output is a pipe or a terminal.
    fn run(&self, args: &[&str], stdin: &str, terminal: bool) -> (i32, String, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ob"));
        if terminal {
            command = Command::new("python3");
            command
                .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/stdout_terminal.py"))
                .arg(env!("CARGO_BIN_EXE_ob"));
        }
        let mut child = command
            .args(args)
            .current_dir(self.0.path())
            .env("OB_CONFIG_DIR", self.0.path().join("config"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        warnings::check(&output.stdout, &output.stderr);
        (
            output.status.code().unwrap(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }
    /// A pipe holds the exact bytes, and a terminal shows the same with
    /// the hidden characters escaped and one warning, which follows the
    /// other warnings and comes before any error or hint (STYLE S2). The
    /// piped standard output.
    fn check(&self, args: &[&str], stdin: &str, status: i32) -> String {
        let (code, piped, said) = self.run(args, stdin, false);
        assert_eq!(code, status, "{args:?}: {said}");
        assert!(!said.contains("shown escaped"), "{args:?}: {said}");
        assert!(count(&piped) > 0, "{args:?}: {piped}");
        let (code, terminal, warned) = self.run(args, stdin, true);
        assert_eq!(code, status, "{args:?}: {warned}");
        let warning = format!(
            "warning: {} characters are shown escaped; redirect standard output for the exact bytes\n",
            count(&piped)
        );
        // A report's warnings hold it too, which the harness checks.
        if !piped.contains("\n  \"warnings\": [") {
            assert_eq!(terminal, shown(&piped), "{args:?}");
        }
        assert_eq!(count(&terminal), 0, "{args:?}: {terminal}");
        assert_eq!(
            terminal.matches(JOINERS).count(),
            piped.matches(JOINERS).count(),
            "{args:?}"
        );
        let (before, after) = warned.split_once(&warning).expect(&warned);
        assert_eq!(format!("{before}{after}"), said, "{args:?}");
        for line in before.lines() {
            assert!(
                !line.starts_with("error: ") && !line.starts_with("hint: "),
                "{args:?}: {warned}"
            );
        }
        assert!(!after.contains("warning: "), "{args:?}: {warned}");
        piped
    }
}

/// A document whose operation and schema hold hidden characters.
fn document() -> Value {
    json!({
        "openbindings": "0.2.0",
        "name": "Hidden",
        "operations": {"list": {
            "description": hidden(),
            "output": {"$ref": "#/schemas/Item"}
        }},
        "schemas": {"Item": {"type": "string", "description": hidden()}}
    })
}

#[test]
fn a_document_a_part_and_a_diff() {
    let dir = Dir::new();
    let document = document();
    dir.put("doc.obi.json", &document);
    let text = fs::read_to_string(dir.0.path().join("doc.obi.json")).unwrap();
    let piped = dir.check(&["show", "doc.obi.json", "-F", "json"], "", 0);
    assert_eq!(piped, text);
    for part in ["list", "schemas/Item"] {
        dir.check(&["show", "doc.obi.json", part, "-F", "json"], "", 0);
    }
    dir.check(&["fmt", "doc.obi.json", "--dry-run"], "", 0);
    dir.check(&["fmt", "doc.obi.json", "--canonical"], "", 0);
    dir.check(&["fmt", "-"], &text, 0);
    dir.check(&["init", "-", "--name", &hidden()], "", 0);
    // The text of another line, which is printed as stored.
    let other = text.replace("0.2.0", "0.9.0");
    dir.check(&["show", "-", "-F", "json"], &other, 0);
    // A non-conformant document is shown with its own warning first.
    let mut broken = document.clone();
    broken["title"] = json!(1);
    dir.put("broken.obi.json", &broken);
    dir.check(&["show", "broken.obi.json", "-F", "json"], "", 0);
    // An OpenAPI description, whose hint comes last.
    dir.put(
        "openapi.json",
        &json!({"openapi": "3.1.0", "info": {"title": hidden(), "version": "1"}, "paths": {}}),
    );
    dir.check(&["show", "openapi.json", "-F", "json"], "", 0);
}

#[test]
fn an_edits_diff_its_report_and_its_document() {
    let dir = Dir::new();
    dir.put("doc.obi.json", &document());
    let mine = json!({"openbindings": "0.2.0", "operations": {}});
    dir.put("mine.obi.json", &mine);
    let merge = ["merge", "mine.obi.json", "doc.obi.json", "--dry-run"];
    dir.check(&merge, "", 0);
    // A report holds the values it copies: the warning is in its warnings too,
    // and its other bytes are the piped ones, escaped.
    let report = [&merge[..], &["-F", "json"]].concat();
    let piped = dir.check(&report, "", 0);
    let (_, terminal, _) = dir.run(&report, "", true);
    let before = piped.split_once("\n  \"warnings\": []").unwrap().0;
    assert!(terminal.starts_with(&shown(before)), "{terminal}");
    let (piped, terminal): (Value, Value) = (
        serde_json::from_str(&piped).unwrap(),
        serde_json::from_str(&terminal).unwrap(),
    );
    assert_eq!(piped["patch"], terminal["patch"]);
    assert_eq!(piped["warnings"], json!([]));
    dir.check(&["merge", "-", "doc.obi.json"], &mine.to_string(), 0);

    // What a pull adds is a kind's, and reaches the same diff.
    let pulled = json!({
        "openbindings": "0.2.0",
        "operations": {},
        "sources": {"api": {"kind": "local.openapi-3.1.r3", "data": {"document": api("http://x.invalid")}}}
    });
    dir.put("pull.obi.json", &pulled);
    dir.check(&["source", "pull", "pull.obi.json", "--dry-run"], "", 0);
    dir.check(&["source", "pull", "-"], &pulled.to_string(), 0);
    let report = ["source", "pull", "pull.obi.json", "--dry-run", "-F", "json"];
    dir.check(&report, "", 0);
}

/// An OpenAPI description with hidden characters in what it says and answers,
/// and in the name of the security scheme a challenge names.
fn api(server: &str) -> Value {
    let secured = json!([{ hidden(): [] }]);
    let answer = json!({"200": {"description": "ok", "content": {"application/json": {
        "schema": {"type": "object"}
    }}}});
    json!({
        "openapi": "3.1.0",
        "info": {"title": "Hidden", "version": "1"},
        "servers": [{"url": server}],
        "components": {"securitySchemes": {
            hidden(): {"type": "apiKey", "in": "header", "name": "X-Key", "description": hidden()}
        }},
        "paths": {
            "/list": {"get": {"operationId": "list", "description": hidden(), "responses": answer}},
            "/secret": {"get": {"operationId": "secret", "security": secured, "responses": answer}}
        }
    })
}

#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn values_frames_and_preflight() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let body = json!({"value": hidden()}).to_string();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let lines = BufReader::new(stream.try_clone().unwrap()).lines();
            for line in lines {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let dir = Dir::new();
    let binding = |path: &str| {
        let data = json!({"path": format!("/{path}"), "method": "get"});
        json!({"operation": path, "source": "api", "data": data})
    };
    dir.put(
        "doc.obi.json",
        &json!({
            "openbindings": "0.2.0",
            "operations": {"list": {}, "secret": {}},
            "sources": {"api": {"kind": "local.openapi-3.1.r3", "data": {"document": api(&origin)}}},
            "bindings": {"list.api": binding("list"), "secret.api": binding("secret")}
        }),
    );
    let call = ["invoke", "doc.obi.json"];
    dir.check(&[&call[..], &["list"]].concat(), "", 0);
    let frames = dir.check(&[&call[..], &["list", "--frames"]].concat(), "", 0);
    assert!(
        (frames.lines()).any(|frame| frame.starts_with("{\"kind\":\"output\"")),
        "{frames}"
    );
    // The error frame, whose data is the kind's, and the answer of a
    // preflight, which is the same challenge.
    let error = dir.check(&[&call[..], &["secret", "--frames"]].concat(), "", 3);
    assert!(error.contains("CONTEXT_REQUIRED"), "{error}");
    dir.check(&[&call[..], &["secret", "--preflight"]].concat(), "", 3);

    // An embedded schema in the diff and the report of a bundle.
    dir.put(
        "bundle.obi.json",
        &json!({"openbindings": "0.2.0", "operations": {"get": {
            "output": {"$ref": format!("{origin}/item.json")}
        }}}),
    );
    let bundle = ["bundle", "bundle.obi.json", "--dry-run"];
    dir.check(&bundle, "", 0);
    dir.check(&[&bundle[..], &["-F", "json"]].concat(), "", 0);
}
