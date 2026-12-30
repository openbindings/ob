//! A call that is stopped while ob connects to an MCP server. The name of the server leads
//! nowhere for a while, so a test decides when the connection goes on.
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

/// What ob is to do in the program of this test.
pub(super) const ARGS: &str = "OB_TEST_MCP_ARGS";
/// While this file is there, a name leads nowhere.
const STALLED: &str = "stalled";
/// ob asks for a name meanwhile.
const ASKED: &str = "asked";

/// Leads every name to this computer.
pub(super) struct Slow;
impl Resolve for Slow {
    fn resolve(&self, _: Name) -> Resolving {
        Box::pin(async {
            while Path::new(STALLED).exists() {
                fs::write(ASKED, "")?;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let here = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
            Ok(Box::new(std::iter::once(here)) as Addrs)
        })
    }
}

#[test]
fn ob() {
    let Ok(args) = std::env::var(ARGS) else {
        return;
    };
    let args: Vec<String> = serde_json::from_str(&args).unwrap();
    let args = args.into_iter().map(Into::into).collect();
    let status = crate::command(args, &Default::default()).unwrap();
    crate::output::finish().unwrap();
    std::process::exit(status.into());
}

const LEGACY: &str = "2025-11-25";
const MODERN: &str = "2026-07-28";

/// Answers one request, and gives the method of MCP, or that of HTTP where the request has no
/// message. Before the answer to `last` it stalls the names.
fn answer(mut stream: TcpStream, last: &str, stalled: &Path) -> Option<String> {
    let (mut head, mut byte) = (Vec::new(), [0]);
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).ok()?;
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap().to_ascii_lowercase();
    let length = head.split("content-length: ").nth(1);
    let length = length.and_then(|it| it.lines().next()?.parse().ok());
    let mut body = vec![0; length.unwrap_or(0)];
    stream.read_exact(&mut body).ok()?;
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let verb = head.split(' ').next().unwrap().to_ascii_uppercase();
    let name = body["method"].as_str().unwrap_or(&verb).to_owned();
    if name == last {
        fs::write(stalled, "").unwrap();
    }
    let result = match &*name {
        "server/discover" => json!({
            "resultType": "complete", "supportedVersions": [MODERN], "capabilities": {"tools": {}},
            "serverInfo": {"name": "small", "version": "1"}
        }),
        "initialize" => json!({
            "protocolVersion": LEGACY, "serverInfo": {"name": "small", "version": "1"},
            "capabilities": {"tools": {}, "tasks": {"cancel": {}, "requests": {"tools": {"call": {}}}}}
        }),
        "tools/list" => json!({"tools": [
            {"name": "work", "inputSchema": {"type": "object"}, "execution": {"taskSupport": "optional"}}
        ]}),
        _ => Value::Null,
    };
    let (status, fields, body) = match (&*name, &result) {
        ("GET", _) => ("405 Method Not Allowed", "", String::new()),
        (_, Value::Null) => ("202 Accepted", "", String::new()),
        _ => {
            let result = json!({"jsonrpc": "2.0", "id": body["id"], "result": result});
            let fields = match &*name {
                "initialize" => {
                    "content-type: application/json\r\nmcp-session-id: made-up-session\r\n"
                }
                _ => "content-type: application/json\r\n",
            };
            ("200 OK", fields, result.to_string())
        }
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\n{fields}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    Some(name)
}

/// What a binding sends, and the last message before that one.
struct Case {
    revision: &'static str,
    last: &'static str,
    name: &'static str,
    data: Value,
}
fn plain() -> Case {
    Case {
        revision: MODERN,
        last: "server/discover",
        name: "tools/call",
        data: json!({"tool": "work", "input": "none", "output": "none"}),
    }
}
/// The answer can be the handle of a task, which is cancelled then.
fn task() -> Case {
    Case {
        revision: LEGACY,
        last: "tools/list",
        name: "tools/call",
        data: json!({
            "request": "tools/call", "params": {"name": "work"}, "input": "none",
            "output": {"from": "/task/taskId"}, "task": {"as": "handle"}
        }),
    }
}

/// Stops a call with Ctrl-C while ob connects for the message that the binding names. The name
/// of the server leads somewhere after that. Gives how often the message came, and what ob said.
fn stopped(case: &Case) -> (usize, String) {
    let desk = tempfile::tempdir().unwrap();
    let desk = desk.path();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let url = format!("http://slow.test:{}/mcp", address.port());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (its, last, stalled) = (seen.clone(), case.last, desk.join(STALLED));
    thread::spawn(move || {
        for stream in listener.incoming() {
            let request = answer(stream.unwrap(), last, &stalled);
            its.lock().unwrap().push(request);
        }
    });
    let document = json!({
        "openbindings": "0.2.0", "operations": {"say": {}},
        "sources": {"notes": {"kind": crate::kinds::MCP_KIND,
            "data": {"server": {"url": url}, "revisions": [case.revision]}}},
        "bindings": {"say.notes": {"operation": "say", "source": "notes", "data": case.data}}
    });
    fs::write(desk.join("mine.obi.json"), document.to_string()).unwrap();
    let mut ob = Command::new(std::env::current_exe().unwrap());
    ob.args([
        "--exact",
        "mcp_transport::stops::ob",
        "--nocapture",
        "--quiet",
    ])
    .current_dir(desk)
    .env(
        ARGS,
        json!(["ob", "invoke", "mine.obi.json", "say"]).to_string(),
    )
    .env("COLUMNS", "1000")
    .env("OB_CONFIG_DIR", desk.join("config"))
    // Everything that goes on may come to its end, also on a slow computer.
    .env(crate::closings::TEST_SECONDS, "30")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
        ob.env_remove(key).env_remove(key.to_lowercase());
    }
    let mut ob = ob.spawn().unwrap();
    let began = Instant::now();
    while !desk.join(ASKED).exists() {
        if ob.try_wait().unwrap().is_some() || began.elapsed() > Duration::from_secs(20) {
            let (took, seen) = (began.elapsed(), seen.lock().unwrap().clone());
            never_asked(ob, case, took, &seen);
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(presses_ctrl_c(&ob));
    // Nothing shows from outside that ob has heard it.
    thread::sleep(Duration::from_secs(1));
    fs::remove_file(desk.join(STALLED)).unwrap();
    let end = ob.wait_with_output().unwrap();
    let said = String::from_utf8(end.stderr).unwrap();
    assert_eq!(end.status.code(), Some(130), "{said}");
    // The server takes one connection after the other, so with the answer to this one it has
    // noted all that ob sent.
    let mut own = TcpStream::connect(address).unwrap();
    own.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    own.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
    assert_ne!(own.read(&mut [0]).unwrap(), 0);
    let seen = seen.lock().unwrap();
    let is_bound = |name: &&Option<String>| name.as_deref() == Some(case.name);
    (seen.iter().filter(is_bound).count(), said)
}
fn presses_ctrl_c(ob: &Child) -> bool {
    // SAFETY: this is a process of this test, and nobody has waited for it.
    unsafe { libc::kill(ob.id().try_into().unwrap(), libc::SIGINT) == 0 }
}
/// Tells why ob did not come as far as the connection for the message that the binding names.
/// One that still runs is stopped, and then says itself how far it came.
fn never_asked(mut ob: Child, case: &Case, took: Duration, seen: &[Option<String>]) -> ! {
    let ended = ob.try_wait().unwrap();
    if ended.is_none() {
        // The second one ends the wait for what ob closes.
        for _ in 0..2 {
            presses_ctrl_c(&ob);
            thread::sleep(Duration::from_secs(1));
        }
        let _ = ob.kill();
    }
    let end = ob.wait_with_output().unwrap();
    panic!(
        "{} of {}: after {took:?} ob had not asked for the name again. By itself it ended with {ended:?}, and in all with {:?}.\nThe server got {seen:?}, where None is a connection without a request.\nstandard error: {}\nstandard output: {}",
        case.name,
        case.revision,
        end.status,
        String::from_utf8_lossy(&end.stderr),
        String::from_utf8_lossy(&end.stdout),
    );
}

/// Nothing that the binding names goes out after the call was stopped, and ob says so. There is
/// no notice among the cases, because ob can send none for a binding: it declares no `roots`,
/// and answers no question of a server that a report could be about.
#[test]
#[ignore = "requires a loopback listener"]
fn a_call_that_is_stopped_while_ob_connects_is_told_as_it_ended() {
    for case in [plain(), task()] {
        let (arrived, said) = stopped(&case);
        assert_eq!(arrived, 0, "{}: {said}", case.name);
        assert!(said.contains("was not sent"), "{}: {said}", case.name);
        assert!(
            !said.contains("may have taken effect"),
            "{}: {said}",
            case.name
        );
    }
}
