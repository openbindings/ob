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
#[path = "support/programs.rs"]
#[allow(dead_code, reason = "tests/usage_kind.rs needs more of it")]
mod programs;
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
    let filter = |command: &str| {
        json!({"command": command, "input": {"stdin":{"whole":true}}, "stdinFraming": "json",
            "stdoutFraming": "json"})
    };
    let with_digest = json!({"path":{"service":"service"},"query":{"digest":"digest"}});
    json!({
        "openbindings": "0.2.0",
        "name": "Harbor",
        "operations": {
            "deploy": {"description": "Puts a release in place, after a person has agreed, and checks it."},
            "checkRelease": {}, "planRelease": {}, "keepChange": {}, "approve": {},
            "writeRelease": {}, "verifyRelease": {}, "changed": {}, "approved": {}
        },
        "sources": {
            "cli": {"kind": "local.usage-7.7.r2", "data": {"document": USAGE}},
            "api": {"kind": KIND_31, "data": {"document": api}},
            "compute": {"kind":"local.jsonata.r2"},
            "graphs": {"kind": "local.operation-graph.r1"}
        },
        "bindings": {
            "deploy.graph": {"operation": "deploy", "source": "graphs", "data": {
                "nodes": {
                    "check": {"operation": "checkRelease"}, "plan": {"operation": "planRelease"}, "compare": {"operation": "keepChange"},
                    "changed": {"operation":"changed"}, "approved":{"operation":"approved"},
                    "approve": {"operation": "approve"}, "write": {"operation": "writeRelease"}, "verify": {"operation": "verifyRelease"}
                },
                "edges": [
                    ["$input", "check"], ["check", "plan"], ["plan", "compare"],
                    ["compare", "changed"], ["changed", "approve"], ["approve", "approved"], ["approved", "write"], ["write", "verify"],
                    ["verify", "$output"]
                ]
            }},
            "checkRelease.cli": {"operation": "checkRelease", "source": "cli", "data": {
                "command": "check", "stdoutFraming": "json",
                "input": {"args": {"service": "service", "file": "file"}}
            }},
            // A release that is in place already goes no further.
            "keepChange.cli": {"operation": "keepChange", "source": "cli",
                "data": filter("same")},
            "approve.cli": {"operation": "approve", "source": "cli", "data": filter("approve")},
            "changed.compute":{"operation":"changed","source":"compute","data":"digest != current ? $"},
            "approved.compute":{"operation":"approved","source":"compute",
                "data":"$ ? {'service':service,'payload':{'digest':digest,'was':current}}"},
            "planRelease.api": {"operation": "planRelease", "source": "api", "data": {
                "path": "/services/{service}/plan", "method": "get", "input": with_digest}},
            "writeRelease.api": {"operation": "writeRelease", "source": "api", "data": {
                "path": "/services/{service}", "method": "put",
                "input": {"path":{"service":"service"},"body":"payload"}}},
            "verifyRelease.api": {"operation": "verifyRelease", "source": "api", "data": {
                "path": "/services/{service}/check", "method": "get", "input": with_digest}}
        }
    })
}

/// What the service was asked, and which release of a service it has.
#[derive(Default)]
struct Harbor {
    last_body: Option<Value>,
    asked: Vec<String>,
    current: Option<String>,
    /// It answers that a release does not work.
    broken: bool,
    /// The OBI that its publisher gives there.
    published: Option<Value>,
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
            let name = path.split('/').nth(2).unwrap_or_default();
            let what = path.split('/').nth(3).unwrap_or("release");
            let what = if path == "/harbor.obi.json" {
                "obi"
            } else {
                what
            };
            if what != "obi" {
                state.asked.push(format!("{method} {name} {what}"));
            }
            let (status, body) = match what {
                "obi" => (200, state.published.clone().unwrap()),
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
                    state.last_body = Some(body.clone());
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
/// Makes `word` a shortcut to the file, and signs in.
fn install(desk: &Desk, word: &str, file: &str, origin: &str, key: &str) {
    desk.done(&["shortcut", "add", word, file]);
    signs_in(desk, file, origin, key);
}
fn signs_in(desk: &Desk, file: &str, origin: &str, key: &str) {
    let context = json!({"credentials": {origin: {"key": key}}});
    desk.write("key.json", &context.to_string());
    desk.done(&["context", "set", file, "api", "@key.json"]);
}
const FILE: &str = "harbor.obi.json";
const RELEASE: &str = r#"{"service":"web","file":"release.txt"}"#;
fn deploy(desk: &Desk, name: &str) -> End {
    desk.run(&["-F", "json", name, "deploy", "--input", RELEASE])
}
fn asked(harbor: &Mutex<Harbor>) -> Vec<String> {
    std::mem::take(&mut harbor.lock().unwrap().asked)
}
const ALL: [&str; 3] = ["GET web plan", "PUT web release", "GET web check"];

/// Under one shortcut and then under another, so that nothing can depend on it. Both
/// lead to one file here, which has one sign-in.
#[test]
fn deploy_writes_once_after_a_yes_and_then_checks() {
    let (origin, harbor) = service("k-1");
    let desk = desk(&origin);
    install(&desk, "harbor", FILE, &origin, "k-1");
    desk.done(&["shortcut", "add", "dock", FILE]);
    for name in ["harbor", "dock"] {
        harbor.lock().unwrap().current = None;
        let _ = std::fs::remove_file(desk.path("log"));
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
    install(&desk, "harbor", FILE, &origin, "k-1");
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
    desk.done(&["context", "remove", FILE, "api"]);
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
    install(&desk, "harbor", FILE, &origin, "k-1");
    let end = deploy(&desk, "harbor");
    assert_eq!((end.code, &*end.out), (Some(1), ""), "{end:?}");
    let report = end.graph();
    assert_eq!(report["node"], "verify");
    assert_eq!(report["calls"]["write"], json!({"completed": 1}));
    assert_eq!(asked(&harbor), ALL);
}

/// Another version is at the publisher's address. The file that is here goes on until
/// a person takes the new one, whose other server gets no key that was given for the
/// one before. What a person made stays when the publisher's file goes.
#[test]
fn a_publisher_changes_only_what_is_the_publishers() {
    let (origin, harbor) = service("k-1");
    let (other, moved) = service("k-1");
    let desk = desk(&origin);
    let address = format!("{origin}/{FILE}");
    let publishes = |document: Value| harbor.lock().unwrap().published = Some(document);
    publishes(obi(&origin));
    std::fs::remove_file(desk.path(FILE)).unwrap();
    desk.done(&["get", &address, FILE]);
    install(&desk, "harbor", FILE, &origin, "k-1");
    desk.write("mine.obi.json", &obi(&origin).to_string());
    install(&desk, "mine", "mine.obi.json", &origin, "k-1");

    publishes(obi(&other));
    assert_eq!(desk.run(&["get", &address, FILE]).code, Some(3));
    assert_eq!(deploy(&desk, "harbor").code, Some(0));
    assert_eq!((asked(&harbor).len(), asked(&moved).len()), (3, 0));

    desk.done(&["get", &address, FILE, "--force"]);
    let before = desk.log().len();
    let end = deploy(&desk, "harbor");
    assert_eq!(
        (end.code, &end.json()["code"]),
        (Some(3), &json!("CONTEXT_REQUIRED"))
    );
    assert_eq!((asked(&harbor).len(), asked(&moved).len()), (0, 0));
    assert_eq!(desk.log().len(), before);
    signs_in(&desk, FILE, &other, "k-1");
    assert_eq!(deploy(&desk, "harbor").code, Some(0));
    assert!(asked(&harbor).is_empty());
    assert_eq!(asked(&moved), ALL);

    desk.done(&["shortcut", "remove", "harbor"]);
    std::fs::remove_file(desk.path(FILE)).unwrap();
    assert_ne!(deploy(&desk, "harbor").code, Some(0));
    assert!(asked(&harbor).is_empty() && asked(&moved).is_empty());
    desk.write("release.txt", "two");
    assert_eq!(deploy(&desk, "mine").code, Some(0));
    assert_eq!(asked(&harbor), ALL);
}

/// Whoever gives a key first sees which file it is for and which server gets it, under
/// each shortcut. Help shows the file too.
#[test]
fn help_and_the_first_question_for_a_sign_in_show_the_file() {
    let (origin, harbor) = service("k-1");
    let desk = desk(&origin);
    let file = desk.path(FILE).display().to_string();
    let release = r#"{"service":"web","payload":{"digest":"d","was":"c"}}"#;
    for word in ["harbor", "dock"] {
        desk.done(&["shortcut", "add", word, FILE]);
        let list = desk.done(&[word]);
        assert!(
            list.starts_with(&format!("The interface in {file}, ")),
            "{list}"
        );
        let page = desk.done(&[word, "deploy", "--help"]);
        assert!(
            page.contains(&format!("\nIt calls \"deploy\" of {file}.\n")),
            "{page}"
        );
        let steps = json!([["(not echoed):", "k-1"], ["[Y/n] ", "n"]]);
        let mut ob = programs::at_a_terminal();
        ob.arg(env!("CARGO_BIN_EXE_ob"))
            .args([word, "write-release", "--input", release])
            .current_dir(desk.path(""))
            .env("OB_CONFIG_DIR", desk.path("config"))
            .env("OB_SERVICE_TTY_COLUMNS", "1000")
            .env("OB_SERVICE_TTY_STEPS", steps.to_string());
        let end = End::of(ob.output().unwrap());
        assert_eq!(end.code, Some(0), "{end:?}");
        let (before, _) = end.err.split_once("(not echoed):").unwrap();
        let told = format!("{word} stands for {file}");
        assert_eq!(before.matches(&told).count(), 1, "{end:?}");
        assert!(before.contains(&origin), "{end:?}");
        assert_eq!(asked(&harbor), ["PUT web release"]);
        assert_eq!(
            harbor.lock().unwrap().last_body,
            Some(json!({"digest":"d","was":"c"}))
        );
    }
}

/// Whoever puts another version in place while a person decides has another sign-in, and
/// nothing is written with it.
#[test]
fn a_successor_does_not_lend_its_sign_in_to_a_run() {
    let (origin, harbor) = service("k-1");
    let desk = desk(&origin);
    install(&desk, "harbor", FILE, &origin, "k-0");
    desk.write(
        "new.json",
        &json!({"credentials": {(&origin): {"key": "k-1"}}}).to_string(),
    );
    let mut new = obi(&origin);
    new["sources"]["api"]["data"]["document"]["info"]["version"] = json!("2");
    desk.write("new.obi.json", &new.to_string());
    desk.write(
        "meanwhile",
        "{ cp \"$here/new.obi.json\" \"$here/harbor.obi.json\"
           \"$OB\" context set harbor.obi.json api @new.json; } > \"$here/did\" 2>&1 || exit 9
",
    );
    let end = deploy(&desk, "harbor");
    assert_eq!(end.code, Some(1), "{end:?} {}", desk.read("did"));
    let report = end.graph();
    // The step's own call lacks a sign-in, so it does not begin (OG-018, OG-037).
    assert_eq!(
        (&report["node"], &report["outcome"]),
        (&json!("write"), &json!("contextRequired"))
    );
    assert_eq!(report["calls"]["write"], json!({"noEffect": 1}), "{end:?}");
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
    document["sources"]["ob"] = json!({"kind": "local.usage-7.7.r2", "data": {"document":
        "bin \"ob\"\ncmd \"context\" { cmd \"set\" { arg \"<file>\"; arg \"<source>\"; arg \"<value>\"; } }"}});
    document["bindings"]["signIn.ob"] = json!({"operation": "signIn", "source": "ob", "data": {
        "command": "context set",
        "input": {"args": {"file": {"const": "dock.obi.json"}, "source": {"const": "api"}, "value": {"const": "@key.json"}}}
    }});
    document["bindings"]["twice.graph"] = json!({"operation": "twice", "source": "graphs", "data": {
        "nodes": {"wait": {"operation": "approve"}, "one": {"operation": "writeRelease"}, "two": {"operation": "writeRelease"}, "keep": {"operation": "signIn"}},
        "edges": [
            ["$input", "wait"], ["wait", "one"], ["wait", "two"], ["wait", "keep"],
            ["one", "$output"], ["two", "$output"]
        ]
    }});
    desk.write(FILE, &document.to_string());
    desk.write("dock.obi.json", &document.to_string());
    install(&desk, "harbor", FILE, &origin, "k-1");
    install(&desk, "dock", "dock.obi.json", &origin, "k-1");
    desk.done(&["context", "remove", "dock.obi.json", "api"]);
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
        r#"{"service":"web","payload":{"digest":"d","was":"c"}}"#,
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
