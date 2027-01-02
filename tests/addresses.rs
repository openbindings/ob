//! From an address `ob` starts no program and calls nothing on this computer or in a
//! private network, but for the host and port that handed out the JSON. Each test
//! counts the requests that the other place got, and that the saved file still works.
//! `src/network/address.rs` and `src/openapi_transport.rs` test names with a given answer.
#![cfg(unix)]
use openbindings_cli::kinds::LITERAL_KIND;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, TcpListener, ToSocketAddrs},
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
    /// The same request again at another address.
    Again(String),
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
                let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
                let length = request.split("content-length: ").nth(1);
                let length = length.and_then(|it| it.lines().next()?.parse().ok());
                let _ = stream.read_exact(&mut vec![0; length.unwrap_or(0)]);
                let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
                let held = its.holds.lock().unwrap().clone();
                // A publisher can replace a document at the same address.
                let held = held.into_iter().rev().find(|(at, _)| *at == path);
                let (status, place, body) = match held.map(|(_, held)| held) {
                    Some(Holds::Json(text)) => ("200 OK", String::new(), text),
                    Some(Holds::Moved(to)) => {
                        ("302 Found", format!("location: {to}\r\n"), String::new())
                    }
                    Some(Holds::Again(to)) => (
                        "307 Temporary Redirect",
                        format!("location: {to}\r\n"),
                        String::new(),
                    ),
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
        all["sources"][*name] = json!({"kind": "local.openapi-3.1.r4", "data": {"document": {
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
const RULE: &str = "from an address ob starts no program and calls nothing on this computer or in a private network. ";
/// Only this one: another part of the call may have acted before.
const UNDONE: [&str; 2] = ["This request was not sent", "The program was not started"];
#[track_caller]
fn refuses(end: &End, address: &str, what: &str) {
    assert_eq!(end.code, Some(3), "{end:?}");
    assert_eq!(end.out, "", "{end:?}");
    for part in [what, RULE, &format!("\nhint: ob get {address} saves ")] {
        assert!(end.err.contains(part), "{part}: {end:?}");
    }
    let undone = UNDONE[usize::from(what.contains(" runs a program "))];
    assert!(end.err.contains(undone), "{end:?}");
}
/// The same with this as standard input.
fn given(desk: &Desk, words: &[&str], input: &str) -> End {
    let mut ob = desk.ob(words);
    ob.stdin(std::process::Stdio::piped());
    ob.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut ob = ob.spawn().unwrap();
    ob.stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    End::of(ob.wait_with_output().unwrap())
}
#[track_caller]
fn stores(desk: &Desk, document: &str, source: &str, context: &Value) {
    let end = given(
        desk,
        &["context", "set", document, source, "-"],
        &context.to_string(),
    );
    assert_eq!(end.code, Some(0), "{end:?}");
}
/// Lets this operation send its input as a POST.
fn posts(interface: &mut Value, name: &str) {
    let paths = &mut interface["sources"][name]["data"]["document"]["paths"];
    let path = &mut paths[format!("/{name}")];
    let mut operation = path["get"].take();
    operation["requestBody"] = json!({"content": {"application/json": {"schema": {}}}});
    *path = json!({"post": operation});
    interface["bindings"][format!("{name}.http")]["data"]["method"] = json!("post");
}
/// The graph `all`, which calls these after each other.
fn with_graph(mut interface: Value, first: &str, second: &str) -> Value {
    interface["operations"]["all"] = json!({});
    interface["sources"]["graphs"] = json!({"kind": "local.operation-graph.r1"});
    interface["bindings"]["all.graph"] = json!({"operation": "all", "source": "graphs", "data": {
        "nodes": {"a": {"operation": first}, "b": {"operation": second}},
        "edges": [["$input", "a"], ["a", "b"], ["b", "$output"]]
    }});
    interface
}

/// The server that the context chooses is judged, and not the one that the document
/// has by default.
#[test]
fn the_server_that_context_chooses_is_the_one_that_is_judged() {
    let (desk, giver, other) = (Desk::new(), Place::new(), Place::new());
    let variables =
        |host: &str, port: u16| json!({"h": {"default": host}, "p": {"default": port.to_string()}});
    let mut all = interface(&[
        ("list", "http://{h}:{p}"),
        ("far", "http://{h}:{p}"),
        ("make", ""),
    ]);
    let server = |all: &mut Value, name: &str, server| {
        all["sources"][name]["data"]["document"]["servers"][0] = server;
    };
    let here = json!({"url": "http://{h}:{p}", "variables": variables("127.0.0.1", other.port)});
    server(&mut all, "list", here);
    let far = variables("api.example.invalid", other.port);
    server(
        &mut all,
        "far",
        json!({"url": "http://{h}:{p}", "variables": far}),
    );
    server(&mut all, "make", json!({"url": giver.origin()}));
    posts(&mut all, "make");
    let address = giver.hands_out(&with_graph(all, "make", "far"));
    let calls = |name: &str, context: Value, more: &[&str]| {
        let context = context.to_string();
        desk.write("context.json", &context);
        let words = ["invoke", &address, name, "--context", "@context.json"];
        let end = desk.run(&[&words[..], more].concat());
        assert_eq!(giver.seen()[0], "/obi.json");
        end
    };
    let chosen = |variables: Value| json!({"server": {"variables": variables}});
    // Its default is barred, and the server that is called is the giver.
    let own = chosen(json!({"p": giver.port.to_string()}));
    let end = calls("list", own, &[]);
    assert_eq!((end.code, &*end.out), (Some(0), ANSWER), "{end:?}");
    let end = calls("list", chosen(json!({"h": "api.example.invalid"})), &[]);
    assert_ne!(end.code, Some(0));
    assert!(!end.err.contains(RULE), "{end:?}");
    let named =
        json!({"server": {"url": "http://{h}:{p}", "variables": {"p": giver.port.to_string()}}});
    let end = calls("list", named, &[]);
    assert_eq!((end.code, &*end.out), (Some(0), ANSWER), "{end:?}");
    // And the other way.
    let sends = format!(
        "its context sends the call to {}, an address that",
        other.origin()
    );
    let named =
        |variables: Value| json!({"server": {"url": "http://{h}:{p}", "variables": variables}});
    for context in [
        chosen(json!({"h": "127.0.0.1"})),
        named(json!({"h": "127.0.0.1"})),
        named(json!({"h": "127.0.0.1", "p": other.port.to_string()})),
        json!({"server": {"baseUrl": other.origin()}}),
    ] {
        for more in [&[][..], &["--preflight"]] {
            refuses(&calls("far", context.clone(), more), &address, &sends);
        }
    }
    // A step uses what is stored for its source, and none runs before all are judged.
    stores(&desk, &address, "far", &chosen(json!({"h": "127.0.0.1"})));
    giver.seen();
    for more in [&[][..], &["--preflight"]] {
        let call = ["invoke", &address, "all", "--input", "{}"];
        let end = desk.run(&[&call[..], more].concat());
        assert_eq!(end.code, Some(3), "{end:?}");
        assert!(end.err.contains(&sends), "{end:?}");
        assert!(!end.err.contains("may have taken effect"), "{end:?}");
        assert_eq!(giver.seen(), ["/obi.json"], "{end:?}");
    }
    assert_eq!(other.seen(), [""; 0]);
}

/// The file has no context, so a call of it would go to the server in the document.
#[test]
fn the_way_out_says_that_stored_context_does_not_go_with_the_file() {
    let (desk, real, mock) = (Desk::new(), Place::new(), Place::new());
    let address = real.hands_out(&interface(&[("list", &real.origin())]));
    let context = json!({"server": {"baseUrl": mock.origin()}});
    stores(&desk, &address, "list", &context);
    let end = desk.run(&["invoke", &address, "list"]);
    let sends = format!(
        "its context sends the call to {}, an address that",
        mock.origin()
    );
    refuses(&end, &address, &sends);
    let first = "Store it for the file first, with ob context set <file> list -";
    assert!(end.err.contains(first), "{end:?}");
    // What it says is so, in that order.
    desk.done(&["get", &address, "mine.obi.json"]);
    real.seen();
    stores(&desk, "mine.obi.json", "list", &context);
    desk.done(&["invoke", "mine.obi.json", "list"]);
    assert_eq!((real.seen(), mock.seen()), (vec![], vec!["/list".into()]));
    // One that the call gives is needed again, and the hint says that instead.
    desk.write("mock.json", &context.to_string());
    let given = ["--context", "@mock.json"];
    let end = desk.run(&[&["invoke", &address, "list"][..], &given].concat());
    refuses(&end, &address, &sends);
    assert!(end.err.contains("the same --context"), "{end:?}");
    assert!(!end.err.contains("ob context set"), "{end:?}");
    desk.done(&["get", &address, "other.obi.json"]);
    real.seen();
    desk.done(&[&["invoke", "other.obi.json", "list"][..], &given].concat());
    assert_eq!((real.seen(), mock.seen()), (vec![], vec!["/list".into()]));
    // Without any context there is nothing to say of it.
    desk.done(&["context", "remove", &address, "list"]);
    real.hands_out(&interface(&[]));
    real.holds.lock().unwrap().clear();
    let address = real.hands_out(&interface(&[("list", &mock.origin())]));
    let end = desk.run(&["invoke", &address, "list"]);
    refuses(&end, &address, "the call goes to ");
    assert!(!end.err.contains("ob context set"), "{end:?}");
}

#[test]
fn a_post_that_was_redirected_is_not_to_be_repeated_unseen() {
    let (desk, giver, other) = (Desk::new(), Place::new(), Place::new());
    let mut all = interface(&[("make", &giver.origin())]);
    posts(&mut all, "make");
    let address = giver.hands_out(&all);
    giver.holds("/make", Holds::Again(format!("{}/make", other.origin())));
    let end = desk.run(&["invoke", &address, "make", "--input", r#"{"body":{}}"#]);
    assert_ne!(end.code, Some(0), "{end:?}");
    assert_eq!(giver.seen(), ["/obi.json", "/make"], "{end:?}");
    assert_eq!(other.seen(), [""; 0]);
    assert!(
        end.err.contains("the call may have taken effect"),
        "{end:?}"
    );
    let check = "hint: check the result of the earlier request before you invoke again\n";
    let at = |part: &str| {
        end.err
            .find(part)
            .unwrap_or_else(|| panic!("{part}: {end:?}"))
    };
    assert!(
        at(check) < at(&format!("hint: ob get {address} saves ")),
        "{end:?}"
    );
    assert!(!end.err.contains("was not sent"), "{end:?}");
}

/// For a service that a person develops, a pipe reads the JSON anew for each call.
#[test]
fn a_pipe_from_an_address_is_the_way_for_a_service_of_ones_own() {
    let (desk, giver, other) = (Desk::new(), Place::new(), Place::new());
    giver.hands_out(&with_note(
        interface(&[("list", &other.origin())]),
        tool(&desk),
    ));
    let shown = desk.run(&["show", &giver.origin(), "-F", "json"]);
    assert_eq!(shown.code, Some(0), "{shown:?}");
    let end = given(&desk, &["invoke", "-", "list"], &shown.out);
    assert_eq!((end.code, &*end.out), (Some(0), ANSWER), "{end:?}");
    assert_eq!(other.seen(), ["/list"]);
    let end = given(&desk, &["invoke", "-", "note"], &shown.out);
    assert_eq!(end.code, Some(0), "{end:?}");
    assert_eq!(desk.log(), ["ran"]);
    // What ob writes beside the JSON, and its help, say both.
    let says = "and for JSON from a pipe, ob does start such programs and make such calls";
    assert!(shown.err.contains(says), "{shown:?}");
    let help = desk.done(&["help", "programs"]).replace('\n', " ");
    for part in [
        "starts its programs and makes its calls to this computer and your network",
        "Never do this with an address that somebody else can change",
    ] {
        assert!(help.contains(part), "{part}");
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
    // A command to copy names a shortcut and not its address, which can hold a secret.
    let word = "tasks".to_owned();
    for (words, address) in [
        (&["invoke", &address, "list"][..], &address),
        (&["invoke", &address, "list", "--yes"], &address),
        (&["invoke", &address, "list", "--preflight"], &address),
        (&[&address, "list"], &address),
        (&["tasks", "list"], &word),
        (&["invoke", "tasks", "list"], &word),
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

/// A name that leads inside: that of this computer, as on macOS, or one that the hosts
/// file has.
fn name_that_leads_inside() -> Option<String> {
    let own = std::process::Command::new("hostname").output().ok()?;
    let own = String::from_utf8(own.stdout).unwrap().trim().to_owned();
    if own != "localhost" && leads_to(&own, |ip| ip.is_loopback()) {
        return Some(own.to_ascii_lowercase());
    }
    let mut others = ["broadcasthost", "ip6-allnodes"].into_iter();
    let found = others.find(|name| {
        leads_to(name, |ip| match ip {
            IpAddr::V4(ip) => ip.is_broadcast(),
            IpAddr::V6(ip) => ip.is_multicast(),
        })
    });
    if found.is_none() {
        eprintln!("not tested: this computer knows no name that leads inside");
    }
    found.map(str::to_owned)
}
fn leads_to(name: &str, there: impl Fn(IpAddr) -> bool) -> bool {
    let mut found = (name, 0).to_socket_addrs().into_iter().flatten();
    found.any(|to| there(to.ip()))
}
/// The document shows nothing of where a name leads: only the connection can tell.
#[test]
fn a_name_that_leads_inside_is_refused_when_ob_connects() {
    let Some(name) = name_that_leads_inside() else {
        return;
    };
    let (desk, giver, other) = (Desk::new(), Place::new(), Place::new());
    let named = format!("http://{name}:{}", other.port);
    let address = giver.hands_out(&interface(&[("list", &named), ("moved", &giver.origin())]));
    giver.holds("/moved", Holds::Moved(format!("{named}/moved")));
    let end = desk.run(&["invoke", &address, "list"]);
    refuses(
        &end,
        &address,
        &format!("the call goes to {named}, an address that"),
    );
    let end = desk.run(&["invoke", &address, "moved"]);
    assert_ne!(end.code, Some(0), "{end:?}");
    assert!(end.err.contains("ob stopped the redirect to"), "{end:?}");
    assert_eq!(other.seen(), [""; 0]);
    // The service listens there only.
    if !leads_to(&name, |ip| ip == Ipv4Addr::LOCALHOST) {
        return;
    }
    desk.done(&["get", &address, "mine.obi.json"]);
    for name in ["list", "moved"] {
        assert_eq!(desk.done(&["invoke", "mine.obi.json", name]), ANSWER);
    }
    assert_eq!(other.seen(), ["/list", "/moved"]);
}

/// ob looks up the names that it knows before the first step. Where a redirect leads shows
/// later. Then a part of the call has acted already, and ob does not say otherwise.
#[test]
fn a_name_that_leads_inside_stops_a_graph_before_its_first_step() {
    let Some(name) = name_that_leads_inside() else {
        return;
    };
    let (desk, giver, other) = (Desk::new(), Place::new(), Place::new());
    let named = format!("http://{name}:{}", other.port);
    let mut all = interface(&[
        ("make", &giver.origin()),
        ("moved", &giver.origin()),
        ("list", &named),
    ]);
    posts(&mut all, "make");
    posts(&mut all, "moved");
    let address = giver.hands_out(&with_graph(all.clone(), "make", "list"));
    // Another body would need a yes at a terminal first.
    giver.holds("/moved", Holds::Moved(format!("{named}/moved")));
    let input = ["--input", r#"{"body":{}}"#];
    for more in [&[][..], &["--preflight"]] {
        let end = desk.run(&[&["invoke", &address, "all"][..], &input, more].concat());
        assert_eq!(end.code, Some(3), "{end:?}");
        assert_eq!(giver.seen(), ["/obi.json"], "{end:?}");
        for part in [
            &format!("the call goes to {named}, an address that"),
            "This request was not sent",
            &format!("ob get {address} saves "),
            "What is stored in context for the address does not go with it",
        ] {
            assert!(end.err.contains(part), "{part}: {end:?}");
        }
    }
    let address = giver.hands_out(&with_graph(all, "make", "moved"));
    let end = desk.run(&[&["invoke", &address, "all"][..], &input].concat());
    assert_ne!(end.code, Some(0), "{end:?}");
    assert_eq!(giver.seen(), ["/obi.json", "/make", "/moved"], "{end:?}");
    for part in [
        "the call may have taken effect",
        &format!("ob get {address} saves "),
    ] {
        assert!(end.err.contains(part), "{part}: {end:?}");
    }
    assert!(!end.err.contains("Nothing was"), "{end:?}");
    let end = desk.run(&[&["invoke", &address, "moved"][..], &input].concat());
    assert_ne!(end.code, Some(0), "{end:?}");
    assert_eq!(giver.seen(), ["/obi.json", "/moved"], "{end:?}");
    let at = |part: &str| {
        let at = end.err.find(part);
        at.unwrap_or_else(|| panic!("{part}: {end:?}"))
    };
    let check = "hint: check the result of the earlier request before you invoke again\n";
    assert!(at(check) < at("hint: ob get "), "{end:?}");
    assert!(
        end.err.contains("the call may have taken effect"),
        "{end:?}"
    );
    assert_eq!(other.seen(), [""; 0]);
}

/// A tool that notes that it ran.
fn tool(desk: &Desk) -> Value {
    desk.script(
        "noter",
        "#!/bin/sh\necho ran >> \"$(dirname \"$0\")/log\"\necho '\"noted\"'\n",
    );
    json!({"kind": "local.usage-7.7.r2", "data": {"document": "bin \"noter\"\ncmd \"note\" { }\n"}})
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

/// Such a call goes nowhere, so the rule has nothing to refuse, also not in a graph.
#[test]
fn a_fixed_answer_comes_from_an_address() {
    let (desk, giver) = (Desk::new(), Place::new());
    let mut all = interface(&[]);
    all["operations"] = json!({"hours": {}, "all": {}});
    all["sources"] =
        json!({"fixed": {"kind": LITERAL_KIND}, "graphs": {"kind": "local.operation-graph.r1"}});
    all["bindings"] = json!({
        "hours.fixed": {"operation": "hours", "source": "fixed", "data": "9:00"},
        "all.graph": {"operation": "all", "source": "graphs", "data": {
            "nodes": {"a": {"operation": "hours"}}, "edges": [["$input", "a"], ["a", "$output"]]
        }}
    });
    let address = giver.hands_out(&all);
    for name in ["hours", "all"] {
        assert_eq!(desk.done(&["invoke", &address, name]), "\"9:00\"\n");
        desk.done(&["invoke", &address, name, "--preflight"]);
        assert_eq!(giver.seen(), ["/obi.json", "/obi.json"]);
    }
    // Neither uses what is stored for it, so a changed one is no reason to ask about that.
    desk.write("key.json", r#"{"key":"k-1"}"#);
    for source in ["fixed", "graphs"] {
        desk.done(&["context", "set", &address, source, "@key.json"]);
    }
    all["bindings"]["hours.fixed"]["data"] = json!("10:00");
    all["bindings"]["all.graph"]["data"] = json!({"nodes": {"b": {"operation": "hours"}}, "edges": [["$input", "b"], ["b", "$output"]]});
    giver.holds.lock().unwrap().clear();
    giver.hands_out(&all);
    assert_eq!(desk.done(&["invoke", &address, "hours"]), "\"10:00\"\n");
    let end = desk.run(&["invoke", &address, "all"]);
    assert_eq!(end.code, Some(3), "{end:?}");
    assert!(end.err.contains("a graph takes no context"), "{end:?}");
    assert!(!end.err.contains("the sign-in"), "{end:?}");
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
            "nodes": {"a": {"operation": "first"}, "b": {"operation": last}},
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
