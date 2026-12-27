//! A tool that its publisher distributes as an OBI: commands on this computer,
//! a service, and `deploy`, which is a graph of both. `ob` knows nothing of the
//! publisher. The service and the program keep their own records of what they
//! were asked.
#![cfg(unix)]
use openbindings_openapi::KIND_31;
use serde_json::{Value, json};
use std::{
    io::Write,
    net::TcpListener,
    process::Stdio,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

#[path = "support/desk.rs"]
mod desk;
#[path = "support/http_request.rs"]
mod http_request;
use desk::{Desk, End};
use http_request::Request;

/// `check` reads a file. `approve` asks the person, who has answered in a file
/// here, and gives back what it was asked after a yes, or `false`.
const HARBOR: &str = r#"#!/bin/sh
here=$(dirname "$0")
echo "$1" >> "$here/log"
case "$1" in
  check)
    [ -s "$3" ] || { echo "$3 is empty" >&2; exit 3; }
    printf '{"service":"%s","digest":"%s"}' "$2" "$(cksum < "$3" | tr ' ' -)" ;;
  approve)
    [ ! -f "$here/meanwhile" ] || . "$here/meanwhile"
    [ -f "$here/answer" ] || { echo "nobody answered" >&2; exit 4; }
    if [ "$(cat "$here/answer")" = yes ]; then cat; else echo false; fi ;;
  same) cat ;;
esac
"#;
const USAGE: &str = r#"
bin "harbor"
cmd "check" help="Check a release file" { arg "<service>"; arg "<file>"; }
cmd "approve" help="Ask a person about a release, and give it back after a yes" { }
cmd "same" help="Give back what it gets" { }
"#;

fn obi(origin: &str) -> Value {
    let service =
        json!([{"name": "service", "in": "path", "required": true, "schema": {"type": "string"}}]);
    let answer =
        json!({"200": {"description": "Done", "content": {"application/json": {"schema": {}}}}});
    let digest =
        json!({"name": "digest", "in": "query", "required": true, "schema": {"type": "string"}});
    let mut plan = json!({"operationId": "plan", "parameters": service, "responses": answer});
    plan["parameters"]
        .as_array_mut()
        .unwrap()
        .push(digest.clone());
    let mut verify = plan.clone();
    verify["operationId"] = json!("verify");
    let write = json!({
        "operationId": "write", "parameters": service, "responses": answer, "security": [{"key": []}],
        "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object"}}}}
    });
    let api = json!({
        "openapi": "3.1.0", "info": {"title": "Harbor", "version": "1"},
        "servers": [{"url": origin}],
        "components": {"securitySchemes": {"key": {"type": "apiKey", "in": "header", "name": "X-Key"}}},
        "paths": {
            "/services/{service}/plan": {"get": plan},
            "/services/{service}/check": {"get": verify},
            "/services/{service}": {"put": write}
        }
    });
    let filter = |command: &str, output: &str| {
        json!({"command": command, "input": "{'stdin': $}", "stdinFraming": "json",
            "stdoutFraming": "json", "output": output})
    };
    let with_digest = "{'path': {'service': service}, 'query': {'digest': digest}}";
    json!({
        "openbindings": "0.2.0",
        "name": "Harbor",
        "operations": {
            "deploy": {"description": "Puts a release in place, after a person has agreed, and checks it."},
            "checkRelease": {}, "planRelease": {}, "keepChange": {}, "approve": {},
            "writeRelease": {}, "verifyRelease": {}
        },
        "sources": {
            "cli": {"kind": "local.usage-7.7.r1", "data": {"document": USAGE}},
            "api": {"kind": KIND_31, "data": {"document": api}},
            "graphs": {"kind": "local.operation-graph.r1"}
        },
        "bindings": {
            "deploy.graph": {"operation": "deploy", "source": "graphs", "data": {
                "nodes": {
                    "check": "checkRelease", "plan": "planRelease", "compare": "keepChange",
                    "approve": "approve", "write": "writeRelease", "verify": "verifyRelease"
                },
                "edges": [
                    ["$input", "check"], ["check", "plan"], ["plan", "compare"],
                    ["compare", "approve"], ["approve", "write"], ["write", "verify"],
                    ["verify", "$output"]
                ]
            }},
            "checkRelease.cli": {"operation": "checkRelease", "source": "cli", "data": {
                "command": "check", "stdoutFraming": "json",
                "input": {"args": {"service": "service", "file": "file"}}
            }},
            // A release that is in place already goes no further.
            "keepChange.cli": {"operation": "keepChange", "source": "cli",
                "data": filter("same", "digest != current ? $")},
            "approve.cli": {"operation": "approve", "source": "cli", "data": filter("approve", "$ ? $")},
            "planRelease.api": {"operation": "planRelease", "source": "api", "data": {
                "path": "/services/{service}/plan", "method": "get", "input": with_digest}},
            "writeRelease.api": {"operation": "writeRelease", "source": "api", "data": {
                "path": "/services/{service}", "method": "put",
                "input": "{'path': {'service': service}, 'body': {'digest': digest, 'was': current}}"}},
            "verifyRelease.api": {"operation": "verifyRelease", "source": "api", "data": {
                "path": "/services/{service}/check", "method": "get", "input": with_digest}}
        }
    })
}

/// What the service was asked, and which release of a service it has.
#[derive(Default)]
struct Harbor {
    asked: Vec<String>,
    current: Option<String>,
    /// It answers that a release does not work.
    broken: bool,
}
fn service(key: &'static str) -> (String, Arc<Mutex<Harbor>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let harbor = Arc::new(Mutex::new(Harbor::default()));
    let state = harbor.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let request = Request::read(&stream);
            let mut state = state.lock().unwrap();
            let mut words = request.line.split(' ');
            let (method, target) = (words.next().unwrap(), words.next().unwrap());
            let (path, query) = target.split_once('?').unwrap_or((target, ""));
            let digest = query.strip_prefix("digest=").unwrap_or_default();
            let name = path.split('/').nth(2).unwrap();
            let what = path.split('/').nth(3).unwrap_or("release");
            state.asked.push(format!("{method} {name} {what}"));
            let (status, body) = match what {
                "plan" => {
                    let current = state.current.clone().unwrap_or("none".into());
                    (
                        200,
                        json!({"service": name, "digest": digest, "current": current}),
                    )
                }
                "check" if state.broken => (409, json!({"why": "it does not start"})),
                "check" => (
                    200,
                    json!({"service": name, "digest": digest, "works": true}),
                ),
                _ if request.field("x-key") != Some(key) => (401, json!({})),
                _ => {
                    let body: Value = serde_json::from_slice(&request.body).unwrap();
                    state.current = body["digest"].as_str().map(str::to_owned);
                    (200, json!({"service": name, "digest": body["digest"]}))
                }
            };
            let body = body.to_string();
            write!(
                stream,
                "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (origin, harbor)
}

/// A desk with the publisher's program and OBI, and a release.
fn desk(origin: &str) -> Desk {
    let desk = Desk::new();
    desk.script("harbor", HARBOR);
    desk.write("harbor.obi.json", &obi(origin).to_string());
    desk.write("release.txt", "one");
    desk.write("answer", "yes");
    desk
}
/// Registers it as `name`, with commands of that name, and signs in.
fn install(desk: &Desk, name: &str, origin: &str, key: &str) {
    desk.done(&["runtime", "register", name, "harbor.obi.json", "--at", name]);
    let context = json!({"credentials": {origin: {"key": key}}});
    desk.write("key.json", &context.to_string());
    desk.done(&[
        "context",
        "set",
        &format!("interface:{name}"),
        "api",
        "@key.json",
    ]);
}
const RELEASE: &str = r#"{"service":"web","file":"release.txt"}"#;
fn deploy(desk: &Desk, name: &str) -> End {
    desk.run(&["-F", "json", name, "deploy", "--input", RELEASE])
}
fn asked(harbor: &Mutex<Harbor>) -> Vec<String> {
    std::mem::take(&mut harbor.lock().unwrap().asked)
}
const ALL: [&str; 3] = ["GET web plan", "PUT web release", "GET web check"];

/// Under one name and then under another, so that nothing can depend on it.
#[test]
fn deploy_writes_once_after_a_yes_and_then_checks() {
    for name in ["harbor", "dock"] {
        let (origin, harbor) = service("k-1");
        let desk = desk(&origin);
        install(&desk, name, &origin, "k-1");
        let end = deploy(&desk, name);
        assert_eq!(end.code, Some(0), "{end:?}");
        let answer: Value = serde_json::from_str(&end.out).unwrap();
        assert_eq!(
            (&answer["service"], &answer["works"]),
            (&json!("web"), &json!(true))
        );
        assert_eq!(asked(&harbor), ALL);
        assert_eq!(desk.log(), ["check", "same", "approve"]);

        // The release is in place, so nobody is asked and nothing is written.
        let end = deploy(&desk, name);
        assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
        assert_eq!(asked(&harbor), ALL[..1]);
        assert_eq!(desk.log()[3..], ["check", "same"]);
    }
}

#[test]
fn deploy_writes_nothing_without_a_yes_or_without_what_it_needs() {
    let (origin, harbor) = service("k-1");
    let desk = desk(&origin);
    install(&desk, "harbor", &origin, "k-1");
    // A no is an answer. Nothing goes further.
    desk.write("answer", "no");
    let end = deploy(&desk, "harbor");
    assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
    assert_eq!(asked(&harbor), ALL[..1]);
    // Nobody answered.
    std::fs::remove_file(desk.path("answer")).unwrap();
    let end = deploy(&desk, "harbor");
    assert_eq!(
        (end.code, end.graph()["node"].as_str()),
        (Some(1), Some("approve"))
    );
    assert_eq!(asked(&harbor), ALL[..1]);
    // The file is not a release.
    desk.write("release.txt", "");
    let end = deploy(&desk, "harbor");
    assert_eq!(
        (end.code, end.graph()["node"].as_str()),
        (Some(1), Some("check"))
    );
    assert!(asked(&harbor).is_empty());
    desk.write("release.txt", "one");
    desk.write("answer", "yes");
    // The sign-in of the write is missing, which shows before the first step.
    let before = desk.log().len();
    desk.done(&["context", "remove", "interface:harbor", "api"]);
    let end = deploy(&desk, "harbor");
    assert_eq!(end.code, Some(3), "{end:?}");
    let error = end.json();
    assert_eq!(error["code"], "CONTEXT_REQUIRED");
    let needs = &error["challenge"]["schema"]["properties"]["nodes"];
    assert!(needs["properties"]["write"].is_object(), "{error}");
    assert!(asked(&harbor).is_empty() && desk.log().len() == before);
    assert_eq!(harbor.lock().unwrap().current, None);
}

#[test]
fn deploy_never_writes_again_after_a_check_that_fails() {
    let (origin, harbor) = service("k-1");
    harbor.lock().unwrap().broken = true;
    let desk = desk(&origin);
    install(&desk, "harbor", &origin, "k-1");
    let end = deploy(&desk, "harbor");
    assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
    let report = end.graph();
    assert_eq!(report["node"], "verify");
    assert_eq!(report["calls"]["write"], json!({"completed": 1}));
    assert_eq!(asked(&harbor), ALL);
}

/// Another version that sends the key elsewhere has to be reviewed, and until
/// then the one that is there goes on. What a person made stays when it goes.
#[test]
fn a_publisher_changes_only_what_is_the_publishers() {
    let (origin, harbor) = service("k-1");
    let (other, moved) = service("k-1");
    let desk = desk(&origin);
    install(&desk, "harbor", &origin, "k-1");
    desk.write("mine.obi.json", &obi(&origin).to_string());
    install(&desk, "mine", &origin, "k-1");
    desk.write("harbor.obi.json", &obi(&other).to_string());
    let review = desk.run(&["runtime", "update", "harbor", "harbor.obi.json"]);
    assert_eq!(review.code, Some(3), "{review:?}");
    assert_eq!(deploy(&desk, "harbor").code, Some(0));
    assert_eq!((asked(&harbor).len(), asked(&moved).len()), (3, 0));

    desk.done(&["runtime", "remove", "harbor"]);
    assert_ne!(deploy(&desk, "harbor").code, Some(0));
    assert!(asked(&harbor).is_empty());
    desk.write("release.txt", "two");
    assert_eq!(deploy(&desk, "mine").code, Some(0));
    assert_eq!(asked(&harbor), ALL);
}

/// Whoever comes under the same name while a person decides is somebody else, and
/// nothing is written with their sign-in.
#[test]
fn a_successor_does_not_lend_its_sign_in_to_a_run() {
    let (origin, harbor) = service("k-1");
    let desk = desk(&origin);
    install(&desk, "harbor", &origin, "k-0");
    desk.write(
        "new.json",
        &json!({"credentials": {(&origin): {"key": "k-1"}}}).to_string(),
    );
    desk.write(
        "meanwhile",
        "{ \"$OB\" runtime remove harbor
           \"$OB\" runtime register harbor harbor.obi.json --at harbor
           \"$OB\" context set interface:harbor api @new.json; } > \"$here/did\" 2>&1 || exit 9
",
    );
    let end = deploy(&desk, "harbor");
    assert_eq!(end.code, Some(1), "{end:?} {}", desk.read("did"));
    let report = end.graph();
    // It is ob that lets the write not begin (OG-018, OG-037).
    assert_eq!(
        (&report["cause"], &report["node"]),
        (&json!("host"), &json!("write"))
    );
    assert_eq!(report["calls"].get("write"), None, "{end:?}");
    assert_eq!(asked(&harbor), ALL[..1]);
    // It was a sign-in that works.
    std::fs::remove_file(desk.path("meanwhile")).unwrap();
    assert_eq!(deploy(&desk, "harbor").code, Some(0));
    assert_eq!(asked(&harbor), ALL);
}

/// The steps of one graph share the lock of the login store with each other and with
/// everybody else. Whoever has it, a step waits its turn, and all of them end.
#[test]
fn steps_at_the_same_time_wait_for_the_login_store_in_turn() {
    let (origin, harbor) = service("k-1");
    let desk = desk(&origin);
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_ob"), desk.path("ob")).unwrap();
    let mut document = obi(&origin);
    document["operations"]["twice"] = json!({});
    document["operations"]["signIn"] = json!({});
    document["sources"]["ob"] = json!({"kind": "local.usage-7.7.r1", "data": {"document":
        "bin \"ob\"\ncmd \"context\" { cmd \"set\" { arg \"<file>\"; arg \"<source>\"; arg \"<value>\"; } }"}});
    document["bindings"]["signIn.ob"] = json!({"operation": "signIn", "source": "ob", "data": {
        "command": "context set",
        "input": {"args": {"file": {"const": "interface:dock"}, "source": {"const": "api"}, "value": {"const": "@key.json"}}}
    }});
    document["bindings"]["twice.graph"] = json!({"operation": "twice", "source": "graphs", "data": {
        "nodes": {"wait": "approve", "one": "writeRelease", "two": "writeRelease", "keep": "signIn"},
        "edges": [
            ["$input", "wait"], ["wait", "one"], ["wait", "two"], ["wait", "keep"],
            ["one", "$output"], ["two", "$output"]
        ]
    }});
    desk.write("harbor.obi.json", &document.to_string());
    install(&desk, "harbor", &origin, "k-1");
    install(&desk, "dock", &origin, "k-1");
    desk.done(&["context", "remove", "interface:dock", "api"]);
    assert_eq!(deploy(&desk, "dock").code, Some(3));
    let before = desk.log().len();

    desk.write(
        "meanwhile",
        "echo 'waiting for an answer' >&2; while [ ! -f \"$here/go\" ]; do sleep 0.02; done\n",
    );
    let words = [
        "harbor",
        "twice",
        "--input",
        r#"{"service":"web","digest":"d","current":"c"}"#,
    ];
    let mut command = desk.ob(&words);
    let mut run = (command.stdout(Stdio::piped()).stderr(Stdio::piped()))
        .spawn()
        .unwrap();
    until(|| desk.log().len() > before);
    let lock = std::fs::File::open(desk.path("config/contexts/.lock")).unwrap();
    lock.lock().unwrap();
    desk.write("go", "");
    thread::sleep(Duration::from_millis(1500));
    assert!(run.try_wait().unwrap().is_none(), "a step did not wait");
    assert!(asked(&harbor).is_empty());
    drop(lock);
    let mut ended = false;
    let end = Instant::now() + Duration::from_secs(20);
    while !ended && Instant::now() < end {
        thread::sleep(Duration::from_millis(10));
        ended = run.try_wait().unwrap().is_some();
    }
    if !ended {
        run.kill().unwrap();
    }
    let run = End::of(run.wait_with_output().unwrap());
    assert!(ended, "the steps wait for each other: {run:?}");
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(run.out.lines().count(), 2, "{run:?}");
    assert_eq!(asked(&harbor), ["PUT web release"; 2]);
    // The person hears why it takes long, once for each step, and which step it is.
    // What a program writes for itself is no such notice of ob's.
    let waits: Vec<_> = (run.err.lines())
        .filter(|line| line.contains("waiting for"))
        .collect();
    assert!(!waits.is_empty(), "{run:?}");
    for (at, line) in waits.iter().enumerate() {
        let step = line.strip_suffix(": waiting for the context store lock");
        let known = ["step \"one\"", "step \"two\"", "step \"keep\""];
        assert!(step.is_some_and(|step| known.contains(&step)), "{run:?}");
        assert!(!waits[..at].contains(line), "{run:?}");
    }
    // The login that a step stored is there.
    std::fs::remove_file(desk.path("meanwhile")).unwrap();
    assert_eq!(deploy(&desk, "dock").code, Some(0));
}

fn until(mut holds: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !holds() {
        assert!(Instant::now() < end, "the first step did not begin");
        thread::sleep(Duration::from_millis(10));
    }
}
