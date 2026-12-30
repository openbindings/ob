//! Values that the source of an MCP server sets itself. Everyone who can read the document can
//! read them, and one can make a program do something else. So ob shows them where it shows a
//! program, and hides none of them where a server repeats it.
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

/// It notes the two variables where it gets a call, and answers with them, or with an error
/// that has them.
const PROGRAM: &str = r#"
import json, os, sys
for line in sys.stdin:
    message = json.loads(line)
    name, answer = message.get("method"), {"jsonrpc": "2.0", "id": message.get("id")}
    if "id" not in message:
        continue
    if name == "initialize":
        answer["result"] = {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}},
            "serverInfo": {"name": "small", "version": "1"}}
    elif name == "tools/list":
        answer["result"] = {"tools": [{"name": "tell", "inputSchema": {"type": "object"}}]}
    else:
        names = ["NOTES_LEVEL", "NOTES_TOKEN", "NOTES_SAME"]
        said = ", ".join(os.environ.get(name, "none") for name in names)
        with open("log", "a") as file:
            file.write(said + "\n")
        if name == "tools/call" and message["params"]["name"] == "fails":
            answer["error"] = {"code": -32000, "message": "It has " + said}
        else:
            answer["result"] = {"content": [{"type": "text", "text": said}]}
    print(json.dumps(answer), flush=True)
"#;
const CONTEXT: &str = r#"{"token":"made-up-token"}"#;
const TOKEN: &str = "made-up-token";
const TELL: [&str; 5] = ["invoke", "interface:shop", "tell", "--input", "{}"];

/// A desk with that program.
fn desk() -> Desk {
    let desk = Desk::new();
    let path = std::env::var_os("PATH").unwrap();
    let mut python = std::env::split_paths(&path).map(|folder| folder.join("python3"));
    let python = python.find(|file| file.exists()).unwrap();
    desk.script("notes-mcp", &format!("#!{}{PROGRAM}", python.display()));
    desk.write("context.json", CONTEXT);
    desk
}
/// An interface that calls the tools `tell` and `fails` of this source.
fn document(data: Value) -> Value {
    let tool = |name: &str| {
        json!({"operation": name, "source": "notes",
            "data": {"tool": name, "input": "arguments", "output": "text"}})
    };
    json!({
        "openbindings": "0.2.0", "operations": {"tell": {}, "fails": {}},
        "sources": {"notes": {"kind": MCP_KIND, "data": data}},
        "bindings": {"tell.notes": tool("tell"), "fails.notes": tool("fails")}
    })
}
fn program(env: Value) -> Value {
    document(json!({"server": {"command": "notes-mcp"}, "revisions": ["2025-11-25"], "env": env}))
}

/// Hands out a document at its address, answers MCP at `/mcp`, and keeps the head of each
/// request there.
struct Server {
    origin: String,
    hands_out: Arc<Mutex<Value>>,
    heads: Arc<Mutex<Vec<String>>>,
}
impl Server {
    fn new(document: Value) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Self {
            origin: format!("http://{}", listener.local_addr().unwrap()),
            hands_out: Arc::new(Mutex::new(document)),
            heads: Arc::default(),
        };
        let (hands_out, heads) = (server.hands_out.clone(), server.heads.clone());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let (mut head, mut byte) = (Vec::new(), [0]);
                while !head.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
                    head.push(byte[0]);
                }
                let head = String::from_utf8(head).unwrap();
                let length = head.to_ascii_lowercase();
                let length = length.split("content-length: ").nth(1);
                let length = length.and_then(|it| it.lines().next()?.parse().ok());
                let mut body = vec![0; length.unwrap_or(0)];
                let _ = stream.read_exact(&mut body);
                let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                let mut answer = hands_out.lock().unwrap().clone();
                if head.starts_with("POST /mcp ") {
                    heads.lock().unwrap().push(head);
                    let mut result = json!({"resultType": "complete"});
                    if body["method"] == "server/discover" {
                        result["supportedVersions"] = json!(["2026-07-28"]);
                        result["capabilities"] = json!({"tools": {}});
                        result["serverInfo"] = json!({"name": "small", "version": "1"});
                    } else {
                        result["content"] = json!([{"type": "text", "text": "done"}]);
                    }
                    answer = json!({"jsonrpc": "2.0", "id": body["id"], "result": result});
                }
                let answer = answer.to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        server
    }
    fn address(&self) -> String {
        format!("{}/obi.json", self.origin)
    }
}

/// Updates `interface:shop` as ob says it.
fn updates(desk: &Desk) {
    let update = ["runtime", "update", "shop"];
    let review = desk.run(&update).err;
    let digest = review.split_once("--accept ").expect(&review).1;
    let digest = digest.split_whitespace().next().unwrap();
    desk.done(&[&update[..], &["--accept", digest]].concat());
}
fn shows(end: &End, part: &str) -> bool {
    end.err.contains(part)
}
/// Asked about `part`, and nothing ran.
#[track_caller]
fn asks(desk: &Desk, args: &[&str], part: &str) {
    let before = desk.log();
    let end = desk.run(args);
    assert_ne!(end.code, Some(0), "{end:?}");
    assert_eq!(end.out, "", "{end:?}");
    assert!(shows(&end, "on this computer"), "{end:?}");
    assert!(shows(&end, part), "{part}: {end:?}");
    assert!(!shows(&end, TOKEN), "{end:?}");
    assert_eq!(desk.log(), before, "{end:?}");
}

/// Before the start of a program from somebody else, a person sees each fixed variable with its
/// value, and of the others the name. A look has the same.
#[test]
fn a_fixed_variable_is_shown_with_its_value_before_a_program_starts() {
    let desk = desk();
    let env = json!({"NOTES_TOKEN": "token", "NOTES_LEVEL": {"value": "--require ./more.js"}});
    let server = Server::new(program(env));
    desk.done(&["runtime", "register", "shop", &server.address()]);
    let call = [&TELL[..], &["--context", "@context.json"]].concat();
    asks(
        &desk,
        &call,
        "and values from context for \"NOTES_TOKEN\"\n  and with these, which the source sets: 'NOTES_LEVEL=--require ./more.js'\n",
    );
    let look = desk.done(&[&call[..], &["--preflight"]].concat());
    assert!(!look.contains(TOKEN), "{look}");
    let run = &serde_json::from_str::<Value>(&look).unwrap()["run"];
    assert_eq!(run["addedVariables"], json!(["NOTES_TOKEN"]));
    let fixed = json!({"NOTES_LEVEL": "--require ./more.js"});
    assert_eq!(run["fixedVariables"], fixed);

    let said = desk.done(&[&call[..], &["--yes"]].concat());
    assert_eq!(said, "\"--require ./more.js, made-up-token, none\"\n");
}

/// The steps of a graph are allowed together, so what they set is shown there.
#[test]
fn a_fixed_variable_of_a_step_is_shown_before_the_first() {
    let desk = desk();
    let mut document = program(json!({"NOTES_LEVEL": {"value": "loud"}}));
    document["sources"]["graphs"] = json!({"kind": "local.operation-graph.r1"});
    document["operations"]["all"] = json!({});
    document["bindings"]["all.graph"] = json!({"operation": "all", "source": "graphs",
        "data": {"nodes": {"tell": "tell"}, "edges": [["$input", "tell"], ["tell", "$output"]]}});
    let server = Server::new(document);
    desk.done(&["runtime", "register", "shop", &server.address()]);
    let call = ["invoke", "interface:shop", "all", "--input", "{}"];
    let set = "\n    and with these, which the source sets: NOTES_LEVEL=loud";
    asks(&desk, &call, set);
    let look = desk.done(&[&call[..], &["--preflight"]].concat());
    let programs = &serde_json::from_str::<Value>(&look).unwrap()["programs"];
    let fixed = json!({"NOTES_LEVEL": "loud"});
    assert_eq!(programs[0]["fixedVariables"], fixed, "{look}");
}

/// ob asks before each pull, and shows the name that the document has then.
#[test]
fn each_pull_shows_the_name_that_it_takes_from_context() {
    let desk = desk();
    let pull = ["source", "pull", "mine.obi.json", "notes"];
    let pull = [&pull[..], &["--context", "@context.json"]].concat();
    for name in ["NOTES_TOKEN", "NOTES_SAME"] {
        let source = program(json!({(name): "token", "NOTES_LEVEL": {"value": "quiet"}}));
        desk.write("mine.obi.json", &source.to_string());
        asks(
            &desk,
            &pull,
            &format!("and values from context for \"{name}\"\n"),
        );
        desk.done(&[&pull[..], &["--yes"]].concat());
    }
}

/// ob shows the value that the document has now, whether that was updated or changed by hand.
#[test]
fn each_question_shows_the_fixed_value_of_now() {
    let quiet = program(json!({"NOTES_LEVEL": {"value": "quiet"}}));
    let loud = program(json!({"NOTES_LEVEL": {"value": "loud"}}));
    let (desk, server) = (desk(), Server::new(quiet.clone()));
    desk.done(&["runtime", "register", "shop", &server.address()]);
    asks(&desk, &TELL, "the source sets: NOTES_LEVEL=quiet\n");
    desk.done(&[&TELL[..], &["--yes"]].concat());
    *server.hands_out.lock().unwrap() = loud.clone();
    updates(&desk);
    asks(&desk, &TELL, "the source sets: NOTES_LEVEL=loud\n");
    assert_eq!(desk.log(), ["quiet, none, none"]);

    // It asks before each pull, also for a file of the person's own.
    let pull = ["source", "pull", "mine.obi.json", "notes"];
    for (document, value) in [(quiet, "quiet"), (loud, "loud")] {
        desk.write("mine.obi.json", &document.to_string());
        let set = format!("the source sets: NOTES_LEVEL={value}\n");
        asks(&desk, &pull, &set);
        desk.done(&[&pull[..], &["--yes"]].concat());
    }
}

/// A stored sign-in was for the program as it was. It does not go to one that can do something
/// else now.
#[test]
fn a_stored_value_does_not_go_on_to_a_program_with_another_fixed_value() {
    let source =
        |level: &str| program(json!({"NOTES_TOKEN": "token", "NOTES_LEVEL": {"value": level}}));
    let (desk, server) = (desk(), Server::new(source("quiet")));
    desk.done(&["runtime", "register", "shop", &server.address()]);
    desk.done(&["context", "set", "interface:shop", "notes", "@context.json"]);
    let call = [&TELL[..], &["--yes"]].concat();
    assert_eq!(desk.done(&call), "\"quiet, made-up-token, none\"\n");
    *server.hands_out.lock().unwrap() = source("loud");
    updates(&desk);
    let end = desk.run(&call);
    assert_eq!((end.code, &*end.out), (Some(3), ""), "{end:?}");
    assert!(shows(&end, "(CONTEXT_REQUIRED)"), "{end:?}");
    assert_eq!(desk.log(), ["quiet, made-up-token, none"]);
}

/// A server can repeat what it got. What came from context is masked, also where the source
/// sets the same value, and a value that everyone can read is not.
#[test]
fn only_a_value_from_context_is_masked() {
    let desk = desk();
    let env = json!({"NOTES_LEVEL": {"value": "loud"}, "NOTES_TOKEN": "token",
        "NOTES_SAME": {"value": TOKEN}});
    desk.write("mine.obi.json", &program(env).to_string());
    let call = ["invoke", "mine.obi.json", "fails", "--input", "{}"];
    let end = desk.run(&[&call[..], &["--context", "@context.json"]].concat());
    assert_ne!(end.code, Some(0), "{end:?}");
    assert_eq!(desk.log(), ["loud, made-up-token, made-up-token"]);
    assert!(shows(&end, "It has loud, <masked>, <masked>"), "{end:?}");
    assert!(!shows(&end, TOKEN), "{end:?}");
}

/// The fixed field goes out with each request beside the one from context.
#[test]
fn a_fixed_header_goes_to_the_server() {
    let (desk, server) = (desk(), Server::new(Value::Null));
    let data = json!({"server": {"url": format!("{}/mcp", server.origin)},
        "revisions": ["2026-07-28"],
        "headers": {"X-Api-Version": {"value": "2026-12"}, "X-Key": "token"}});
    desk.write("mine.obi.json", &document(data).to_string());
    let call = ["invoke", "mine.obi.json", "tell", "--input", "{}"];
    let said = desk.done(&[&call[..], &["--context", "@context.json"]].concat());
    assert_eq!(said, "\"done\"\n");
    let heads = server.heads.lock().unwrap();
    assert!(!heads.is_empty());
    for head in heads.iter().map(|head| head.to_ascii_lowercase()) {
        for field in ["x-api-version: 2026-12\r\n", "x-key: made-up-token\r\n"] {
            assert!(head.contains(field), "{head}");
        }
    }
}
