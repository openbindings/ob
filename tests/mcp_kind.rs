//! MCP servers at an address and as programs, called and pulled from with `ob` as a person
//! runs it. Each server here is a small one of its own on this computer, keeps what it gets,
//! and answers as the two revisions of MCP say. What a message means is tested where the
//! kind is.
#![cfg(unix)]
use openbindings_cli::kinds::MCP_KIND;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    thread,
    time::{Duration, Instant},
};

#[path = "support/desk.rs"]
#[allow(dead_code, reason = "tests/graph.rs needs more of it")]
mod desk;
use desk::{Desk, End};

const LEGACY: &str = "2025-11-25";
const MODERN: &str = "2026-07-28";
const SESSION: &str = "made-up-session";
/// The method of a request by which a test asks a server whether it has read all others.
const LAST: &str = "LAST";

/// What a server got.
#[derive(Clone, Debug)]
struct Seen {
    verb: String,
    target: String,
    /// The header, in small letters.
    head: String,
    body: Value,
}
impl Seen {
    /// The method of MCP, or that of HTTP where the request has no message.
    fn name(&self) -> &str {
        self.body["method"].as_str().unwrap_or(&self.verb)
    }
}

/// What a server does otherwise than answer at once.
#[derive(Default)]
struct Ways {
    /// Leads each POST to `/mcp` on to this address.
    moved: Option<String>,
    /// Takes a request with this name, and never answers it.
    mute: Option<&'static str>,
    /// Begins a stream in answer to a request with this name, and never answers it.
    streams: Option<(&'static str, Stream)>,
    /// Refuses a request with this name, by this status and this challenge.
    refuses: Option<(&'static str, &'static str, &'static str)>,
    /// Says this on the stream for what belongs to no request.
    strays: Option<&'static str>,
    /// An interface that it hands out at `/obi.json`.
    hands_out: Option<Value>,
}
/// What comes on a stream that brings no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stream {
    Nothing,
    /// Notifications, and comments between them.
    Always,
}
struct Server {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    /// The connections whose request is not noted yet.
    unread: Arc<AtomicUsize>,
    ways: Arc<Mutex<Ways>>,
    /// Whether the tool `work` may give its handle now.
    goes_on: Arc<AtomicBool>,
}
impl Server {
    fn new(ways: Ways) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Self {
            port: listener.local_addr().unwrap().port(),
            seen: Arc::default(),
            unread: Arc::default(),
            ways: Arc::new(Mutex::new(ways)),
            goes_on: Arc::default(),
        };
        let its = Arc::new((
            server.seen.clone(),
            server.ways.clone(),
            server.goes_on.clone(),
            server.unread.clone(),
        ));
        thread::spawn(move || {
            for stream in listener.incoming() {
                let its = its.clone();
                its.3.fetch_add(1, SeqCst);
                thread::spawn(move || {
                    let mut stream = stream.unwrap();
                    let got = read(&mut stream);
                    let is_last = got.as_ref().is_some_and(|got| got.verb == LAST);
                    its.0
                        .lock()
                        .unwrap()
                        .extend(got.clone().filter(|_| !is_last));
                    its.3.fetch_sub(1, SeqCst);
                    if is_last {
                        until("a request", || its.3.load(SeqCst) == 0);
                        return say(&mut stream, "200 OK", "", "");
                    }
                    // A client can leave at any time.
                    if let Some(got) = got {
                        answer(stream, &got, &its.1, &its.2);
                    }
                });
            }
        });
        server
    }
    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    fn url(&self) -> String {
        format!("{}/mcp", self.origin())
    }
    /// What came since the last look. It is for a time at which no ob runs: one more connection
    /// is taken after all of ob's, and answered once those are read.
    fn seen(&self) -> Vec<Seen> {
        let mut last = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let limit = Some(Duration::from_secs(20));
        last.set_read_timeout(limit).unwrap();
        write!(last, "{LAST} / HTTP/1.1\r\n\r\n").unwrap();
        assert_ne!(last.read(&mut [0]).unwrap(), 0);
        std::mem::take(&mut self.seen.lock().unwrap())
    }
    /// How often a request with this name came since the last look.
    fn count(&self, name: &str) -> usize {
        self.seen()
            .iter()
            .filter(|seen| seen.name() == name)
            .count()
    }
    #[track_caller]
    fn saw_nothing(&self) {
        let seen = self.seen();
        assert!(seen.is_empty(), "{seen:?}");
    }
}

fn say(stream: &mut TcpStream, status: &str, fields: &str, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\n{fields}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
}
/// Nothing where the client leaves before the end of its request.
fn read(stream: &mut TcpStream) -> Option<Seen> {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).ok()?;
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap();
    let mut line = head.split(' ');
    let [verb, target] = [(); 2].map(|()| line.next().unwrap().to_owned());
    let head = head.to_ascii_lowercase();
    let length = head.split("content-length: ").nth(1);
    let length = length.and_then(|it| it.lines().next()?.parse().ok());
    let mut body = vec![0; length.unwrap_or(0)];
    stream.read_exact(&mut body).ok()?;
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    Some(Seen {
        verb,
        target,
        head,
        body,
    })
}
fn answer(mut stream: TcpStream, got: &Seen, ways: &Mutex<Ways>, goes_on: &AtomicBool) {
    let (mut byte, target) = ([0], &got.target);
    let (moved, mute, streams, refuses, strays, hands_out) = {
        let ways = ways.lock().unwrap();
        (
            ways.moved.clone(),
            ways.mute,
            ways.streams,
            ways.refuses,
            ways.strays,
            ways.hands_out.clone(),
        )
    };
    const JSON: &str = "content-type: application/json\r\n";
    if mute == Some(got.name()) {
        // Until the other side leaves.
        let _ = stream.read(&mut byte);
        return;
    }
    if let Some((_, stream_of)) = streams.filter(|(name, _)| *name == got.name()) {
        let begun = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n: begun\n\n";
        let _ = stream.write_all(begun.as_bytes());
        let notice = json!({"jsonrpc": "2.0", "method": "notifications/message",
            "params": {"level": "info", "data": "still at it"}});
        // Until the other side leaves.
        if stream_of == Stream::Nothing {
            let _ = stream.read(&mut byte);
            return;
        }
        while write!(stream, "data: {notice}\n\n: more\n\n").is_ok() {
            thread::sleep(Duration::from_millis(200));
        }
        return;
    }
    if let Some((_, status, challenge)) = refuses.filter(|(name, ..)| *name == got.name()) {
        let field = format!("www-authenticate: {challenge}\r\n");
        return say(&mut stream, status, &field, "");
    }
    match &*got.verb {
        "GET" if target.ends_with("/obi.json") => {
            return say(
                &mut stream,
                "200 OK",
                JSON,
                &hands_out.unwrap_or_default().to_string(),
            );
        }
        "GET" => {
            let Some(stray) = strays else {
                return say(&mut stream, "405 Method Not Allowed", "", "");
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\ndata: {stray}\n\n"
            );
            goes_on.store(true, SeqCst);
            let _ = stream.read(&mut byte);
            return;
        }
        "DELETE" => return say(&mut stream, "200 OK", "", ""),
        _ => {}
    }
    if let Some(to) = moved.filter(|_| target.ends_with("/mcp")) {
        let to = format!("location: {to}\r\n");
        return say(&mut stream, "307 Temporary Redirect", &to, "");
    }
    let is_modern = got
        .head
        .contains(&format!("mcp-protocol-version: {MODERN}"));
    let Some(id) = got.body.get("id") else {
        return say(&mut stream, "202 Accepted", "", "");
    };
    let arguments = &got.body["params"]["arguments"];
    let tool = got.body["params"]["name"].as_str();
    let object = json!({"type": "object"});
    let mut result = match got.name() {
        "server/discover" if is_modern => json!({
            "supportedVersions": [MODERN], "capabilities": {"tools": {}},
            "serverInfo": {"name": "small", "version": "1"}
        }),
        "initialize" => json!({
            "protocolVersion": LEGACY, "serverInfo": {"name": "small", "version": "1"},
            "capabilities": {"tools": {}, "tasks": {"requests": {"tools": {"call": {}}}}}
        }),
        "tools/list" => json!({"tools": [
            {"name": "echo", "description": "Says it again", "inputSchema": object, "outputSchema": object},
            {"name": "work", "inputSchema": object, "execution": {"taskSupport": "optional"}}
        ]}),
        "tools/call" if tool == Some("fails") => json!({
            "isError": true, "content": [{"type": "text", "text": arguments["title"]}]
        }),
        "tools/call" if tool == Some("work") => {
            let token = &got.body["params"]["_meta"]["progressToken"];
            let progress = json!({"jsonrpc": "2.0", "method": "notifications/progress",
                "params": {"progressToken": token, "progress": 1, "message": "begun"}});
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\ndata: {progress}\n\n"
            );
            while !goes_on.load(SeqCst) {
                thread::sleep(Duration::from_millis(5));
            }
            let at = "2026-12-29T00:00:00Z";
            let handle = json!({"jsonrpc": "2.0", "id": id, "result": {"task": {
                "taskId": "t-1", "status": "working", "createdAt": at, "lastUpdatedAt": at, "ttl": 60000
            }}});
            let _ = write!(stream, "data: {handle}\n\n");
            return;
        }
        "tools/call" => {
            // What was said on the other stream comes first.
            while strays.is_some() && !goes_on.load(SeqCst) {
                thread::sleep(Duration::from_millis(5));
            }
            if strays.is_some() {
                thread::sleep(Duration::from_millis(500));
            }
            let mut result = json!({"content": [{"type": "text", "text": arguments.to_string()}]});
            if arguments.is_object() {
                result["structuredContent"] = arguments.clone();
            }
            result
        }
        _ => {
            let error = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "unknown"}});
            return say(&mut stream, "400 Bad Request", JSON, &error.to_string());
        }
    };
    if is_modern {
        result["resultType"] = "complete".into();
    }
    let session = match got.name() {
        "initialize" => format!("{JSON}mcp-session-id: {SESSION}\r\n"),
        _ => JSON.into(),
    };
    let done = json!({"jsonrpc": "2.0", "id": id, "result": result});
    say(&mut stream, "200 OK", &session, &done.to_string());
}

/// An interface with these operations, each with its binding's data, at this address.
fn interface(url: &str, revision: &str, operations: &[(&str, Value)]) -> Value {
    let source = json!({"server": {"url": url}, "revisions": [revision]});
    with_source(source, operations)
}
fn with_source(source: Value, operations: &[(&str, Value)]) -> Value {
    let mut all = json!({"openbindings": "0.2.0", "operations": {}, "bindings": {},
        "sources": {"notes": {"kind": MCP_KIND, "data": source}}});
    for (name, data) in operations {
        all["operations"][name] = json!({});
        all["bindings"][format!("{name}.notes")] =
            json!({"operation": name, "source": "notes", "data": data});
    }
    all
}
fn echo() -> Value {
    json!({"tool": "echo", "input": "arguments", "output": "structured"})
}
/// Its answer is the handle of a task, and progress before it is an output as well.
fn work() -> Value {
    json!({
        "request": "tools/call", "params": {"name": "work"}, "input": {"to": "/arguments"},
        "output": {"from": "/task/taskId"}, "task": {"as": "handle"},
        "emit": [{"notification": "notifications/progress", "from": "/params/message"}]
    })
}
const FILE: &str = "mine.obi.json";
const INPUT: [&str; 2] = ["--input", r#"{"title":"Plan"}"#];
fn calls<'a>(document: &'a str, operation: &'a str) -> [&'a str; 5] {
    ["invoke", document, operation, INPUT[0], INPUT[1]]
}
/// Whether the call gave back what it was given.
#[track_caller]
fn echoes(end: &End) {
    assert_eq!(end.code, Some(0), "{end:?}");
    let value: Value = serde_json::from_str(&end.out).unwrap();
    assert_eq!(value, json!({"title": "Plan"}), "{end:?}");
}
#[track_caller]
fn says(end: &End, parts: &[&str]) {
    for part in parts {
        assert!(end.err.contains(part), "{part}: {end:?}");
    }
}
fn starts(mut ob: Command) -> Child {
    ob.stdout(Stdio::piped()).stderr(Stdio::piped());
    ob.spawn().unwrap()
}
fn starts_with_input(ob: &mut Command) -> Child {
    ob.stdin(Stdio::piped()).stdout(Stdio::piped());
    ob.stderr(Stdio::piped()).spawn().unwrap()
}
#[track_caller]
fn until(what: &str, is_so: impl Fn() -> bool) {
    let began = Instant::now();
    while !is_so() {
        assert!(began.elapsed() < Duration::from_secs(20), "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}
#[track_caller]
fn presses_ctrl_c(ob: &Child) {
    let pressed = Command::new("/bin/kill")
        .args(["-INT", &ob.id().to_string()])
        .status();
    assert!(pressed.unwrap().success());
}
impl Server {
    #[track_caller]
    fn awaits(&self, name: &str) {
        let came = || self.seen.lock().unwrap().iter().any(|it| it.name() == name);
        until(name, came);
    }
}

/// Under both revisions a call reaches the tool, once, and a server reads who asks: ob, and
/// not the library that it uses. ob ends the session that a server of 2025-11-25 gave it.
#[test]
fn a_call_goes_over_http_and_the_server_reads_that_ob_asks() {
    let who = json!({"name": "ob", "version": env!("CARGO_PKG_VERSION")});
    for revision in [LEGACY, MODERN] {
        let (desk, server) = (Desk::new(), Server::new(Ways::default()));
        let document = interface(&server.url(), revision, &[("say", echo())]);
        desk.write(FILE, &document.to_string());
        // A look sends nothing.
        desk.done(&[&calls(FILE, "say")[..], &["--preflight"]].concat());
        server.saw_nothing();
        echoes(&desk.run(&calls(FILE, "say")));
        let seen = server.seen();
        let named = |name: &'static str| seen.iter().filter(move |seen| seen.name() == name);
        let call = named("tools/call").collect::<Vec<_>>();
        assert_eq!(call.len(), 1, "{seen:?}");
        assert_eq!(call[0].body["params"]["name"], "echo");
        assert_eq!(
            call[0].body["params"]["arguments"],
            json!({"title": "Plan"})
        );
        if revision == LEGACY {
            let opened = named("initialize").collect::<Vec<_>>();
            assert_eq!(opened.len(), 1, "{seen:?}");
            assert_eq!(opened[0].body["params"]["clientInfo"], who);
            let ended = named("DELETE").collect::<Vec<_>>();
            assert_eq!(ended.len(), 1, "{seen:?}");
            assert!(ended[0].head.contains(SESSION), "{seen:?}");
        } else {
            let posts = seen.iter().filter(|seen| seen.verb == "POST");
            let told = posts
                .map(|seen| &seen.body["params"]["_meta"]["io.modelcontextprotocol/clientInfo"]);
            let told: Vec<_> = told.collect();
            assert!(
                told.len() > 1 && told.iter().all(|told| **told == who),
                "{seen:?}"
            );
            assert_eq!(named("DELETE").count(), 0, "{seen:?}");
        }
    }
}

/// From the address alone ob makes an interface whose operations it can call. It asks no
/// question, since nothing runs on this computer.
#[test]
fn a_source_with_an_address_is_added_and_pulled() {
    for revision in [LEGACY, MODERN] {
        let (desk, server) = (Desk::new(), Server::new(Ways::default()));
        desk.write(FILE, r#"{"openbindings":"0.2.0","operations":{}}"#);
        let source = json!({"server": {"url": server.url()}, "revisions": [revision]});
        let source = source.to_string();
        desk.done(&[
            "source", "add", FILE, "notes", "--kind", MCP_KIND, "--data", &source,
        ]);
        server.saw_nothing();
        desk.done(&["source", "pull", FILE, "notes"]);
        assert_eq!(server.count("tools/list"), 1);
        let pulled: Value = serde_json::from_str(&desk.read(FILE)).unwrap();
        assert_eq!(pulled["operations"]["echo"]["description"], "Says it again");
        desk.done(&["validate", FILE, "--kinds"]);
        echoes(&desk.run(&calls(FILE, "echo")));
        assert_eq!(server.count("tools/call"), 1);
    }
}

/// The end of a pull that gives up. One that goes on has no end of its own.
#[track_caller]
fn ends_after_thirty_seconds(began: Instant, mut ob: Child) -> End {
    // Long enough for a slow computer, and shorter than two of these limits.
    while ob.try_wait().unwrap().is_none() && began.elapsed() < Duration::from_secs(55) {
        thread::sleep(Duration::from_millis(20));
    }
    let _ = ob.kill();
    let end = End::of(ob.wait_with_output().unwrap());
    assert!(began.elapsed() >= Duration::from_secs(30), "{end:?}");
    assert!(!matches!(end.code, None | Some(0)), "{end:?}");
    end
}
/// Pulls at the same time from servers that each begin a stream in answer to one question.
#[track_caller]
fn gives_up_after_thirty_seconds(what_comes: Stream) {
    let asked = [
        (LEGACY, "initialize"),
        (LEGACY, "tools/list"),
        (MODERN, "server/discover"),
        (MODERN, "tools/list"),
    ];
    let began = Instant::now();
    let pulls = asked.map(|(revision, question)| {
        let (desk, server) = (
            Desk::new(),
            Server::new(Ways {
                streams: Some((question, what_comes)),
                ..Ways::default()
            }),
        );
        let document = interface(&server.url(), revision, &[]).to_string();
        desk.write(FILE, &document);
        let ob = starts(desk.ob(&["source", "pull", FILE, "notes"]));
        (desk, server, document, question, ob)
    });
    for (desk, server, document, question, ob) in pulls {
        let end = ends_after_thirty_seconds(began, ob);
        let said = format!(
            "\"{}\" did not answer \"{question}\" within 30 seconds, ob's limit on each answer in a pull",
            server.url()
        );
        says(&end, &[&said]);
        assert_eq!(server.count(question), 1);
        assert_eq!(desk.read(FILE), document);
    }
}

/// The answer has begun then, so a limit on its head has done its part.
#[test]
#[ignore = "waits 30 seconds"]
fn a_pull_gives_up_where_a_server_begins_a_stream_and_says_nothing() {
    gives_up_after_thirty_seconds(Stream::Nothing);
}

#[test]
#[ignore = "waits 30 seconds"]
fn what_a_server_keeps_saying_gives_a_pull_no_more_time() {
    gives_up_after_thirty_seconds(Stream::Always);
}

/// An interface from an address leads to nothing on this computer, but for the host and
/// port that handed it out. The same interface in a file does.
#[test]
fn an_interface_from_an_address_reaches_no_server_here() {
    let (desk, giver, other) = (
        Desk::new(),
        Server::new(Ways::default()),
        Server::new(Ways::default()),
    );
    let address = format!("{}/obi.json", giver.origin());
    let hands_out = |url: &str| {
        let document = interface(url, LEGACY, &[("say", echo())]);
        giver.ways.lock().unwrap().hands_out = Some(document);
    };
    hands_out(&other.url());
    for more in [&[][..], &["--preflight"]] {
        let end = desk.run(&[&calls(&address, "say")[..], more].concat());
        assert_eq!((end.code, &*end.out), (Some(3), ""), "{end:?}");
        let goes = format!("the call goes to {}, an address", other.origin());
        says(
            &end,
            &[
                &goes,
                "This request was not sent",
                &format!("ob get {address} saves "),
            ],
        );
        other.saw_nothing();
    }
    desk.done(&["get", &address, FILE]);
    echoes(&desk.run(&calls(FILE, "say")));
    assert_eq!(other.count("tools/call"), 1);

    hands_out(&giver.url());
    echoes(&desk.run(&calls(&address, "say")));
    assert_eq!(giver.count("tools/call"), 1);
}

/// Nobody can be asked about the other origin in the middle of a call. So ob names it, and
/// not what stands behind it, which can be secret.
#[test]
fn a_redirect_to_another_origin_is_not_followed_and_ob_names_that_origin() {
    let (desk, other) = (Desk::new(), Server::new(Ways::default()));
    let first = Server::new(Ways {
        moved: Some(format!("{}/secret?token=made-up", other.origin())),
        ..Ways::default()
    });
    let document = interface(&first.url(), LEGACY, &[("say", echo())]);
    desk.write(FILE, &document.to_string());
    let refused = |what: &str| {
        format!(
            "{} redirects {what} to {}, and ob does not follow it there, since nobody has allowed that address. This request was not sent",
            first.origin(),
            other.origin()
        )
    };
    let hint = "to use that server, write its address as the url of the source, in a file of yours";
    let end = desk.run(&calls(FILE, "say"));
    assert_ne!(end.code, Some(0), "{end:?}");
    says(&end, &[&refused("the call"), hint]);
    let pull = desk.run(&["source", "pull", FILE, "notes"]);
    assert_ne!(pull.code, Some(0), "{pull:?}");
    // A pull makes no call, so ob names the question.
    says(&pull, &[&refused("initialize")]);
    for end in [&end, &pull] {
        for secret in ["/secret", "made-up"] {
            assert!(!end.err.contains(secret), "{end:?}");
        }
    }
    other.saw_nothing();

    // For an interface from an address, the rule about addresses is the reason.
    let from = Server::new(Ways::default());
    from.ways.lock().unwrap().hands_out = Some(interface(&from.url(), LEGACY, &[("say", echo())]));
    from.ways.lock().unwrap().moved = Some(other.url());
    let end = desk.run(&calls(&format!("{}/obi.json", from.origin()), "say"));
    assert_ne!(end.code, Some(0), "{end:?}");
    let barred = "does not follow it there, because for an interface read from an address, it calls nothing on this computer";
    says(&end, &[barred, "This request was not sent"]);
    other.saw_nothing();

    // Within the first origin it goes on, and the other one can be called.
    first.seen();
    first.ways.lock().unwrap().moved = Some("/elsewhere".into());
    echoes(&desk.run(&calls(FILE, "say")));
    let seen = first.seen();
    let at_the_end = |seen: &&Seen| seen.name() == "tools/call" && seen.target == "/elsewhere";
    assert_eq!(seen.iter().filter(at_the_end).count(), 1, "{seen:?}");
    let direct = interface(&other.url(), LEGACY, &[("say", echo())]);
    desk.write(FILE, &direct.to_string());
    echoes(&desk.run(&calls(FILE, "say")));
    assert_eq!(other.count("tools/call"), 1);
}

/// Nobody but the kind says which methods there are. A name that only looks like one of
/// them is described as it stands, and no call of it goes out. ob says which one it is.
#[test]
fn a_method_that_the_kind_does_not_know_is_never_taken_for_another() {
    let (desk, server) = (Desk::new(), Server::new(Ways::default()));
    let call = |method: &str| {
        let data = json!({"request": method, "params": {"name": "echo"},
            "input": {"to": "/arguments"}, "output": {"from": "/structuredContent"}});
        let document = interface(&server.url(), LEGACY, &[("say", data)]);
        desk.write(FILE, &document.to_string());
        desk.done(&["show", FILE]);
        desk.run(&calls(FILE, "say"))
    };
    for method in [
        "acme/tools/call",
        "Tools/call",
        "tools/call ",
        "tools/callx",
        "notifications/archive",
        "notifications/cancelled/history",
    ] {
        let end = call(method);
        // The operation has no binding that ob can call, as with every other kind.
        assert_eq!((end.code, &*end.out), (Some(2), ""), "{method}: {end:?}");
        let why = format!("this ob does not know the method \"{method}\"");
        says(&end, &["(ERR_BINDING_NOT_FOUND)", &why]);
        server.saw_nothing();
    }
    echoes(&call("tools/call"));
    assert_eq!(server.count("tools/call"), 1);
}

/// A server as a program. It writes into `log` its start with its words, each message that
/// it gets by its name, and the end of its input.
const PROGRAM: &str = r#"
import json, os, signal, sys, time
def log(line):
    with open("log", "a") as file:
        file.write(line + "\n")
way = sys.argv[1]
log(f"started {os.getpid()} " + " ".join(sys.argv[1:]))
def goes_on(*_):
    time.sleep(0.5)
    log("goes on")
if way == "stuck":
    signal.signal(signal.SIGTERM, goes_on)
if way == "ends":
    print("no notebook for", os.environ["NOTES_TOKEN"], file=sys.stderr)
    sys.exit(3)
def result(message):
    name, params = message["method"], message.get("params", {})
    server = {"name": "small", "version": "1"}
    if name == "initialize" and way not in ("modern", "sour"):
        log("client " + json.dumps(params["clientInfo"], sort_keys=True))
        return {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}}, "serverInfo": server}
    if name == "server/discover" and way == "modern":
        return {"supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}}, "serverInfo": server}
    if name == "initialize" and way == "sour":
        return -32603
    if name == "tools/list":
        return {"tools": [{"name": "echo", "description": "Says it again",
            "inputSchema": {"type": "object"}, "outputSchema": {"type": "object"}}]}
    if name == "tools/call" and params["name"] == "fails":
        return {"isError": True, "content": [{"type": "text", "text": "the notebook is locked"}]}
    if name == "tools/call":
        log("token " + os.environ.get("NOTES_TOKEN", "none"))
        said = params["arguments"]
        return {"structuredContent": said, "content": [{"type": "text", "text": json.dumps(said)}]}
for line in sys.stdin:
    message = json.loads(line)
    log(message.get("method", "an answer"))
    if message.get("method") == "tools/call":
        log("call " + json.dumps(message["id"]))
    if message.get("method") == "notifications/cancelled":
        log("no more of " + json.dumps(message["params"]["requestId"]))
    if (way, message.get("method")) in [
        ("mute", "tools/call"), ("stuck", "tools/call"), ("stuck", "tools/list"),
        ("deaf", "initialize")]:
        continue
    if way in ("silent", "drones") and message.get("method") == "tools/list":
        notice = {"jsonrpc": "2.0", "method": "notifications/message",
            "params": {"level": "info", "data": "still at it"}}
        while way == "drones":
            print(json.dumps(notice), flush=True)
            time.sleep(0.2)
        continue
    if "id" not in message or "method" not in message:
        continue
    answer = {"jsonrpc": "2.0", "id": message["id"]}
    done = result(message)
    if done in (None, -32603):
        answer["error"] = {"code": done or -32601, "message": "unknown"}
    else:
        if way == "modern":
            done["resultType"] = "complete"
        answer["result"] = done
    print(json.dumps(answer), flush=True)
log("no more input")
if way in ("stays", "stuck"):
    time.sleep(60)
"#;
/// A desk with that program, and the interface that calls it.
fn program(way: &str, more: &Value) -> Desk {
    let desk = Desk::new();
    let path = std::env::var_os("PATH").unwrap();
    let mut python = std::env::split_paths(&path).map(|folder| folder.join("python3"));
    let python = python.find(|file| file.exists()).unwrap();
    desk.script("notes-mcp", &format!("#!{}{PROGRAM}", python.display()));
    let mut source = json!({"server": {"command": "notes-mcp", "args": [way, "a \"b\" c"]}});
    for (name, value) in more.as_object().unwrap() {
        source[name] = value.clone();
    }
    let fails = json!({"tool": "fails", "input": "arguments", "output": "structured"});
    let document = with_source(source, &[("say", echo()), ("fails", fails)]);
    desk.write(FILE, &document.to_string());
    desk
}
/// How often the program has noted this line.
fn noted(desk: &Desk, line: &str) -> usize {
    desk.log().iter().filter(|it| *it == line).count()
}
/// The process of the only start of the program, and the words that it had.
#[track_caller]
fn only_start(desk: &Desk) -> (String, String) {
    let log = desk.log();
    let starts = log.iter().filter_map(|line| line.strip_prefix("started "));
    let starts: Vec<_> = starts.collect();
    let [start] = starts[..] else {
        panic!("{log:?}");
    };
    let (id, words) = start.split_once(' ').unwrap();
    (id.into(), words.into())
}
fn still_runs(id: &str) -> bool {
    let mut look = Command::new("/bin/kill");
    look.args(["-0", id]).stderr(Stdio::null());
    look.status().unwrap().success()
}
const TOKEN: &str = r#"{"token":"made-up-token"}"#;

/// A call starts the program once, with exactly its words, talks to it, and ends it. A look
/// shows what would start and starts nothing.
#[test]
fn a_server_that_is_a_program_is_called_and_ends_with_the_call() {
    let who = concat!(
        r#"client {"name": "ob", "version": ""#,
        env!("CARGO_PKG_VERSION"),
        r#""}"#
    );
    for (way, revisions) in [
        ("usual", json!([LEGACY])),
        ("modern", json!([MODERN])),
        // It does not know the trial of the newer revision, and ob goes on with the older.
        ("usual", json!([MODERN, LEGACY])),
    ] {
        let more = json!({"revisions": revisions, "env": {"NOTES_TOKEN": "token"}});
        let desk = program(way, &more);
        desk.write("context.json", TOKEN);
        let call = [&calls(FILE, "say")[..], &["--context", "@context.json"]].concat();
        let look = desk.run(&[&call[..], &["--preflight"]].concat());
        assert_eq!(look.code, Some(0), "{look:?}");
        let run = &serde_json::from_str::<Value>(&look.out).unwrap()["run"];
        assert_eq!(run["file"], desk.path("notes-mcp").to_str().unwrap());
        assert_eq!(run["words"], json!([way, "a \"b\" c"]));
        assert_eq!(run["environment"], Value::Null);
        assert_eq!(run["addedVariables"], json!(["NOTES_TOKEN"]));
        assert_eq!(run["deliveryReason"], "ob talks to it while it runs");
        assert_eq!(desk.log(), [""; 0]);

        let end = desk.run(&call);
        echoes(&end);
        let (id, words) = only_start(&desk);
        assert_eq!(words, format!("{way} a \"b\" c"));
        for line in ["tools/call", "token made-up-token", "no more input"] {
            assert_eq!(noted(&desk, line), 1, "{line}: {:?}", desk.log());
        }
        assert!(!still_runs(&id));
        assert_eq!(noted(&desk, who), usize::from(way == "usual"));
        for end in [&look, &end] {
            let all = format!("{}{}", end.out, end.err);
            assert!(!all.contains("made-up-token"), "{end:?}");
        }
    }
}

/// Somebody who pulls expects reading, so ob shows the program and needs a yes. For an
/// interface from an address none starts at all.
#[test]
fn a_program_starts_for_a_pull_only_after_a_yes_and_never_from_an_address() {
    let desk = program("usual", &json!({"revisions": [LEGACY]}));
    let before = desk.read(FILE);
    let pull = ["source", "pull", FILE, "notes"];
    let end = desk.run(&pull);
    assert_ne!(end.code, Some(0), "{end:?}");
    says(&end, &["execution was not confirmed"]);
    assert_eq!((desk.log(), desk.read(FILE)), (vec![], before.clone()));

    let end = desk.run(&[&pull[..], &["--yes"]].concat());
    assert_eq!(end.code, Some(0), "{end:?}");
    let file = desk.path("notes-mcp").display().to_string();
    says(&end, &[&file, "and ob talks to it while it runs"]);
    assert!(!still_runs(&only_start(&desk).0));
    assert_eq!(noted(&desk, "tools/list"), 1, "{:?}", desk.log());
    // The tool has a binding already. It gets no second operation, and its own stays as it is.
    let [mut document, pulled] =
        [&before, &desk.read(FILE)].map(|text| serde_json::from_str::<Value>(text).unwrap());
    for member in ["operations", "bindings"] {
        assert_eq!(pulled[member], document[member], "{end:?}");
    }
    // Without that binding, the tool becomes an operation.
    let other = program("usual", &json!({"revisions": [LEGACY]}));
    document["operations"] = json!({});
    document.as_object_mut().unwrap().remove("bindings");
    other.write(FILE, &document.to_string());
    other.done(&[&pull[..], &["--yes"]].concat());
    let pulled: Value = serde_json::from_str(&other.read(FILE)).unwrap();
    assert_eq!(pulled["operations"]["echo"]["description"], "Says it again");

    let giver = Server::new(Ways::default());
    giver.ways.lock().unwrap().hands_out = Some(serde_json::from_str(&before).unwrap());
    let address = format!("{}/obi.json", giver.origin());
    for more in ["--yes", "--preflight"] {
        let end = desk.run(&[&calls(&address, "say")[..], &[more]].concat());
        assert_eq!((end.code, &*end.out), (Some(3), ""), "{end:?}");
        says(&end, &["runs a program on this computer"]);
    }
    only_start(&desk);
}

/// A pull waits for each answer of a program as long as for one over HTTP.
#[test]
#[ignore = "waits 30 seconds"]
fn a_program_has_thirty_seconds_for_each_answer_of_a_pull() {
    let began = Instant::now();
    let pulls = ["silent", "drones"].map(|way| {
        let desk = program(way, &json!({"revisions": [LEGACY]}));
        let ob = starts(desk.ob(&["source", "pull", FILE, "notes", "--yes"]));
        (desk, ob)
    });
    for (desk, ob) in pulls {
        let end = ends_after_thirty_seconds(began, ob);
        let said = "did not answer \"tools/list\" within 30 seconds, ob's limit on each answer";
        says(&end, &["notes-mcp", said]);
        assert_eq!(noted(&desk, "tools/list"), 1, "{:?}", desk.log());
        assert!(!still_runs(&only_start(&desk).0));
    }
}

/// What the program wrote for a person says more than ob can, and what it got from context
/// is hidden in it.
#[test]
fn a_program_that_gives_no_answer_has_the_last_word() {
    let more = json!({"revisions": [LEGACY], "env": {"NOTES_TOKEN": "token"}});
    let desk = program("ends", &more);
    desk.write("context.json", TOKEN);
    let context = ["--context", "@context.json"];
    let pull = ["source", "pull", FILE, "notes", "--yes"];
    for words in [&calls(FILE, "say")[..], &pull] {
        let end = desk.run(&[words, &context].concat());
        assert_ne!(end.code, Some(0), "{end:?}");
        says(
            &end,
            &["gave no answer that ob could read", "no notebook for"],
        );
        let unsent = "the program was started, and the call was not sent to it";
        assert_eq!(end.err.contains(unsent), words[0] == "invoke", "{end:?}");
        assert!(!end.err.contains("made-up-token"), "{end:?}");
    }
}

#[test]
fn a_program_that_is_not_there_is_told_with_what_to_do() {
    let desk = Desk::new();
    let source = json!({"server": {"command": "notes-mcp"}});
    desk.write(FILE, &with_source(source, &[("say", echo())]).to_string());
    let why = "no program file is known for notes-mcp: ob looked for it on PATH";
    let hint = "write the full path of its file as the command in the data of source notes";
    let call = calls(FILE, "say");
    let look = [&call[..], &["--preflight"]].concat();
    for words in [
        &call[..],
        &look,
        &["source", "pull", FILE, "notes", "--yes"],
    ] {
        let end = desk.run(words);
        assert_ne!(end.code, Some(0), "{end:?}");
        says(&end, &[why, hint]);
    }
    // ob looks for a name alone, so this one was not looked for.
    let source = json!({"server": {"command": "./notes-mcp"}});
    desk.write(FILE, &with_source(source, &[("say", echo())]).to_string());
    let end = desk.run(&call);
    let why = "./notes-mcp is neither the name of a program nor the full path of its file";
    assert_ne!(end.code, Some(0), "{end:?}");
    says(&end, &[why, hint]);
    assert!(!end.err.contains("PATH"), "{end:?}");
}

/// A program that is not there, or that this user may not execute, is refused before the call,
/// in the same words with and without --preflight. So a graph that would come to it does not
/// begin, also where another graph is between them. A program that is there is asked about.
#[test]
fn a_graph_with_a_program_that_cannot_start_does_not_begin() {
    let desk = program("usual", &json!({"revisions": [LEGACY]}));
    let mut document: Value = serde_json::from_str(&desk.read(FILE)).unwrap();
    with_a_graph(&mut document);
    let first_say_then = |next: &str| {
        json!({"nodes": {"say": {"operation": "say"}, next: {"operation": next}},
            "edges": [["$input", "say"], ["say", next], [next, "$output"]]})
    };
    for name in ["tell", "inner", "outer"] {
        document["operations"][name] = json!({});
    }
    document["sources"]["other"] = json!({"kind": MCP_KIND});
    document["bindings"]["tell.other"] =
        json!({"operation": "tell", "source": "other", "data": echo()});
    document["bindings"]["all.graph"]["data"] = first_say_then("tell");
    document["bindings"]["inner.graph"] = json!({"operation": "inner", "source": "graphs",
        "data": {"nodes": {"tell": {"operation": "tell"}}, "edges": [["$input", "tell"], ["tell", "$output"]]}});
    document["bindings"]["outer.graph"] =
        json!({"operation": "outer", "source": "graphs", "data": first_say_then("inner")});
    desk.write("held", "#!/bin/sh\n");
    let [gone, held] = ["gone", "held"].map(|name| desk.path(name).display().to_string());
    let not_executable = format!("held did not start: {held} is not executable");
    for (command, why) in [
        (
            "gone",
            "no program file is known for gone: ob looked for it on PATH",
        ),
        (&*gone, "gone did not start: No such file or directory"),
        ("held", &*not_executable),
        (&*held, &*not_executable),
    ] {
        document["sources"]["other"]["data"] =
            json!({"server": {"command": command}, "revisions": [LEGACY]});
        desk.write(FILE, &document.to_string());
        for (operation, step) in [
            ("tell", ""),
            ("all", "step \"tell\": "),
            ("outer", "step \"inner\": step \"tell\": "),
        ] {
            for more in [&[][..], &["--preflight"]] {
                let end = desk.run(&[&calls(FILE, operation)[..], more].concat());
                assert_eq!((end.code, &*end.out), (Some(3), ""), "{end:?}");
                says(&end, &["(ERR_REFUSED)", step, why]);
                assert!(!desk.path("log").exists(), "{:?}: {end:?}", desk.log());
            }
        }
    }

    // An address leads to no program here, whether it is there or not.
    let giver = Server::new(Ways::default());
    let address = format!("{}/obi.json", giver.origin());
    giver.ways.lock().unwrap().hands_out = Some(document.clone());
    let end = desk.run(&calls(&address, "tell"));
    assert_eq!((end.code, &*end.out), (Some(3), ""), "{end:?}");
    says(&end, &["runs a program on this computer"]);
    assert!(!end.err.contains("did not start"), "{end:?}");
    // The remote graph cannot start even an available program.
    document["sources"]["other"]["data"] = document["sources"]["notes"]["data"].clone();
    giver.ways.lock().unwrap().hands_out = Some(document);
    let end = desk.run(&[&calls(&address, "outer")[..], &["--yes"]].concat());
    assert_eq!((end.code, &*end.out), (Some(3), ""), "{end:?}");
    says(&end, &["from an address ob starts no program"]);
    assert!(!desk.path("log").exists(), "{end:?}");
    desk.done(&["get", &address, "saved.json"]);
    echoes(&desk.run(&calls("saved.json", "outer")));
    assert_eq!(noted(&desk, "tools/call"), 2, "{:?}", desk.log());
}

/// Looking at an address never probes local program availability.
#[test]
fn an_address_refuses_both_a_present_and_a_missing_program() {
    let desk = program("usual", &json!({"revisions": [LEGACY]}));
    let mut document: Value = serde_json::from_str(&desk.read(FILE)).unwrap();
    let giver = Server::new(Ways::default());
    let address = format!("{}/obi.json", giver.origin());
    for file in ["notes-mcp", "gone"] {
        let file = desk.path(file).display().to_string();
        document["sources"]["notes"]["data"]["server"]["command"] = json!(file);
        giver.ways.lock().unwrap().hands_out = Some(document.clone());
        let end = desk.run(&calls(&address, "say"));
        assert_eq!((end.code, &*end.out), (Some(3), ""), "{end:?}");
        says(&end, &["from an address ob starts no program"]);
        assert!(
            !end.err.contains("--yes allows it") && !end.err.contains("did not start"),
            "{end:?}"
        );
        assert!(!desk.path("log").exists(), "{:?}: {end:?}", desk.log());
    }
}

/// What a call would start does not depend on its input. So a look is over while whoever
/// gives that still writes.
#[test]
fn a_look_at_a_program_waits_for_no_input() {
    let desk = program("usual", &json!({"revisions": [LEGACY]}));
    let mut look = desk.ob(&["invoke", FILE, "say", "--input", "-", "--preflight"]);
    let mut ob = starts_with_input(&mut look);
    let mut input = ob.stdin.take().unwrap();
    input.write_all(b"{\"title\":\"Plan\"}\n").unwrap();
    let began = Instant::now();
    while ob.try_wait().unwrap().is_none() && began.elapsed() < Duration::from_secs(20) {
        thread::sleep(Duration::from_millis(5));
    }
    let was_over = ob.try_wait().unwrap().is_some();
    drop(input);
    let end = End::of(ob.wait_with_output().unwrap());
    assert!(was_over, "{end:?}");
    assert_eq!(end.code, Some(0), "{end:?}");
    let run = &serde_json::from_str::<Value>(&end.out).unwrap()["run"];
    assert_eq!(run["file"], desk.path("notes-mcp").to_str().unwrap());
    assert!(!desk.path("log").exists(), "{end:?}");
}

/// Whoever replaces a source is told what its calls need from now on, as a call would tell it.
/// Nothing is sent for that, and nothing starts.
#[test]
fn a_source_that_is_replaced_tells_what_its_calls_need_now() {
    let desk = program("usual", &json!({"revisions": [LEGACY]}));
    let server = Server::new(Ways::default());
    let mut document: Value = serde_json::from_str(&desk.read(FILE)).unwrap();
    with_a_graph(&mut document);
    let program = document["sources"]["notes"]["data"].clone();
    let address = json!({"server": {"url": server.url()}, "revisions": [LEGACY]});
    for (mut data, more) in [
        (address.clone(), ("headers", json!({"X-Team": "team"}))),
        (program, ("env", json!({"NOTES_TOKEN": "team"}))),
    ] {
        document["sources"]["notes"]["data"] = data.clone();
        desk.write(FILE, &document.to_string());
        data[more.0] = more.1;
        let end = desk.run(&[
            "source",
            "add",
            FILE,
            "notes",
            "--kind",
            MCP_KIND,
            "--data",
            &data.to_string(),
            "--replace",
            "-F",
            "json",
        ]);
        assert_eq!(end.code, Some(0), "{end:?}");
        let report: Value = serde_json::from_str(&end.out).unwrap();
        let changes = report["contextChanges"].as_array().unwrap();
        let say = changes.iter().find(|it| it["binding"] == "say.notes");
        let say = say.unwrap_or_else(|| panic!("{end:?}"));
        assert_eq!(say["status"], "newly-required", "{end:?}");
        let command = say["command"].as_str().unwrap();
        assert!(command.starts_with("ob context set "), "{command}");
    }
    // What a graph needs is not looked for here, also where it is no graph any more.
    let end = desk.run(&[
        "source",
        "add",
        FILE,
        "graphs",
        "--kind",
        MCP_KIND,
        "--data",
        &address.to_string(),
        "--replace",
    ]);
    assert!(!end.err.contains("panicked"), "{end:?}");
    server.saw_nothing();
    assert!(!desk.path("log").exists(), "{:?}", desk.log());
}

/// The program may have acted once it was asked. One that does not end by itself is ended,
/// after a result as well as at a deadline.
#[test]
fn a_program_that_stays_is_ended() {
    let desk = program("stays", &json!({"revisions": [LEGACY]}));
    echoes(&desk.run(&calls(FILE, "say")));
    assert!(!still_runs(&only_start(&desk).0));

    let desk = program("mute", &json!({"revisions": [LEGACY]}));
    let end = desk.run(&[&calls(FILE, "say")[..], &["--timeout", "5s"]].concat());
    assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
    says(&end, &["may have taken effect"]);
    assert_eq!(noted(&desk, "tools/call"), 1, "{:?}", desk.log());
    assert!(!still_runs(&only_start(&desk).0));
}

/// A program that has the call is told once that nobody waits for it any more, before its
/// input ends.
#[test]
fn a_program_is_told_that_its_call_is_cancelled() {
    for stops in [true, false] {
        let desk = program("mute", &json!({"revisions": [LEGACY]}));
        let limit: &[&str] = if stops { &[] } else { &["--timeout", "5s"] };
        let ob = starts(desk.ob(&[&calls(FILE, "say")[..], limit].concat()));
        // The last line that it writes for the call.
        let has_it = || desk.log().iter().any(|line| line.starts_with("call "));
        until("the program has the call", has_it);
        if stops {
            presses_ctrl_c(&ob);
        }
        let end = End::of(ob.wait_with_output().unwrap());
        assert_eq!(end.code, Some(if stops { 130 } else { 1 }), "{end:?}");
        let log = desk.log();
        let id = log.iter().find_map(|line| line.strip_prefix("call "));
        let told = format!("no more of {}", id.unwrap());
        let last = ["notifications/cancelled", &told, "no more input"];
        assert!(log.ends_with(&last.map(String::from)), "{log:?}");
        assert_eq!(noted(&desk, last[0]), 1, "{log:?}");
    }
}

/// Presses Ctrl-C twice once the program, which stays, has this request. It is gone when ob
/// is, and was killed at once: it had no half second to go on after ob asked it to end.
#[track_caller]
fn pressed_twice(words: &[&str], request: &str) -> End {
    let desk = program("stuck", &json!({"revisions": [LEGACY]}));
    let ob = starts(desk.ob(words));
    until(request, || noted(&desk, request) == 1);
    presses_ctrl_c(&ob);
    thread::sleep(Duration::from_millis(300));
    presses_ctrl_c(&ob);
    let end = End::of(ob.wait_with_output().unwrap());
    assert!(!still_runs(&only_start(&desk).0), "{end:?}");
    assert_eq!(noted(&desk, "goes on"), 0, "{end:?}");
    assert!(!end.err.contains("gave up"), "{end:?}");
    end
}
/// Somebody who presses Ctrl-C twice does not wait for a server that stays, and it is gone
/// all the same.
#[test]
fn a_second_ctrl_c_leaves_no_program_behind() {
    let end = pressed_twice(&calls(FILE, "say"), "tools/call");
    assert_eq!(end.code, Some(130), "{end:?}");
}
/// So it is in a pull, which the signal itself ends.
#[test]
fn a_second_ctrl_c_in_a_pull_leaves_no_program_behind() {
    let pull = ["source", "pull", FILE, "notes", "--yes"];
    let end = pressed_twice(&pull, "tools/list");
    assert_eq!(end.code, None, "{end:?}");
}

/// The largest input that ob reads makes a message that ob cannot read, and it goes out.
#[test]
fn a_call_at_ob_s_own_limit_may_have_taken_effect() {
    let input = format!(r#"{{"title":{}{}}}"#, "[".repeat(9_998), "]".repeat(9_998));
    let call = ["invoke", FILE, "say", "--input", "@input.json"];
    let call = [&call[..], &["--timeout", "5s"]].concat();
    let ends = |desk: &Desk| {
        desk.write("input.json", &input);
        let end = desk.run(&call);
        assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
        says(&end, &["may have taken effect"]);
        assert!(!end.err.contains("not sent"), "{end:?}");
    };
    // It ends over such a message, or takes it and never answers.
    let desk = program("mute", &json!({"revisions": [LEGACY]}));
    ends(&desk);
    only_start(&desk);

    // This server cannot read it either, so it has only the method of HTTP.
    let ways = Ways {
        mute: Some("POST"),
        ..Ways::default()
    };
    let (desk, server) = (Desk::new(), Server::new(ways));
    let document = interface(&server.url(), LEGACY, &[("say", echo())]);
    desk.write(FILE, &document.to_string());
    ends(&desk);
    assert_eq!(server.count("POST"), 1);
}

/// The program started, and that is not the call.
#[test]
fn a_program_that_the_call_never_reached_is_told_so() {
    let unsent = "; the program was started, and the call was not sent to it";
    for stops in [false, true] {
        let desk = program("deaf", &json!({"revisions": [LEGACY]}));
        let limit: &[&str] = if stops { &[] } else { &["--timeout", "5s"] };
        let ob = starts(desk.ob(&[&calls(FILE, "say")[..], limit].concat()));
        until("the program is asked", || noted(&desk, "initialize") == 1);
        if stops {
            presses_ctrl_c(&ob);
        }
        let end = End::of(ob.wait_with_output().unwrap());
        let code = if stops { 130 } else { 1 };
        assert_eq!((end.code, &*end.out), (Some(code), ""), "{end:?}");
        says(&end, &[unsent]);
        assert!(!end.err.contains("may have taken effect"), "{end:?}");
        assert_eq!(noted(&desk, "tools/call"), 0, "{:?}", desk.log());
        assert!(!still_runs(&only_start(&desk).0));
    }
    // It answers the opening with an error, and here the kind refuses the call then.
    for (way, code) in [("sour", 1), ("modern", 3)] {
        let desk = program(way, &json!({"revisions": [LEGACY]}));
        let end = desk.run(&calls(FILE, "say"));
        assert_eq!((end.code, &*end.out), (Some(code), ""), "{end:?}");
        says(&end, &[unsent]);
        assert!(!end.err.contains("may have taken effect"), "{end:?}");
        assert_eq!(noted(&desk, "tools/call"), 0, "{:?}", desk.log());
        assert!(!still_runs(&only_start(&desk).0));
    }
}

#[test]
fn a_tool_of_a_program_that_fails_is_told_as_its_answer() {
    let desk = program("usual", &json!({"revisions": [LEGACY]}));
    let end = desk.run(&calls(FILE, "fails"));
    assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
    says(&end, &["notes-mcp", " says that the call failed"]);
}

/// The operation `all`, a graph whose only step is `say`.
fn with_a_graph(document: &mut Value) {
    document["sources"]["graphs"] = json!({"kind": "local.operation-graph.r1"});
    document["operations"]["all"] = json!({});
    document["bindings"]["all.graph"] = json!({"operation": "all", "source": "graphs",
        "data": {"nodes": {"say": {"operation": "say"}}, "edges": [["$input", "say"], ["say", "$output"]]}});
}
/// A step whose server never got the call did nothing, although ob sent what opens a session.
/// One whose server got it may have.
#[test]
fn a_step_whose_server_never_got_the_call_had_no_effect() {
    let counts = |desk: &Desk, counts: &str| {
        let mut document: Value = serde_json::from_str(&desk.read(FILE)).unwrap();
        with_a_graph(&mut document);
        desk.write(FILE, &document.to_string());
        let end = desk.run(&[&calls(FILE, "all")[..], &["-F", "json"]].concat());
        assert_eq!(end.graph()["calls"], json!({"say": {counts: 1}}), "{end:?}");
        assert_eq!(end.json()["mayHaveTakenEffect"], counts != "noEffect");
        assert_eq!(end.code, Some(if counts == "noEffect" { 3 } else { 1 }));
    };
    let desk = program("sour", &json!({"revisions": [LEGACY]}));
    counts(&desk, "noEffect");
    assert_eq!(noted(&desk, "initialize"), 1, "{:?}", desk.log());

    const BROKEN: &str = "500 Internal Server Error";
    for (request, status, said) in [
        ("initialize", UNAUTHORIZED, "noEffect"),
        ("initialize", BROKEN, "noEffect"),
        ("notifications/initialized", BROKEN, "noEffect"),
        ("tools/call", BROKEN, "mayHaveActed"),
    ] {
        let ways = Ways {
            refuses: Some((request, status, "Bearer")),
            ..Ways::default()
        };
        let (desk, server) = (Desk::new(), Server::new(ways));
        let document = interface(&server.url(), LEGACY, &[("say", echo())]);
        desk.write(FILE, &document.to_string());
        counts(&desk, said);
        assert_eq!(server.count(request), 1, "{request}");
    }
}

/// So it is where the whole graph is stopped while the session opens.
#[test]
fn a_graph_that_is_stopped_before_its_server_got_the_call_had_no_effect() {
    for (mute, stops, code, acted) in [
        ("initialize", false, 2, false),
        ("initialize", true, 130, false),
        ("notifications/initialized", true, 130, false),
        ("tools/call", false, 1, true),
        ("tools/call", true, 130, true),
    ] {
        let ways = Ways {
            mute: Some(mute),
            ..Ways::default()
        };
        let (desk, server) = (Desk::new(), Server::new(ways));
        let mut document = interface(&server.url(), LEGACY, &[("say", echo())]);
        with_a_graph(&mut document);
        desk.write(FILE, &document.to_string());
        let limit: &[&str] = if stops { &[] } else { &["--timeout", "5s"] };
        let words = [&calls(FILE, "all")[..], &["-F", "json"], limit].concat();
        let ob = starts(desk.ob(&words));
        server.awaits(mute);
        if stops {
            presses_ctrl_c(&ob);
        }
        let end = End::of(ob.wait_with_output().unwrap());
        assert_eq!(end.code, Some(code), "{mute} {stops}: {end:?}");
        assert_eq!(end.json()["mayHaveTakenEffect"], acted, "{mute}: {end:?}");
    }
}

/// ob tells what the steps of a graph run before the first one, and knows this program too.
#[test]
fn a_program_behind_a_step_of_a_graph_is_known_before_the_first() {
    let more = json!({"revisions": [LEGACY], "env": {"NOTES_TOKEN": "token"}});
    let desk = program("usual", &more);
    let mut document: Value = serde_json::from_str(&desk.read(FILE)).unwrap();
    with_a_graph(&mut document);
    desk.write(FILE, &document.to_string());
    // A step gets only what is stored for its source.
    desk.write("context.json", TOKEN);
    desk.done(&["context", "set", FILE, "notes", "@context.json"]);
    let look = desk.done(&[&calls(FILE, "all")[..], &["--preflight"]].concat());
    let programs = &serde_json::from_str::<Value>(&look).unwrap()["programs"];
    assert_eq!(programs.as_array().unwrap().len(), 1, "{look}");
    assert_eq!(
        programs[0]["file"],
        desk.path("notes-mcp").to_str().unwrap()
    );
    assert_eq!(programs[0]["words"], json!(["usual", "a \"b\" c"]));
    assert_eq!(programs[0]["addedVariables"], json!(["NOTES_TOKEN"]));
    assert!(!look.contains("made-up-token"), "{look}");
    assert_eq!(desk.log(), [""; 0]);
}

/// A binding that says it has no input takes any value and any number of them, and the
/// same call goes out for each, alone and as a step.
#[test]
fn a_tool_without_input_is_called_once_whatever_comes() {
    let (desk, server) = (Desk::new(), Server::new(Ways::default()));
    let bare = json!({"tool": "echo", "input": "none", "output": "text"});
    let mut document = interface(&server.url(), LEGACY, &[("say", bare)]);
    with_a_graph(&mut document);
    desk.write(FILE, &document.to_string());
    let tools = || {
        let seen = server.seen();
        let calls = seen.iter().filter(|seen| seen.name() == "tools/call");
        let calls: Vec<_> = calls.map(|seen| seen.body["params"].clone()).collect();
        assert!(calls.iter().all(|call| call["arguments"] == json!({})));
        calls.len()
    };
    for value in ["null", "{}", "[]", "\"o1\""] {
        for operation in ["say", "all"] {
            let end = desk.run(&["invoke", FILE, operation, "--input", value]);
            assert_eq!(end.code, Some(0), "{operation} {value}: {end:?}");
            assert_eq!(tools(), 1, "{operation} {value}");
        }
    }
    let many = ["--input", "1", "--input", "2", "--input", "3"];
    let end = desk.run(&[&["invoke", FILE, "all"][..], &many].concat());
    assert_eq!(end.code, Some(0), "{end:?}");
    assert_eq!(tools(), 1);
}

/// The value goes into the header that the source names, and into nothing that ob says.
/// Without it no request leaves.
#[test]
fn a_value_from_context_goes_to_the_server_and_into_no_message() {
    let (desk, server) = (
        Desk::new(),
        Server::new(Ways {
            strays: Some(
                r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"odd: made-up-token"}}"#,
            ),
            ..Ways::default()
        }),
    );
    let source = json!({"server": {"url": server.url()}, "revisions": [LEGACY],
        "headers": {"Authorization": "authorization"}});
    let operations = [("say", echo())];
    desk.write(FILE, &with_source(source, &operations).to_string());
    let end = desk.run(&calls(FILE, "say"));
    assert_eq!((end.code, &*end.out), (Some(3), ""), "{end:?}");
    says(&end, &["(CONTEXT_REQUIRED)"]);
    server.saw_nothing();

    desk.write(
        "context.json",
        r#"{"authorization":"Bearer made-up-token"}"#,
    );
    let end = desk.run(&[&calls(FILE, "say")[..], &["--context", "@context.json"]].concat());
    echoes(&end);
    let seen = server.seen();
    let carries = |seen: &Seen| seen.head.contains("authorization: bearer made-up-token");
    assert!(!seen.is_empty() && seen.iter().all(carries), "{seen:?}");
    // What belongs to no request is a warning, and the call goes on.
    says(&end, &["warning: ", "sent an error that names no request"]);
    assert!(!end.err.contains("made-up-token"), "{end:?}");
}

const UNAUTHORIZED: &str = "401 Unauthorized";
const FORBIDDEN: &str = "403 Forbidden";
/// Where a server says that it hands out tokens. That is its claim, and no advice of ob.
const CLAIM: &str = r#"Bearer resource_metadata="https://elsewhere.example/claim""#;
/// The advice in what ob said, without what the server said.
fn hints(end: &End) -> Vec<&str> {
    let lines = end.err.lines();
    lines
        .filter_map(|line| line.strip_prefix("hint: "))
        .collect()
}

/// ob has no sign-in for these servers. It says so, and how a person uses a token that they
/// have.
#[test]
fn a_server_that_wants_a_sign_in_is_told_with_what_to_do() {
    let refuses = Some(("initialize", UNAUTHORIZED, CLAIM));
    let ways = Ways {
        refuses,
        ..Ways::default()
    };
    let (desk, server) = (Desk::new(), Server::new(ways));
    let document = interface(&server.url(), LEGACY, &[("say", echo())]);
    desk.write(FILE, &document.to_string());
    let call = calls(FILE, "say");
    let said = format!(
        "{} refused the call with 401: it wants a sign-in. ob cannot sign in to MCP servers yet",
        server.origin()
    );
    let declares = r#"the source notes does not say that it takes a token. Add "headers":{"Authorization":"authorization"} to its data"#;
    let gets = r#"get an access token from the service, and give it as {"authorization":"Bearer <token>"}"#;
    let end = desk.run(&call);
    assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
    says(&end, &[&said]);
    assert!(!end.err.contains("may have taken effect"), "{end:?}");
    let stores = "ob context set mine.obi.json notes - stores it. For one call, supply it with --context @FILE";
    assert_eq!(hints(&end), [declares, gets, stores], "{end:?}");
    // The file has nothing of what is stored for the address.
    server.ways.lock().unwrap().hands_out = Some(document);
    let address = format!("{}/obi.json", server.origin());
    let end = desk.run(&calls(&address, "say"));
    says(&end, &[&said]);
    let saves =
        format!("ob get {address} saves the interface as a file of yours, which you can change");
    let stores = "ob context set <file> notes - stores it for that file";
    assert_eq!(hints(&end), [&*saves, declares, gets, stores], "{end:?}");

    let pull = ["source", "pull", FILE, "notes"];
    let end = desk.run(&pull);
    assert_ne!(end.code, Some(0), "{end:?}");
    let refused = " refused a question with 401: it wants a sign-in";
    says(&end, &[refused, declares, gets, "--context @FILE"]);
    assert!(!end.err.contains("elsewhere.example"), "{end:?}");
}

/// The document at an address is not the person's own. What ob says leads to a file of
/// theirs, and to a call that has the token.
#[test]
fn an_interface_at_an_address_gets_its_token_by_what_ob_says() {
    let ways = Ways {
        refuses: Some(("initialize", UNAUTHORIZED, CLAIM)),
        ..Ways::default()
    };
    let (desk, server) = (Desk::new(), Server::new(ways));
    let document = interface(&server.url(), LEGACY, &[("say", echo())]);
    server.ways.lock().unwrap().hands_out = Some(document);
    let address = format!("{}/obi.json", server.origin());
    let end = desk.run(&calls(&address, "say"));
    let hints = hints(&end);
    let [saves, declares, _, stores] = hints[..] else {
        panic!("{end:?}");
    };
    let words = |hint: &str, from: &str, to: &str| {
        let (_, rest) = hint.split_once(from).unwrap();
        let (words, _) = rest.split_once(to).unwrap();
        words.split(' ').map(str::to_owned).collect::<Vec<_>>()
    };
    let run = |words: &[String]| desk.run(&words.iter().map(|it| &**it).collect::<Vec<_>>());

    let saved = run(&words(saves, "ob ", " saves"));
    assert_eq!(saved.code, Some(0), "{saved:?}");
    let file = "obi.json";
    let mut mine: Value = serde_json::from_str(&desk.read(file)).unwrap();
    let headers = format!("{{{}}}", words(declares, "Add ", " to its data").join(" "));
    let headers: Value = serde_json::from_str(&headers).unwrap();
    mine["sources"]["notes"]["data"]["headers"] = headers["headers"].clone();
    desk.write(file, &mine.to_string());

    desk.write(
        "context.json",
        r#"{"authorization":"Bearer made-up-token"}"#,
    );
    let mut stores = words(stores, "ob ", " stores it");
    assert_eq!(stores.last().unwrap(), "-");
    *stores.last_mut().unwrap() = "@context.json".into();
    let of = stores.iter_mut().find(|word| *word == "<file>").unwrap();
    *of = file.into();
    let stored = run(&stores);
    assert_eq!(stored.code, Some(0), "{stored:?}");
    server.ways.lock().unwrap().refuses = None;
    server.seen();
    echoes(&desk.run(&calls(file, "say")));
    let carries = |seen: &Seen| seen.head.contains("authorization: bearer made-up-token");
    let seen = server.seen();
    assert!(!seen.is_empty() && seen.iter().all(carries), "{seen:?}");
}

/// The source takes a token already, so the document stays as it is.
#[test]
fn a_token_that_a_server_refuses_is_told_without_the_token() {
    let refuses = Some(("tools/call", UNAUTHORIZED, CLAIM));
    let ways = Ways {
        refuses,
        ..Ways::default()
    };
    let (desk, server) = (Desk::new(), Server::new(ways));
    let source = json!({"server": {"url": server.url()}, "revisions": [LEGACY],
        "headers": {"X-Tenant": "tenant", "authorization": "token"}});
    desk.write(FILE, &with_source(source, &[("say", echo())]).to_string());
    let gets = r#"get an access token from the service, and give it as {"tenant":"<value>","token":"Bearer <token>"}"#;
    let one = "the value that ob sent has one word only. It usually begins with Bearer";
    let run = |value: &str, more: &[&str]| {
        let context = json!({"token": value, "tenant": "mine"});
        desk.write("context.json", &context.to_string());
        if more.is_empty() {
            desk.done(&["context", "set", FILE, "notes", "@context.json"]);
        }
        let end = desk.run(&[&calls(FILE, "say")[..], more].concat());
        assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
        says(&end, &["refused the call with 401", "it wants a sign-in"]);
        assert!(!end.err.contains("made-up-token"), "{end:?}");
        end
    };
    let given = ["--context", "@context.json"];
    let end = run("Bearer made-up-token", &given);
    assert_eq!(hints(&end), [gets, "correct the object in context.json"]);
    let end = run("made-up-token", &given);
    assert_eq!(
        hints(&end),
        [one, gets, "correct the object in context.json"]
    );
    let end = run("Bearer made-up-token", &[]);
    let [first, stores] = hints(&end)[..] else {
        panic!("{end:?}");
    };
    assert_eq!(first, gets);
    let replaces = "ob context set mine.obi.json notes - replaces the stored object. Carry forward";
    assert!(stores.starts_with(replaces), "{stores}");

    let lacks = r#"Bearer error="insufficient_scope", scope="notes.write""#;
    let refuses = Some(("tools/call", FORBIDDEN, lacks));
    server.ways.lock().unwrap().refuses = refuses;
    let end = desk.run(&calls(FILE, "say"));
    assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
    says(
        &end,
        &[
            "refused the call with 403",
            r#": the token lacks the scope "notes.write""#,
        ],
    );
    assert!(!end.err.contains("made-up-token"), "{end:?}");
    // The server had the call, so nobody is sent for another token first.
    says(&end, &["may have taken effect"]);
    assert_eq!(hints(&end)[..2], [CHECKS, gets], "{end:?}");
}
const CHECKS: &str = "check whether the call took effect before sending it again";

/// A server can say again what it got, in any form. ob hides that in each error that it or
/// the kind made, and gives what the operation answers as it came.
#[test]
fn a_token_that_a_server_repeats_is_shown_only_in_an_answer() {
    const FORMS: [&str; 3] = ["made-up-token", "made%2Dup%2Dtoken", "bWFkZS11cC10b2tlbg=="];
    let lacks = r#"Bearer error="insufficient_scope", scope="notes made-up-token made%2Dup%2Dtoken bWFkZS11cC10b2tlbg==""#;
    let ways = Ways {
        refuses: Some(("tools/call", FORBIDDEN, lacks)),
        ..Ways::default()
    };
    let (desk, server) = (Desk::new(), Server::new(ways));
    let source = json!({"server": {"url": server.url()}, "revisions": [LEGACY],
        "headers": {"Authorization": "token"}});
    let fails = json!({"tool": "fails", "input": "arguments", "output": "structured"});
    let mut document = with_source(source, &[("say", echo()), ("fails", fails)]);
    with_a_graph(&mut document);
    desk.write(FILE, &document.to_string());
    desk.write("context.json", r#"{"token":"Bearer made-up-token"}"#);
    desk.done(&["context", "set", FILE, "notes", "@context.json"]);
    let scope = r#""scope":"notes <masked> <masked> <masked>""#;
    for (operation, more) in [
        ("say", &[][..]),
        ("say", &["-F", "json"]),
        ("say", &["--frames"]),
        ("all", &[]),
        ("all", &["-F", "json"]),
        ("all", &["--frames"]),
    ] {
        let end = desk.run(&[&calls(FILE, operation)[..], more].concat());
        assert_ne!(end.code, Some(0), "{end:?}");
        let all = format!("{}{}", end.out, end.err);
        for form in FORMS {
            assert!(!all.contains(form), "{more:?} {form}: {end:?}");
        }
        // In a report it stands within a string.
        let has_data = all.replace('\\', "").contains(scope);
        assert!(has_data || operation == "all", "{more:?}: {end:?}");
    }

    server.ways.lock().unwrap().refuses = None;
    let input = r#"{"title":"made-up-token"}"#;
    let end = desk.run(&["invoke", FILE, "say", "--input", input]);
    assert_eq!(end.code, Some(0), "{end:?}");
    let value: Value = serde_json::from_str(&end.out).unwrap();
    assert_eq!(value, json!({"title": "made-up-token"}));
    let end = desk.run(&["invoke", FILE, "fails", "--input", input, "--frames"]);
    assert_eq!(end.code, Some(1), "{end:?}");
    assert!(end.out.contains("made-up-token"), "{end:?}");
}

/// `--context` reaches no step of a graph, and nothing is stored for a document that has no
/// name.
#[test]
fn how_a_token_is_given_depends_on_the_call() {
    let ways = Ways {
        refuses: Some(("initialize", UNAUTHORIZED, CLAIM)),
        ..Ways::default()
    };
    let (desk, server) = (Desk::new(), Server::new(ways));
    let mut document = interface(&server.url(), LEGACY, &[("say", echo())]);
    with_a_graph(&mut document);
    desk.write(FILE, &document.to_string());
    let last = |end: &End| {
        assert_ne!(end.code, Some(0), "{end:?}");
        says(end, &["refused the call with 401: it wants a sign-in"]);
        let hints = hints(end);
        assert_eq!(hints.len(), 3, "{end:?}");
        hints[2].to_owned()
    };
    let end = desk.run(&calls(FILE, "all"));
    says(&end, &["step \"say\": "]);
    let stores = "ob context set mine.obi.json notes - stores it";
    assert_eq!(last(&end), stores, "{end:?}");

    let mut ob = desk.ob(&calls("-", "say"));
    ob.stdin(std::fs::File::open(desk.path(FILE)).unwrap());
    let end = End::of(ob.output().unwrap());
    assert_eq!(last(&end), "give --context @FILE for this call", "{end:?}");
}

/// ob does not know what else a service takes, so it speaks of a token only where the source
/// or the server does.
#[test]
fn a_source_that_takes_another_header_is_told_without_a_token() {
    let ways = Ways {
        refuses: Some(("tools/call", UNAUTHORIZED, CLAIM)),
        ..Ways::default()
    };
    let (desk, server) = (Desk::new(), Server::new(ways));
    let source = json!({"server": {"url": server.url()}, "revisions": [LEGACY],
        "headers": {"X-Key": "key"}});
    desk.write(FILE, &with_source(source, &[("say", echo())]).to_string());
    desk.write("context.json", r#"{"key":"made-up-key"}"#);
    let call = [&calls(FILE, "say")[..], &["--context", "@context.json"]].concat();
    let end = desk.run(&call);
    let checks = r#"check what the service gave you, and give it as {"key":"<value>"}"#;
    let corrects = "correct the object in context.json";
    assert_eq!(hints(&end), [checks, corrects], "{end:?}");
    assert!(!end.err.contains("made-up-key"), "{end:?}");

    let refused = |challenge| {
        server.ways.lock().unwrap().refuses = Some(("tools/call", FORBIDDEN, challenge));
        let end = desk.run(&call);
        assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
        end
    };
    let end = refused(r#"Bearer error="insufficient_scope""#);
    let said = "refused the call with 403";
    says(&end, &[said, ": what ob sent does not allow this"]);
    assert_eq!(hints(&end), [CHECKS, checks, corrects], "{end:?}");
    let end = refused(r#"Bearer error="insufficient_scope", scope="notes.write""#);
    says(&end, &[r#": what ob sent lacks the scope "notes.write""#]);
    // Here nobody says that another value would help.
    let end = refused("Bearer");
    assert!(!end.err.contains("the token"), "{end:?}");
    assert!(!hints(&end).contains(&checks), "{end:?}");
}

/// Whoever is told to get a token calls again, and here the tool works on already.
#[test]
fn a_server_that_refuses_a_question_about_its_task_gives_no_reason_to_call_again() {
    let refuses = Some(("tasks/get", UNAUTHORIZED, CLAIM));
    let ways = Ways {
        refuses,
        ..Ways::default()
    };
    let (desk, server) = (Desk::new(), Server::new(ways));
    let data = json!({"tool": "work", "input": "arguments", "output": "none",
        "task": {"as": "follow"}});
    let document = interface(&server.url(), LEGACY, &[("work", data)]);
    desk.write(FILE, &document.to_string());
    server.goes_on.store(true, SeqCst);
    let end = desk.run(&calls(FILE, "work"));
    assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
    assert_eq!(server.count("tasks/get"), 1);
    says(&end, &["may go on with the task that the call began"]);
    assert_eq!(hints(&end), [""; 0], "{end:?}");
}

#[test]
fn a_tool_that_fails_is_told_as_the_servers_answer() {
    let (desk, server) = (Desk::new(), Server::new(Ways::default()));
    let data = json!({"tool": "fails", "input": "arguments", "output": "structured"});
    let document = interface(&server.url(), LEGACY, &[("say", data)]);
    desk.write(FILE, &document.to_string());
    let end = desk.run(&calls(FILE, "say"));
    assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
    says(
        &end,
        &[&format!("{} says that the call failed", server.origin())],
    );
}

/// The proxy gets the whole address, and looks up the name.
#[test]
fn a_call_goes_through_the_proxy_that_the_person_set() {
    let (desk, proxy) = (Desk::new(), Server::new(Ways::default()));
    let url = "http://mcp.example.test/mcp";
    let document = interface(url, LEGACY, &[("say", echo())]);
    desk.write(FILE, &document.to_string());
    let mut ob = desk.ob(&calls(FILE, "say"));
    ob.env("HTTP_PROXY", proxy.origin());
    echoes(&End::of(ob.output().unwrap()));
    let seen = proxy.seen();
    assert!(
        !seen.is_empty() && seen.iter().all(|seen| seen.target == url),
        "{seen:?}"
    );
}

/// However a call ends, its session does too. A tool that was asked may have acted, and
/// what only opened the session did not.
#[test]
fn a_call_that_is_stopped_ends_its_session_and_says_what_may_have_happened() {
    let run = |mute: &'static str, more: &[&str], stops: bool| {
        let (desk, server) = (
            Desk::new(),
            Server::new(Ways {
                mute: Some(mute),
                ..Ways::default()
            }),
        );
        let document = interface(&server.url(), LEGACY, &[("say", echo())]);
        desk.write(FILE, &document.to_string());
        let ob = starts(desk.ob(&[&calls(FILE, "say")[..], more].concat()));
        server.awaits(mute);
        if stops {
            presses_ctrl_c(&ob);
        }
        let end = End::of(ob.wait_with_output().unwrap());
        assert_eq!(end.out, "", "{end:?}");
        (end, server.count("DELETE"))
    };
    let acted = "may have taken effect";
    let (end, ended) = run("tools/call", &["--timeout", "5s"], false);
    assert_eq!((end.code, ended), (Some(1), 1), "{end:?}");
    says(&end, &[acted]);
    let (end, ended) = run("tools/call", &[], true);
    assert_eq!((end.code, ended), (Some(130), 1), "{end:?}");
    says(&end, &[acted]);
    // There is no session yet.
    let (end, ended) = run("initialize", &["--timeout", "5s"], false);
    assert_eq!(ended, 0, "{end:?}");
    assert_ne!(end.code, Some(0), "{end:?}");
    assert!(!end.err.contains(acted), "{end:?}");
}

/// A server that has the call is told that nobody waits for it any more. Under 2025-11-25 one
/// notice says so, before the session ends (Cancellation). Under 2026-07-28 the end of the
/// connection does, and nothing is posted (Streamable HTTP).
#[test]
fn a_call_that_is_stopped_is_cancelled_at_the_server() {
    for (revision, stops) in [(LEGACY, true), (LEGACY, false), (MODERN, true)] {
        let ways = Ways {
            mute: Some("tools/call"),
            ..Ways::default()
        };
        let (desk, server) = (Desk::new(), Server::new(ways));
        let document = interface(&server.url(), revision, &[("say", echo())]);
        desk.write(FILE, &document.to_string());
        let limit: &[&str] = if stops { &[] } else { &["--timeout", "5s"] };
        let ob = starts(desk.ob(&[&calls(FILE, "say")[..], limit].concat()));
        server.awaits("tools/call");
        if stops {
            presses_ctrl_c(&ob);
        }
        let end = End::of(ob.wait_with_output().unwrap());
        assert_eq!(end.code, Some(if stops { 130 } else { 1 }), "{end:?}");
        let seen = server.seen();
        let call = seen.iter().position(|seen| seen.name() == "tools/call");
        let (call, after) = seen[call.unwrap()..].split_first().unwrap();
        // The stream for what belongs to no request can open at any time.
        let after = after.iter().filter(|seen| seen.verb != "GET");
        let after: Vec<_> = after.collect();
        if revision == MODERN {
            assert!(after.is_empty(), "{after:?}");
            continue;
        }
        let names: Vec<_> = after.iter().map(|seen| seen.name()).collect();
        assert_eq!(names, ["notifications/cancelled", "DELETE"], "{seen:?}");
        assert_eq!(after[0].body["params"]["requestId"], call.body["id"]);
        assert!(after[0].head.contains(SESSION), "{after:?}");
    }
}

/// A report about a question of the server, and this client sends none. So nothing connects.
#[test]
fn a_report_of_progress_to_a_server_is_refused_before_ob_connects() {
    let desk = Desk::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let report = json!({"notify": "notifications/progress", "input": "none", "output": "none",
        "params": {"progressToken": "mine", "progress": 1}});
    let document = interface(&url, LEGACY, &[("say", report)]);
    desk.write(FILE, &document.to_string());
    let end = desk.run(&["invoke", FILE, "say", "--timeout", "5s"]);
    // A connection would wait here, although nobody has taken one.
    listener.set_nonblocking(true).unwrap();
    assert!(listener.accept().is_err(), "{end:?}");
    assert_eq!((end.code, &*end.out), (Some(2), ""), "{end:?}");
    let why = "this ob does not do what the source or the binding asks for, and another client may";
    says(&end, &["(ERR_BINDING_NOT_FOUND)", why]);
}

/// ob waits three seconds for the end of a session, says that it may still be there, and
/// keeps the result of the call.
#[test]
fn a_server_that_does_not_end_a_session_holds_ob_for_three_seconds() {
    let outlived =
        "ob gave up before everything that it tried to stop had ended, so some of it may still run";
    for (mute, least, most) in [(Some("DELETE"), 3, 9), (None, 0, 9)] {
        let (desk, server) = (
            Desk::new(),
            Server::new(Ways {
                mute,
                ..Ways::default()
            }),
        );
        let document = interface(&server.url(), LEGACY, &[("say", echo())]);
        desk.write(FILE, &document.to_string());
        let began = Instant::now();
        let end = desk.run(&calls(FILE, "say"));
        let took = began.elapsed();
        echoes(&end);
        assert!(took >= Duration::from_secs(least), "{took:?}: {end:?}");
        assert!(took < Duration::from_secs(most), "{took:?}: {end:?}");
        let line = format!("\"{}\": {outlived}", server.origin());
        assert_eq!(end.err.contains(&line), mute.is_some(), "{end:?}");
        assert_eq!(server.count("DELETE"), 1);
    }
}

/// The server can go on with a task after the caller left. ob names it where the caller may
/// not have its id, and only once there is one.
#[test]
fn a_task_that_the_caller_may_not_know_of_is_named() {
    let went = |leaves: bool, goes_on: bool| {
        let (desk, server) = (Desk::new(), Server::new(Ways::default()));
        let document = interface(&server.url(), LEGACY, &[("work", work())]);
        desk.write(FILE, &document.to_string());
        let mut words = calls(FILE, "work").to_vec();
        if !goes_on {
            words.extend(["--timeout", "5s"]);
        }
        let mut ob = starts(desk.ob(&words));
        let mut out = BufReader::new(ob.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        assert_eq!(line, "\"begun\"\n");
        let mut rest = String::new();
        if leaves {
            drop(out);
            server.goes_on.store(goes_on, SeqCst);
        } else {
            server.goes_on.store(goes_on, SeqCst);
            out.read_to_string(&mut rest).unwrap();
        }
        let end = End::of(ob.wait_with_output().unwrap());
        let task = format!("a task may go on at \"{}\": \"t-1\"", server.url());
        let is_named = end.err.contains(&task);
        // Without an id there is nothing to name.
        assert_eq!(end.err.contains("a task may go on"), is_named, "{end:?}");
        (end.code, rest, is_named)
    };
    assert_eq!(went(false, true), (Some(0), "\"t-1\"\n".into(), false));
    assert_eq!(went(true, true), (Some(1), String::new(), true));
    assert_eq!(went(false, false), (Some(1), String::new(), false));
}

/// Where a page has to write the name of the kind, it is the name that the kind has.
#[test]
fn the_pages_name_the_kind_as_it_is() {
    let pages = [
        ("README.md", include_str!("../README.md")),
        ("CHANGELOG.md", include_str!("../CHANGELOG.md")),
        (
            "getting-started.md",
            include_str!("../docs/getting-started.md"),
        ),
        (
            "openapi-3.2-r4.md",
            include_str!("../docs/openapi-3.2-r4.md"),
        ),
        (
            "adding-sources.txt",
            include_str!("../src/install/help/adding-sources.txt"),
        ),
    ];
    for (page, text) in pages {
        assert!(text.contains(MCP_KIND), "{page} does not name {MCP_KIND}");
    }
}

/// Echo advertises a structured result but sends only text when arguments are absent.
/// Task negotiation learns that schema even though this call then goes out ordinarily.
#[test]
fn a_listed_tool_must_supply_its_structured_success_even_when_text_was_selected() {
    let (desk, server) = (Desk::new(), Server::new(Ways::default()));
    let data = json!({"request": "tools/call", "params": {"name": "echo"},
        "input": "none", "output": "text", "task": {"as": "follow"}});
    let document = interface(&server.url(), LEGACY, &[("say", data)]);
    desk.write(FILE, &document.to_string());
    let end = desk.run(&["invoke", FILE, "say"]);
    assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
    says(&end, &["no structuredContent", "may have taken effect"]);
    let requests = server.seen();
    for name in ["tools/list", "tools/call"] {
        assert_eq!(requests.iter().filter(|req| req.name() == name).count(), 1);
    }
}

/// Both spellings have a fixed empty arguments object (MCP-018/029).
/// Reject repeated input names before contact, including escaped spellings.
#[test]
fn both_forms_reject_a_repeated_argument_before_contact() {
    for revision in [LEGACY, MODERN] {
        for binding in [
            echo(),
            json!({"request":"tools/call","params":{"name":"echo","arguments":{}},
                   "input":{"to":"/arguments"},"output":{"from":"/structuredContent"}}),
        ] {
            let (desk, server) = (Desk::new(), Server::new(Ways::default()));
            let mut document = interface(&server.url(), revision, &[("say", binding)]);
            with_a_graph(&mut document);
            document["operations"]["outer"] = json!({});
            document["bindings"]["outer.graph"] = json!({"operation":"outer","source":"graphs",
                "data":{"nodes":{"wrap":{"operation":"all"}},"edges":[["$input","wrap"],["wrap","$output"]]}});
            desk.write(FILE, &document.to_string());
            for name in ["say", "all", "outer"] {
                for invalid in [r#"{"x":1,"x":2}"#, r#"{"x":1,"\u0078":1}"#] {
                    let end = desk.run(&["invoke", FILE, name, "--input", invalid, "--frames"]);
                    assert_eq!(end.code, Some(3), "{revision} {name} {end:?}");
                    assert!(server.seen().is_empty(), "{revision} {name}");
                }
                echoes(&desk.run(&calls(FILE, name)));
                assert_eq!(server.count("tools/call"), 1);
            }
        }
    }
}

#[test]
fn template_uses_exact_decimal_digits_without_the_header_limit() {
    for revision in [LEGACY, MODERN] {
        let (desk, server) = (Desk::new(), Server::new(Ways::default()));
        let binding = json!({"request":"tools/call","params":{"name":"echo","arguments":{"u":"/find{?x*}"}},
            "input":{"template":"/arguments/u"},"output":{"from":"/structuredContent"}});
        let mut document = interface(&server.url(), revision, &[("say", binding)]);
        with_a_graph(&mut document);
        document["operations"]["outer"] = json!({});
        document["bindings"]["outer.graph"] = json!({"operation":"outer","source":"graphs",
            "data":{"nodes":{"wrap":{"operation":"all"}},"edges":[["$input","wrap"],["wrap","$output"]]}});
        desk.write(FILE, &document.to_string());
        for name in ["say", "all", "outer"] {
            let bad = desk.run(&[
                "invoke",
                FILE,
                name,
                "--input",
                r#"{"x":9007199254740993.01}"#,
            ]);
            assert_eq!(bad.code, Some(3), "{bad:?}");
            assert!(server.seen().is_empty());
            let ok = desk.run(&[
                "invoke",
                FILE,
                name,
                "--input",
                r#"{"x":[9007199254740993,-3.00]}"#,
            ]);
            assert_eq!(ok.code, Some(0), "{ok:?}");
            let result: Value = serde_json::from_str(&ok.out).unwrap();
            assert_eq!(result, json!({"u":"/find?x=9007199254740993&x=-3"}));
            assert_eq!(server.count("tools/call"), 1);
        }
    }
}

/// Composition is scoped to the invocation. Refusing a conflict must leave
/// neither a partial send nor a setting in the next call at the same site.
#[test]
fn contributions_reach_the_tool_together_or_not_at_all() {
    for revision in [LEGACY, MODERN] {
        for binding in [
            echo(),
            json!({"request":"tools/call","params":{"name":"echo"},
                "input":{"to":"/arguments"},"output":{"from":"/structuredContent"}}),
        ] {
            let (desk, server) = (Desk::new(), Server::new(Ways::default()));
            let mut document = interface(&server.url(), revision, &[("say", binding)]);
            with_a_graph(&mut document);
            desk.write(FILE, &document.to_string());
            for operation in ["say", "all"] {
                let run = |second: &str| {
                    desk.run(&[
                        "invoke",
                        FILE,
                        operation,
                        "--no-input",
                        "-F",
                        "json",
                        "--input",
                        r#"{"x":9007199254740993}"#,
                        "--input",
                        second,
                    ])
                };
                let conflict = run(r#"{"x":9007199254740993}"#);
                assert_eq!(conflict.code, Some(3), "{conflict:?}");
                assert_eq!(server.count("tools/call"), 0);
                let end = run(r#"{"y":[1,1]}"#);
                assert_eq!(end.code, Some(0), "{end:?}");
                let expected = json!({"x":9007199254740993_u64,"y":[1,1]});
                assert_eq!(serde_json::from_str::<Value>(&end.out).unwrap(), expected);
                let seen = server.seen();
                let calls: Vec<_> = seen.iter().filter(|m| m.name() == "tools/call").collect();
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0].body["params"]["arguments"], expected);
            }
        }
    }
}
