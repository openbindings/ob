//! What the kind tells ob before the last request of a call, and is not the reason for how that
//! one ended. A server of 2026-07-28 refuses a call without the header fields that its tool asks
//! for, and the call is then made once more with them. A call that should become a task and
//! cannot is made as an ordinary one.
#![cfg(unix)]
use openbindings_cli::kinds::MCP_KIND;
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

const REFUSAL: &str = "answered with JSON-RPC error -32020: \"Region is missing\"";
const NO_ANSWER: &str = "gave no answer that ob could read";
const SECOND: &str = "For a second call ob took the header fields that this tool asks for now";
const CHECK: &str = "ob source pull shop.obi.json shop --check";

/// What the server does.
#[derive(Clone, Copy, PartialEq)]
enum Server {
    Answers,
    HiddenExtra,
    /// These three get the call with its field.
    EndsTheConnection,
    GivesBareStatus,
    GivesAnotherError,
    /// These two get no call with the field. The first has its listing elsewhere.
    LeadsElsewhere,
    ReportsProgress,
    /// It has the listing, and is gone before the second call.
    Leaves,
}
use Server::*;

/// Calls the tool `sell`, with `more` in the data of the binding. Gives the end and the methods
/// that the server got.
fn call(more: Value, server: Server) -> (End, Vec<String>) {
    call_of("shop.obi.json", more, server)
}
/// The same through the shortcut to that file.
fn call_of(document: &str, more: Value, server: Server) -> (End, Vec<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let methods = seen.clone();
    thread::spawn(move || {
        let mut token = Value::Null;
        let mut listener = Some(listener);
        while let Some((mut stream, _)) = listener.as_ref().map(|it| it.accept().unwrap()) {
            let (mut head, mut byte) = (Vec::new(), [0]);
            while !head.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
                head.push(byte[0]);
            }
            let head = String::from_utf8(head).unwrap().to_ascii_lowercase();
            let length = head.split("content-length: ").nth(1);
            let length = length.and_then(|it| it.lines().next()?.parse().ok());
            let mut body = vec![0; length.unwrap_or(0)];
            let _ = stream.read_exact(&mut body);
            let body: Value = serde_json::from_slice(&body).unwrap_or_default();
            let method = body["method"].as_str().unwrap_or_default();
            methods.lock().unwrap().push(method.to_owned());
            let mut answer = json!({"jsonrpc": "2.0", "id": body["id"]});
            let mut status = "200 OK";
            let mut more = "";
            let mut progress = String::new();
            match method {
                "server/discover" => {
                    answer["result"] = json!({"resultType": "complete",
                        "supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}},
                        "serverInfo": {"name": "small", "version": "1"}});
                }
                "tools/list" if server == LeadsElsewhere => {
                    status = "307 Temporary Redirect";
                    more = "location: http://127.0.0.1:9/secret\r\n";
                }
                "tools/list" => {
                    if server == Leaves {
                        listener = None;
                    }
                    if server == ReportsProgress {
                        let told = json!({"jsonrpc": "2.0", "method": "notifications/progress",
                            "params": {"progressToken": token, "progress": 1}});
                        progress = format!("data: {told}\n\n");
                    }
                    let region = json!({"type": "string", "x-mcp-header": "Region"});
                    answer["result"] = json!({"resultType": "complete", "ttlMs": 0,
                        "cacheScope": "private", "tools": [{"name": "sell",
                        "inputSchema": {"type": "object", "properties": {"region": region}}}]});
                    if server == HiddenExtra {
                        answer["result"]["tools"][0]["outputSchema"] = json!({
                            "type": "object", "properties": {"count": {"type": "integer"}},
                            "required": ["count"], "additionalProperties": false
                        });
                    }
                }
                _ if !head.contains("\r\nmcp-param-region: eu\r\n") => {
                    status = "400 Bad Request";
                    token = body["params"]["_meta"]["progressToken"].clone();
                    answer["error"] = json!({"code": -32020, "message": "Region is missing"});
                }
                _ if server == GivesBareStatus => status = "500 Internal Server Error",
                _ if server == GivesAnotherError => {
                    answer["error"] = json!({"code": -32603, "message": "sold out"});
                }
                _ if server == HiddenExtra => {
                    answer["result"] = json!({"resultType": "complete",
                        "content": [{"type": "text", "text": "sold"}],
                        "structuredContent": {"count": 1, "extra": "PRIVATE"}});
                }
                _ if server == Answers => {
                    answer["result"] = json!({"resultType": "complete",
                        "content": [{"type": "text", "text": "sold"}]});
                }
                _ => continue,
            }
            let has_body = answer.get("result").or(answer.get("error")).is_some();
            let (kind, answer) = match has_body {
                false => ("application/json", String::new()),
                true if progress.is_empty() => ("application/json", answer.to_string()),
                true => ("text/event-stream", format!("{progress}data: {answer}\n\n")),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n{more}\r\n{answer}",
                answer.len()
            );
        }
    });
    let mut data = json!({"tool": "sell", "input": "arguments", "output": "text"});
    let more = more.as_object().unwrap().clone();
    data.as_object_mut().unwrap().extend(more);
    let desk = Desk::new();
    let interface = json!({
        "openbindings": "0.2.0", "operations": {"sell": {}},
        "sources": {"shop": {"kind": MCP_KIND,
            "data": {"server": {"url": url}, "revisions": ["2026-07-28"]}}},
        "bindings": {"sell.shop": {"operation": "sell", "source": "shop", "data": data}}
    });
    desk.write("shop.obi.json", &interface.to_string());
    if document == "orders" {
        desk.done(&["shortcut", "add", "orders", "shop.obi.json"]);
    }
    let input = r#"{"region":"eu"}"#;
    let end = desk.run(&["invoke", document, "sell", "--input", input]);
    let methods = seen.lock().unwrap().clone();
    (end, methods)
}
const SENT: [&str; 4] = ["server/discover", "tools/call", "tools/list", "tools/call"];

/// Both spellings reach the same editable file and support the same correction.
#[test]
fn a_corrected_call_succeeds_and_ob_says_what_to_do() {
    for document in ["shop.obi.json", "orders"] {
        let (end, methods) = call_of(document, json!({}), Answers);
        assert_eq!(methods, SENT, "{end:?}");
        assert_eq!((end.code, &*end.out), (Some(0), "\"sold\"\n"), "{end:?}");
        assert!(end.err.contains(REFUSAL), "{end:?}");
        assert!(end.err.contains(SECOND), "{end:?}");
        assert!(
            end.err.contains(CHECK)
                || end.err.contains("ob source pull orders shop --check")
                || end.err.contains("/shop.obi.json shop --check"),
            "{end:?}"
        );
        assert!(end.err.contains("source pull"), "{end:?}");
    }
}

/// No sentence says that the second call went out, or that ob never reached the server.
#[test]
fn a_second_call_that_cannot_connect_is_told_as_one() {
    let (end, methods) = call(json!({}), Leaves);
    assert_eq!(methods, SENT[..3], "{end:?}");
    assert_eq!((end.code, &*end.out), (Some(3), ""), "{end:?}");
    for said in [
        REFUSAL,
        SECOND,
        "did not reach the server for that second call",
    ] {
        assert!(end.err.contains(said), "{said}: {end:?}");
    }
    assert!(!end.err.contains("may have taken effect"), "{end:?}");
}

#[test]
fn a_refusal_before_the_last_request_is_not_the_reason_for_its_end() {
    for (server, reason) in [
        (EndsTheConnection, NO_ANSWER),
        (GivesBareStatus, "status 500"),
    ] {
        let (end, methods) = call(json!({}), server);
        assert_eq!(methods, SENT, "{end:?}");
        assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
        gives_first(&end, reason, REFUSAL);
        assert!(end.err.contains(SECOND), "{end:?}");
    }
}

#[test]
fn an_error_after_the_corrected_call_is_the_reason() {
    let (end, methods) = call(json!({}), GivesAnotherError);
    assert_eq!(methods, SENT, "{end:?}");
    assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
    assert!(end.err.contains("-32603: \"sold out\""), "{end:?}");
    assert!(!end.err.contains(REFUSAL), "{end:?}");
}

/// The call is refused for its fields, and ob says why it could not learn the right ones.
#[test]
fn a_listing_that_leads_elsewhere_is_named_and_no_call_repeated() {
    let (end, methods) = call(json!({}), LeadsElsewhere);
    assert_eq!(methods, SENT[..3], "{end:?}");
    assert_ne!(end.code, Some(0), "{end:?}");
    for said in [
        "the header fields do not agree",
        " redirects tools/list to http://127.0.0.1:9, and ob does not follow it there, since nobody has allowed that address",
    ] {
        assert!(end.err.contains(said), "{said}: {end:?}");
    }
    assert!(!end.err.contains("secret"), "{end:?}");
    assert!(!end.err.contains(SECOND), "{end:?}");
}

/// The server refused the call, and then the tool reports from it. Nobody knows what it did, so ob
/// calls it no second time and says that it may have done something.
#[test]
fn a_refused_call_that_reports_progress_may_have_taken_effect() {
    let progress = json!({"notification": "notifications/progress", "from": "/params/progress"});
    let (end, methods) = call(json!({"emit": [progress]}), ReportsProgress);
    assert_eq!(methods, SENT[..3], "{end:?}");
    assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
    assert!(end.err.contains("may have taken effect"), "{end:?}");
    assert!(end.err.contains(REFUSAL), "{end:?}");
    assert!(!end.err.contains(SECOND), "{end:?}");
}

#[test]
fn that_a_call_became_no_task_is_not_the_reason_for_its_end() {
    let more = json!({"parameterHeaders": {"Region": "/region"}, "task": {"as": "follow"}});
    let (end, methods) = call(more, EndsTheConnection);
    assert_eq!(methods, SENT[..2], "{end:?}");
    assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
    gives_first(&end, NO_ANSWER, "as an ordinary one and not as a task");
}

/// What came before is told after the reason.
#[track_caller]
fn gives_first(end: &End, reason: &str, earlier: &str) {
    let reason = end.err.find(reason);
    assert!(reason.is_some(), "{end:?}");
    assert!(reason < end.err.find(earlier), "{end:?}");
}

/// The selected integer is valid, but the result of this tool violates its declaration.
/// A reported success may have effects. A schema failure never warrants another call.
#[test]
fn a_corrected_call_checks_the_entire_structured_success_before_projection() {
    let (end, methods) = call(json!({"output": {"member": "count"}}), HiddenExtra);
    assert_eq!(methods, SENT, "{end:?}");
    assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
    assert!(end.err.contains("does not satisfy"), "{end:?}");
    assert!(end.err.contains("may have taken effect"), "{end:?}");
    assert!(!end.err.contains("PRIVATE"), "{end:?}");
}
