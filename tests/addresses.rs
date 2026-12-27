//! From an address `ob` starts no program and calls nothing on this computer or in a
//! private network, but for the host and port that handed out the JSON. Each test
//! counts the requests that the other place got, and that the saved file still works.
//! Names that lead to this computer are in the tests of `src/network/address.rs`,
//! which give the answer for a name.
#![cfg(unix)]
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
    thread,
};

#[path = "support/desk.rs"]
#[allow(dead_code, reason = "tests/graph.rs needs more of it")]
mod desk;
use desk::{Desk, End};

/// A service on this computer. It answers a path with what it holds there, or leads on
/// to another address, and every other path with its own text.
#[derive(Clone)]
struct Place {
    port: u16,
    seen: Arc<Mutex<Vec<String>>>,
    holds: Arc<Mutex<Vec<(&'static str, Holds)>>>,
}
#[derive(Clone)]
enum Holds {
    Json(String),
    Moved(String),
}
impl Place {
    fn new() -> Self {
        Self::at("127.0.0.1:0")
    }
    fn at(address: &str) -> Self {
        let listener = TcpListener::bind(address).unwrap();
        let place = Self {
            port: listener.local_addr().unwrap().port(),
            seen: Arc::default(),
            holds: Arc::default(),
        };
        let its = place.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap();
                let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
                let held = its.holds.lock().unwrap().clone();
                let held = held.into_iter().find(|(at, _)| *at == path);
                let (status, place, body) = match held.map(|(_, held)| held) {
                    Some(Holds::Json(text)) => ("200 OK", String::new(), text),
                    Some(Holds::Moved(to)) => {
                        ("302 Found", format!("location: {to}\r\n"), String::new())
                    }
                    None => ("200 OK", String::new(), "{}".to_owned()),
                };
                its.seen.lock().unwrap().push(path);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\n{place}content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        place
    }
    fn holds(&self, path: &'static str, what: Holds) {
        self.holds.lock().unwrap().push((path, what));
    }
    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    /// The paths that were asked for since the last look.
    fn seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().unwrap())
    }
    /// Hands out this interface at an address of its own, and for the origin.
    fn hands_out(&self, interface: &Value) -> String {
        for path in ["/obi.json", "/.well-known/openbindings"] {
            self.holds(path, Holds::Json(interface.to_string()));
        }
        format!("{}/obi.json", self.origin())
    }
}

/// An interface whose operations are each a GET of the path of their name, at the
/// server of their source.
fn interface(operations: &[(&str, &str)]) -> Value {
    let mut all = json!({"openbindings": "0.2.0", "operations": {}, "sources": {}, "bindings": {}});
    for (name, server) in operations {
        let answers = json!({"200": {"description": "Done", "content": {"application/json": {"schema": {}}}}});
        let path = format!("/{name}");
        all["operations"][*name] = json!({});
        all["sources"][*name] = json!({"kind": "local.openapi-3.1.r3", "data": {"document": {
            "openapi": "3.1.0", "info": {"title": "T", "version": "1"},
            "servers": [{"url": server}],
            "paths": {(&path): {"get": {"responses": answers}}}
        }}});
        all["bindings"][format!("{name}.http")] =
            json!({"operation": name, "source": name, "data": {"path": path, "method": "get"}});
    }
    all
}

const ANSWER: &str = "{}\n";
const RULE: &str = "from an address ob starts no program and calls nothing on this computer or in a private network. Nothing was started or sent";
#[track_caller]
fn refuses(end: &End, address: &str, what: &str) {
    assert_eq!(end.code, Some(3), "{end:?}");
    assert_eq!(end.out, "", "{end:?}");
    for part in [what, RULE, &format!("\nhint: ob get {address} saves ")] {
        assert!(end.err.contains(part), "{part}: {end:?}");
    }
}

#[test]
fn a_call_of_another_port_here_is_refused_until_the_interface_is_saved() {
    let (desk, giver, other) = (Desk::new(), Place::new(), Place::new());
    let address = giver.hands_out(&interface(&[("list", &other.origin())]));
    let origin = giver.origin();
    desk.done(&["shortcut", "add", "tasks", &address]);
    giver.seen();
    let what = format!("the call goes to {}, an address that", other.origin());
    for (words, address) in [
        (&["invoke", &address, "list"][..], &address),
        (&["invoke", &address, "list", "--yes"], &address),
        (&["invoke", &address, "list", "--preflight"], &address),
        (&[&address, "list"], &address),
        (&["tasks", "list"], &address),
        (&["invoke", "tasks", "list"], &address),
        (&["invoke", &origin, "list"], &origin),
        (&[&origin, "list"], &origin),
    ] {
        refuses(&desk.run(words), address, &what);
        assert_eq!(giver.seen().len(), 1, "{words:?}");
        assert_eq!(other.seen(), [""; 0], "{words:?}");
    }
    // What calls nothing says it beforehand.
    for words in [["show", &address], ["validate", &address]] {
        let end = desk.run(&words);
        assert_eq!(end.code, Some(0), "{end:?}");
        let warned = format!("The source \"list\" calls {}, an address", other.origin());
        assert!(end.err.contains(&warned), "{end:?}");
        assert!(
            end.err.contains(&format!("ob get {address} saves")),
            "{end:?}"
        );
    }
    desk.done(&["get", &address, "mine.obi.json"]);
    assert_eq!(other.seen(), [""; 0]);
    for words in [
        &["invoke", "mine.obi.json", "list"][..],
        &["mine.obi.json", "list"],
    ] {
        assert_eq!(desk.done(words), ANSWER);
        assert_eq!(other.seen(), ["/list"], "{words:?}");
    }
    let quiet = desk.run(&["show", "mine.obi.json"]);
    assert!(!quiet.err.contains("from an address"), "{quiet:?}");
}

#[test]
fn the_host_and_port_that_handed_out_the_json_can_be_called() {
    let (desk, giver) = (Desk::new(), Place::new());
    let address = giver.hands_out(&interface(&[("list", &giver.origin())]));
    for doc in [&address, &giver.origin()] {
        assert_eq!(desk.done(&["invoke", doc, "list"]), ANSWER);
        assert_eq!(giver.seen().last().unwrap(), "/list");
    }
    // After a redirect, that is the one that answered, and not the one that was typed.
    let first = Place::new();
    first.holds("/obi.json", Holds::Moved(address));
    let typed = format!("{}/obi.json", first.origin());
    assert_eq!(desk.done(&["invoke", &typed, "list"]), ANSWER);
    assert_eq!(first.seen(), ["/obi.json"]);
    let back = Place::new();
    let to = back.hands_out(&interface(&[("list", &first.origin())]));
    let moves = Place::new();
    moves.holds("/obi.json", Holds::Moved(to));
    let typed = format!("{}/obi.json", moves.origin());
    refuses(
        &desk.run(&["invoke", &typed, "list"]),
        &typed,
        &first.origin(),
    );
    assert_eq!(first.seen(), [""; 0]);
}

#[test]
fn each_spelling_of_an_address_here_is_refused() {
    let (desk, giver, other) = (Desk::new(), Place::new(), Place::new());
    let port = other.port;
    // The giver's own port, under another name of this computer, is not the same place.
    let own = giver.port;
    for server in [
        format!("http://localhost:{port}"),
        format!("http://LOCALHOST:{port}"),
        format!("http://api.localhost:{port}"),
        format!("http://127.1:{port}"),
        format!("http://2130706433:{port}"),
        format!("http://0.0.0.0:{port}"),
        format!("http://[::1]:{port}"),
        format!("http://[::ffff:127.0.0.1]:{port}"),
        format!("http://[::ffff:7f00:1]:{port}"),
        format!("http://[64:ff9b::7f00:1]:{port}"),
        format!("http://localhost:{own}"),
        "http://10.0.0.1".into(),
        "http://169.254.169.254".into(),
        "http://100.64.0.1".into(),
        "http://[fd00::1]".into(),
        "http://[fe80::1]".into(),
    ] {
        giver.holds.lock().unwrap().clear();
        let address = giver.hands_out(&interface(&[("list", &server)]));
        refuses(
            &desk.run(&["invoke", &address, "list"]),
            &address,
            "the call goes to ",
        );
        assert_eq!(giver.seen(), ["/obi.json"], "{server}");
        assert_eq!(other.seen(), [""; 0], "{server}");
    }
}

#[test]
fn a_redirect_of_a_call_is_not_followed_to_another_port_here() {
    let (desk, giver, other) = (Desk::new(), Place::new(), Place::new());
    let address = giver.hands_out(&interface(&[("list", &giver.origin())]));
    giver.holds("/list", Holds::Moved(format!("{}/secret", other.origin())));
    let end = desk.run(&["invoke", &address, "list"]);
    assert_ne!(end.code, Some(0), "{end:?}");
    assert_eq!(giver.seen(), ["/obi.json", "/list"]);
    assert_eq!(other.seen(), [""; 0], "{end:?}");
    for part in [
        "ob stopped the redirect to",
        "calls nothing on this computer or in a private network",
        &format!("hint: ob get {address} saves "),
    ] {
        assert!(end.err.contains(part), "{part}: {end:?}");
    }
    desk.done(&["get", &address, "mine.obi.json"]);
    assert_eq!(desk.done(&["invoke", "mine.obi.json", "list"]), ANSWER);
    assert_eq!(other.seen(), ["/secret"]);
}

/// A tool that notes that it ran.
fn tool(desk: &Desk) -> Value {
    desk.script(
        "noter",
        "#!/bin/sh\necho ran >> \"$(dirname \"$0\")/log\"\necho '\"noted\"'\n",
    );
    json!({"kind": "local.usage-7.7.r1", "data": {"document": "bin \"noter\"\ncmd \"note\" { }\n"}})
}
fn with_note(mut interface: Value, tool: Value) -> Value {
    interface["operations"]["note"] = json!({});
    interface["sources"]["tool"] = tool;
    interface["bindings"]["note.tool"] =
        json!({"operation": "note", "source": "tool", "data": {"command": "note", "input": {}}});
    interface
}

#[test]
fn no_program_starts_from_an_address() {
    let (desk, giver) = (Desk::new(), Place::new());
    let address = giver.hands_out(&with_note(interface(&[]), tool(&desk)));
    for more in [
        &[][..],
        &["--yes"],
        &["--no-input", "--yes"],
        &["--preflight"],
    ] {
        let end = desk.run(&[&["invoke", &address, "note"][..], more].concat());
        refuses(
            &end,
            &address,
            "\"note.tool\" runs a program on this computer",
        );
        assert!(desk.log().is_empty(), "{more:?}");
    }
    desk.done(&["get", &address, "mine.obi.json"]);
    desk.done(&["invoke", "mine.obi.json", "note"]);
    assert_eq!(desk.log(), ["ran"]);
    // JSON through a pipe is used without a question.
    let mut ob = desk.ob(&["invoke", "-", "note"]);
    let mut ob = ob.stdin(std::process::Stdio::piped()).spawn().unwrap();
    let text = desk.read("mine.obi.json");
    ob.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    assert!(ob.wait().unwrap().success());
    assert_eq!(desk.log(), ["ran", "ran"]);
}

#[test]
fn a_graph_is_refused_before_its_first_step_if_a_later_one_is_barred() {
    let (desk, giver, other) = (Desk::new(), Place::new(), Place::new());
    let operations = [("first", &*giver.origin()), ("other", &*other.origin())];
    let mut all = with_note(interface(&operations), tool(&desk));
    all["sources"]["graphs"] = json!({"kind": "local.operation-graph.r1"});
    for last in ["note", "other", "first"] {
        let name = format!("then-{last}");
        all["operations"][&name] = json!({});
        all["bindings"][format!("{name}.graph")] = json!({"operation": name, "source": "graphs", "data": {
            "nodes": {"a": "first", "b": last},
            "edges": [["$input", "a"], ["a", "b"], ["b", "$output"]]
        }});
    }
    let address = giver.hands_out(&all);
    for (last, what) in [("note", "runs a program"), ("other", "the call goes to")] {
        let name = format!("then-{last}");
        for more in [&[][..], &["--yes"], &["--preflight"]] {
            let call = ["invoke", &address, &name, "--input", "{}"];
            let end = desk.run(&[&call[..], more].concat());
            assert_eq!(end.code, Some(3), "{end:?}");
            for part in [what, &format!("ob get {address} saves ")] {
                assert!(end.err.contains(part), "{part}: {end:?}");
            }
            assert_eq!(giver.seen(), ["/obi.json"], "{end:?}");
            assert_eq!(other.seen(), [""; 0]);
            assert!(desk.log().is_empty());
        }
    }
    // Steps that the rule lets through still run.
    desk.done(&["invoke", &address, "then-first", "--input", "{}"]);
    assert_eq!(giver.seen(), ["/obi.json", "/first", "/first"]);
    desk.done(&["get", &address, "mine.obi.json"]);
    giver.seen();
    for name in ["then-note", "then-other"] {
        desk.done(&["invoke", "mine.obi.json", name, "--input", "{}"]);
    }
    assert_eq!((giver.seen().len(), other.seen().len()), (2, 1));
    assert_eq!(desk.log(), ["ran"]);
}

#[test]
fn a_proxy_gets_no_call_whose_end_ob_cannot_see() {
    let (desk, giver, proxy) = (Desk::new(), Place::new(), Place::new());
    let address = giver.hands_out(&interface(&[
        ("named", "http://tasks.example.invalid"),
        ("public", "http://1.1.1.1"),
    ]));
    let through = |words: &[&str]| {
        End::of(
            desk.ob(words)
                .env("HTTP_PROXY", proxy.origin())
                .output()
                .unwrap(),
        )
    };
    let end = through(&["invoke", &address, "named"]);
    refuses(
        &end,
        &address,
        "http://tasks.example.invalid, an address that a proxy resolves",
    );
    assert_eq!(proxy.seen(), [""; 0]);
    let end = through(&["invoke", &address, "public"]);
    assert_eq!(end.code, Some(0), "{end:?}");
    assert_eq!(proxy.seen(), ["http://1.1.1.1/public"]);
    desk.done(&["get", &address, "mine.obi.json"]);
    let end = through(&["invoke", "mine.obi.json", "named"]);
    assert_eq!(end.code, Some(0), "{end:?}");
    assert_eq!(proxy.seen(), ["http://tasks.example.invalid/named"]);
}
