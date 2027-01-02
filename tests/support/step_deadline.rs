//! How long ob waits for an answer that begins late: the same alone, as a step, and as a step
//! of a graph within a graph.
use super::invoke::TEST_ANSWER_MS;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

/// What ob is to do in the program of this test.
const ARGS: &str = "OB_TEST_STEP_ARGS";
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

/// Answers one request over HTTP or MCP. What the operation asks for comes `late`, or never.
fn answer(mut stream: TcpStream, late: Option<Duration>) -> Option<()> {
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
    let is_http = head.starts_with("get /slow ");
    if is_http || body["method"] == "tools/call" {
        let Some(late) = late else {
            // Until the other side leaves.
            let _ = stream.read(&mut byte);
            return None;
        };
        thread::sleep(late);
    }
    let result = match body["method"].as_str() {
        Some("initialize") => json!({
            "protocolVersion": "2025-11-25", "capabilities": {"tools": {}},
            "serverInfo": {"name": "small", "version": "1"}
        }),
        Some("tools/list") => {
            json!({"tools": [{"name": "slow", "inputSchema": {"type": "object"}}]})
        }
        Some("tools/call") => json!({"content": [{"type": "text", "text": "done"}]}),
        _ => Value::Null,
    };
    let (status, body) = match (&result, is_http) {
        (_, true) => ("200 OK", "\"done\"".to_owned()),
        (Value::Null, _) if head.starts_with("get") => ("405 Method Not Allowed", String::new()),
        (Value::Null, _) => ("202 Accepted", String::new()),
        _ => {
            let all = json!({"jsonrpc": "2.0", "id": body["id"], "result": result});
            ("200 OK", all.to_string())
        }
    };
    let length = body.len();
    write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}"
    )
    .ok()
}

/// Calls each operation with these options, and gives its status, output and messages.
fn ends(late: Option<Duration>, options: &[&str]) -> Vec<(String, Option<i32>, String, String)> {
    let desk = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            thread::spawn(move || answer(stream.unwrap(), late));
        }
    });
    let ok = json!({"200": {"description": "d", "content": {"application/json": {}}}});
    let mut document = json!({
        "openbindings": "0.2.0", "operations": {},
        "sources": {
            "http": {"kind": openbindings_openapi::KIND_31, "data": {"document": {
                "openapi": "3.1.0", "info": {"title": "t", "version": "1"},
                "servers": [{"url": origin}],
                "paths": {"/slow": {"get": {"responses": ok}}}
            }}},
            "mcp": {"kind": crate::kinds::MCP_KIND, "data": {
                "server": {"url": format!("{origin}/mcp")}, "revisions": ["2025-11-25"]
            }},
            "graphs": {"kind": super::KIND}
        },
        "bindings": {}
    });
    let mut bind = |operation: &str, source: &str, data: Value| {
        document["operations"][operation] = json!({});
        document["bindings"][format!("{operation}.{source}")] =
            json!({"operation": operation, "source": source, "data": data});
    };
    let around = |step: &str| json!({"nodes": {"it": {"operation": step}}, "edges": [["$input", "it"], ["it", "$output"]]});
    bind("http", "http", json!({"path": "/slow", "method": "get"}));
    let tool = json!({"tool": "slow", "input": "none", "output": "text"});
    bind("mcp", "mcp", tool);
    let mut operations = Vec::new();
    for kind in ["http", "mcp"] {
        let (step, within) = (format!("{kind}-step"), format!("{kind}-within"));
        bind(&step, "graphs", around(kind));
        bind(&within, "graphs", around(&step));
        operations.extend([kind.to_owned(), step, within]);
    }
    fs::write(desk.path().join("it.obi.json"), document.to_string()).unwrap();
    let end = |operation: String| {
        let args = [&["ob", "invoke", "it.obi.json", &*operation], options].concat();
        let mut ob = Command::new(std::env::current_exe().unwrap());
        ob.args(["--exact", "service::graph::step_deadline::ob"])
            .args(["--nocapture", "--quiet"])
            .current_dir(desk.path())
            .env(ARGS, json!(args).to_string())
            .env(TEST_ANSWER_MS, "300")
            .env("COLUMNS", "1000")
            .env("OB_CONFIG_DIR", desk.path().join("config"))
            .stdin(Stdio::null());
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
            ob.env_remove(key).env_remove(key.to_lowercase());
        }
        let end = ob.output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        // The program of the test says first what it runs.
        let out = text(end.stdout);
        let out = out.trim_start().strip_prefix("running 1 test\n").unwrap();
        (operation, end.status.code(), out.into(), text(end.stderr))
    };
    operations.into_iter().map(end).collect()
}

const LATE: Option<Duration> = Some(Duration::from_millis(1200));

#[test]
fn a_step_waits_for_an_answer_as_long_as_the_caller_of_the_graph_does() {
    for (operation, code, out, err) in ends(LATE, &["--timeout", "60s"]) {
        assert_eq!(
            (code, out.trim()),
            (Some(0), "\"done\""),
            "{operation}: {err}"
        );
    }
}

#[test]
fn without_a_deadline_each_call_has_the_same_limit_for_an_answer() {
    for (operation, code, out, err) in ends(LATE, &[]) {
        assert_eq!((code, out.trim()), (Some(1), ""), "{operation}: {err}");
        assert!(!err.contains("deadline for the call"), "{operation}: {err}");
    }
}

const PASSED: &str = "the 5s deadline for the call passed";
/// The end is that of the graph, also where a step had waited longer than its own limit.
#[test]
fn a_deadline_that_passes_in_a_step_ends_the_graph() {
    for (operation, code, out, err) in ends(None, &["--timeout", "5s"]) {
        assert_eq!((code, out.trim()), (Some(1), ""), "{operation}: {err}");
        assert!(err.contains(PASSED), "{operation}: {err}");
    }
    for (operation, code, _, err) in ends(None, &["--timeout", "5s", "-F", "json"]) {
        assert_eq!(code, Some(1), "{operation}: {err}");
        let error = err
            .lines()
            .find_map(|line| serde_json::from_str::<Value>(line).ok());
        let error = error.unwrap_or_else(|| panic!("{operation}: {err}"));
        let message = error["message"].as_str().unwrap_or_default();
        assert!(message.contains(PASSED), "{operation}: {err}");
    }
}
