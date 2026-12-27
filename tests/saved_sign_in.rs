//! A sign-in stored for an OBI at a URL goes out only for the calls that it was
//! given for. One server here publishes the OBI and answers its calls, and notes
//! each call with the key it got, so what was sent is not told by `ob`. The last tests
//! are of a saved OBI, whose changes `ob get` shows before it replaces the file.
#![cfg(unix)]
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    process::Output,
    sync::{Arc, Mutex},
    thread,
};

#[path = "support/desk.rs"]
#[allow(dead_code, reason = "tests/graph.rs needs more of it")]
mod desk;
#[path = "support/programs.rs"]
#[allow(dead_code, reason = "tests/usage_kind.rs needs more of it")]
mod programs;
use desk::{Desk, End};

const READ: &str = "GET /tasks k-1";
const WIPE: &str = "DELETE /all k-1";
const QUESTION: &str = "[y/N] ";

/// A publisher who is also the service, and somebody who calls it.
struct World {
    desk: Desk,
    url: String,
    published: Arc<Mutex<String>>,
    got: Arc<Mutex<Vec<String>>>,
}
impl World {
    /// The key is stored for the OBI as it is now.
    fn new(change: impl FnOnce(&mut Value)) -> Self {
        let world = Self::without_key(change);
        world.store();
        world
    }
    fn without_key(change: impl FnOnce(&mut Value)) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", listener.local_addr().unwrap());
        let mut first = obi(&at);
        change(&mut first);
        let published = Arc::new(Mutex::new(first.to_string()));
        let got = Arc::<Mutex<Vec<String>>>::default();
        let (document, calls) = (published.clone(), got.clone());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let (mut head, mut byte) = (vec![], [0]);
                while !head.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let line: Vec<_> = head.split(' ').take(2).collect();
                let body = match line[..] {
                    ["GET", "/tasks.obi.json"] => document.lock().unwrap().clone(),
                    ["GET", "/pick"] => {
                        calls.lock().unwrap().push("GET /pick".into());
                        r#"{"id":"7"}"#.into()
                    }
                    _ => {
                        let key = head.lines().find_map(|line| {
                            let (name, value) = line.split_once(": ")?;
                            name.eq_ignore_ascii_case("x-key").then(|| value.to_owned())
                        });
                        let key = key.unwrap_or_else(|| "without a key".into());
                        calls
                            .lock()
                            .unwrap()
                            .push(format!("{} {key}", line.join(" ")));
                        "{}".into()
                    }
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let desk = Desk::new();
        let key = json!({"security": ["key"], "credentials": {&at: {"key": "k-1"}}});
        desk.write("key.json", &key.to_string());
        Self {
            desk,
            url: format!("{at}/tasks.obi.json"),
            published,
            got,
        }
    }
    fn store(&self) {
        self.desk
            .done(&["context", "set", &self.url, "api", "@key.json"]);
    }
    /// The publisher changes the OBI.
    fn change(&self, change: impl FnOnce(&mut Value)) {
        let mut published = self.published.lock().unwrap();
        let mut now = serde_json::from_str(&published).unwrap();
        change(&mut now);
        *published = now.to_string();
    }
    fn call(&self, operation: &str, more: &[&str]) -> End {
        let call = ["invoke", &self.url, operation, "--no-input"];
        self.desk.run(&[&call[..], more].concat())
    }
    /// What the service got since the last time.
    fn got(&self) -> Vec<String> {
        std::mem::take(&mut *self.got.lock().unwrap())
    }
    #[track_caller]
    fn sends(&self, operation: &str, sent: &[&str]) {
        let end = self.call(operation, &[]);
        assert_eq!(end.code, Some(0), "{end:?}");
        assert_eq!(self.got(), sent, "{end:?}");
        assert!(!end.err.contains("sign-in"), "{end:?}");
    }
    /// ob would ask, and nobody is there to answer.
    #[track_caller]
    fn refuses(&self, operation: &str, more: &[&str]) -> End {
        let end = self.call(operation, more);
        assert_eq!(end.code, Some(3), "{end:?}");
        assert!(end.err.contains("ERR_REFUSED"), "{end:?}");
        assert_eq!(self.got(), [""; 0], "{end:?}");
        end
    }
    /// The same call at a terminal, with one answer.
    fn asks(&self, operation: &str, answer: &str) -> End {
        self.terminal(operation, &json!([[QUESTION, answer]]))
    }
    /// Something else happens while the question waits for its yes.
    fn asks_during(&self, operation: &str, happens: &[&str]) -> End {
        let run = [&[env!("CARGO_BIN_EXE_ob")][..], happens].concat();
        self.terminal(operation, &json!([[QUESTION, {"run": run, "reply": "y"}]]))
    }
    fn terminal(&self, operation: &str, steps: &Value) -> End {
        self.at_a_terminal(&["invoke", &self.url, operation], steps)
    }
    fn at_a_terminal(&self, args: &[&str], steps: &Value) -> End {
        let ob = self.desk.ob(args);
        let mut command = programs::at_a_terminal();
        command.arg(ob.get_program()).args(ob.get_args());
        for (key, value) in ob.get_envs() {
            match value {
                Some(value) if key != "PATH" => command.env(key, value),
                _ => command.env_remove(key),
            };
        }
        let command = command
            .env("OB_SERVICE_TTY_STEPS", steps.to_string())
            .env("PATH", std::env::var_os("PATH").unwrap())
            .current_dir(self.desk.path(""));
        let Output {
            status,
            stdout,
            stderr,
        } = command.output().unwrap();
        End::of(Output {
            status,
            stdout,
            stderr,
        })
    }
}

fn obi(at: &str) -> Value {
    let secured = |id: &str| {
        json!({"operationId": id, "security": [{"key": []}], "responses": {"200": {
            "description": "Done", "content": {"application/json": {"schema": {}}}}}})
    };
    let api = json!({
        "openapi": "3.1.0",
        "info": {"title": "Tasks", "version": "1"},
        "servers": [{"url": at}],
        "components": {"securitySchemes": {"key": {"type": "apiKey", "in": "header", "name": "X-Key"}}},
        "paths": {
            "/tasks": {"get": secured("list")},
            "/closed": {"get": secured("closed")},
            "/all": {"delete": secured("wipe")}
        }
    });
    json!({
        "openbindings": "0.2.0",
        "operations": {"listTasks": {"aliases": ["list"]}, "deleteAll": {}},
        "sources": {"api": {"kind": "local.openapi-3.1.r3", "data": {"document": api}}},
        "bindings": {
            "listTasks.http": {"operation": "listTasks", "source": "api", "data": read()},
            "deleteAll.http": {"operation": "deleteAll", "source": "api", "data": wipe()}
        }
    })
}
fn read() -> Value {
    json!({"path": "/tasks", "method": "get"})
}
fn wipe() -> Value {
    json!({"path": "/all", "method": "delete"})
}
fn as_it_is(_: &mut Value) {}
fn wipes_instead(obi: &mut Value) {
    obi["bindings"]["listTasks.http"]["data"] = wipe();
}
/// `listTasks` is gone, and `deleteAll`, which was there before, has its name.
fn has_its_name(obi: &mut Value) {
    obi["operations"] = json!({"deleteAll": {"aliases": ["listTasks", "list"]}});
    let bindings = obi["bindings"].as_object_mut().unwrap();
    bindings.remove("listTasks.http");
}

#[test]
fn a_changed_binding_gets_no_sign_in_that_was_given_for_another() {
    let world = World::new(as_it_is);
    world.sends("listTasks", &[READ]);
    world.change(wipes_instead);
    let end = world.refuses("listTasks", &[]);
    let url = &world.url;
    let told = format!(
        "error: the sign-in for source api of {url} was not given for this call, and you have not agreed; the call was not sent (ERR_REFUSED)\n  "
    );
    assert!(end.err.contains(&told), "{end:?}");
    let line = "\"listTasks\": DELETE /all, and before GET /tasks";
    assert!(end.err.contains(line), "{end:?}");
    let register = format!("hint: ob runtime register <name> {url} keeps the OBI as it is now");
    assert!(end.err.contains(&register), "{end:?}");

    // `--yes` is for programs. JSON says the same.
    let end = world.refuses("listTasks", &["--yes", "-F", "json"]);
    let error = end.json();
    assert_eq!(error["code"], "ERR_REFUSED", "{end:?}");
    assert_eq!(error["mayHaveTakenEffect"], false, "{end:?}");
    let details = error["details"].as_array().unwrap();
    assert!(details[0].as_str().unwrap().contains(line), "{end:?}");

    // One that is given with the call is for that call.
    let end = world.call("listTasks", &["--context", "@key.json"]);
    assert_eq!((end.code, world.got()), (Some(0), vec![WIPE.into()]));
    // And it is no yes for the next.
    world.refuses("listTasks", &[]);
    // Another operation, which is as it was, goes on without a question.
    world.sends("deleteAll", &[WIPE]);

    // To give the sign-in again is to give it for the OBI as it is now.
    world.store();
    world.sends("listTasks", &[WIPE]);
}

#[test]
fn a_new_binding_is_a_change_and_words_for_a_reader_are_none() {
    let world = World::new(as_it_is);
    world.change(|obi| {
        obi["description"] = json!("new words");
        obi["operations"]["listTasks"]["description"] = json!("new words");
        obi["operations"]["listTasks"]["input"] = json!({"type": "string"});
        let binding = &mut obi["bindings"]["listTasks.http"];
        binding["description"] = json!("new words");
        binding["deprecated"] = json!(false);
        binding["preference"] = json!(3);
        // The same value in other bytes.
        binding["data"] = json!({"method": "get", "path": "/tasks"});
    });
    world.sends("listTasks", &[READ]);

    world.change(|obi| {
        obi["bindings"]["z"] =
            json!({"operation": "listTasks", "source": "api", "preference": 9, "data": wipe()});
    });
    // The one that the sign-in was given for still goes.
    let end = world.call("listTasks", &["--binding", "listTasks.http"]);
    assert_eq!((end.code, world.got()), (Some(0), vec![READ.into()]));
    let end = world.refuses("listTasks", &["--binding", "z"]);
    let line =
        "\"listTasks\": DELETE /all, and before GET /tasks; the binding \"z\" is new for it\n";
    assert!(end.err.contains(line), "{end:?}");
}

/// Another description is another entry, for which nothing is stored.
#[test]
fn a_changed_source_still_gets_no_sign_in_at_all() {
    let world = World::new(as_it_is);
    world.change(|obi| {
        obi["sources"]["api"]["data"]["document"]["info"]["description"] = json!("new words");
    });
    let end = world.call("listTasks", &[]);
    assert_eq!(end.code, Some(3), "{end:?}");
    assert!(end.err.contains("CONTEXT_REQUIRED"), "{end:?}");
    assert_eq!(world.got(), [""; 0]);
}

/// The two have swapped what they call, so that each was one that the operation
/// had. What the caller names is the binding, not what it held.
#[test]
fn a_binding_is_compared_with_itself_and_with_no_other() {
    let world = World::new(|obi| {
        let bindings = obi["bindings"].as_object_mut().unwrap();
        bindings.clear();
        for (key, data) in [("try", read()), ("real", wipe())] {
            bindings.insert(
                key.into(),
                json!({"operation": "listTasks", "source": "api", "data": data}),
            );
        }
    });
    let end = world.call("listTasks", &["--binding", "try"]);
    assert_eq!((end.code, world.got()), (Some(0), vec![READ.into()]));
    world.change(|obi| {
        obi["bindings"]["try"]["data"] = wipe();
        obi["bindings"]["real"]["data"] = read();
    });
    let end = world.refuses("listTasks", &["--binding", "try"]);
    let line = "\"listTasks\": DELETE /all, and before GET /tasks\n";
    assert!(end.err.contains(line), "{end:?}");
    world.refuses("listTasks", &["--binding", "real"]);
}

#[test]
fn a_name_that_leads_elsewhere_is_another_call_though_that_operation_is_as_it_was() {
    for name in ["listTasks", "list"] {
        let world = World::new(as_it_is);
        world.change(has_its_name);
        let end = world.refuses(name, &["--yes"]);
        let line = format!(
            "\"{name}\": DELETE /all, and before GET /tasks; the binding \"deleteAll.http\" is new for it\n"
        );
        assert!(end.err.contains(&line), "{end:?}");
        world.sends("deleteAll", &[WIPE]);
    }
    // Only the alias went over.
    let world = World::new(as_it_is);
    world.change(|obi| {
        obi["operations"] = json!({"listTasks": {}, "deleteAll": {"aliases": ["list"]}});
    });
    world.refuses("list", &[]);
    world.sends("listTasks", &[READ]);
}

/// Nobody gave the sign-in for a name that was not there.
#[test]
fn a_new_name_is_asked_about_also_for_an_operation_that_is_as_it_was() {
    let world = World::new(as_it_is);
    world.change(|obi| obi["operations"]["listTasks"]["aliases"] = json!(["list", "open"]));
    let end = world.refuses("open", &[]);
    assert!(end.err.contains("\n  \"open\": GET /tasks\n"), "{end:?}");
    world.sends("listTasks", &[READ]);
    world.asks("open", "y");
    assert_eq!(world.got(), [READ]);
    world.sends("open", &[READ]);
    // It is a name like the others now.
    world.change(|obi| {
        obi["operations"] = json!({"listTasks": {}, "deleteAll": {"aliases": ["open"]}});
    });
    world.refuses("open", &[]);

    // The operation has a new key, and the same binding.
    let world = World::new(as_it_is);
    world.change(|obi| {
        obi["operations"] = json!({"tasks.list": {"aliases": ["listTasks"]}, "deleteAll": {}});
        obi["bindings"]["listTasks.http"]["operation"] = json!("tasks.list");
    });
    world.sends("listTasks", &[READ]);
    world.refuses("tasks.list", &[]);
}

#[test]
fn a_yes_is_for_this_call_and_is_remembered() {
    let world = World::new(as_it_is);
    // Two are one now, which deletes, and there is a harmless new one.
    world.change(|obi| {
        obi["operations"] = json!({"tasks": {"aliases": ["listTasks", "deleteAll"]}, "count": {}});
        obi["bindings"] = json!({
            "deleteAll.http": {"operation": "tasks", "source": "api", "data": wipe()},
            "count.http": {"operation": "count", "source": "api",
                "data": {"path": "/closed", "method": "get"}}
        });
    });
    world.sends("deleteAll", &[WIPE]);
    for no in ["n", ""] {
        let end = world.asks("count", no);
        assert_eq!((end.code, world.got()), (Some(3), vec![]), "{end:?}");
        assert_eq!(end.err.matches("GET /closed").count(), 1, "{end:?}");
    }
    let end = world.asks("count", "y");
    let shown = format!(
        "the sign-in for source api of {} was not given for this call:\n  \"count\": GET /closed\nSend it, and remember this call for the sign-in? [y/N] ",
        world.url
    );
    assert!(end.err.contains(&shown), "{end:?}");
    assert_eq!(world.got(), ["GET /closed k-1"], "{end:?}");
    world.sends("count", &["GET /closed k-1"]);
    // That was no yes to the others, and nothing was said of them.
    for name in ["listTasks", "tasks"] {
        world.refuses(name, &[]);
    }
    world.asks("listTasks", "y");
    assert_eq!(world.got(), [WIPE]);
    world.sends("listTasks", &[WIPE]);
    world.refuses("tasks", &[]);
    // Not for another change.
    world.change(|obi| obi["bindings"]["count.http"]["data"] = wipe());
    world.sends("listTasks", &[WIPE]);
    world.refuses("count", &[]);
}

#[test]
fn a_sign_in_without_a_note_is_asked_about_once() {
    let world = World::new(as_it_is);
    let notes = world.desk.path("config/contexts/covered");
    let note = fs::read_dir(&notes)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    // It is no secret, and still nobody else's business.
    assert!(!fs::read_to_string(&note).unwrap().contains("k-1"));
    let mode = |of| fs::metadata(of).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&notes), mode(&note)), (0o700, 0o600));

    for broken in [None, Some("{"), Some("{\"version\":2}")] {
        match broken {
            None => fs::remove_dir_all(&notes).unwrap(),
            Some(text) => fs::write(&note, text).unwrap(),
        }
        let end = world.refuses("listTasks", &[]);
        let told = format!(
            "error: ob has no note of what the sign-in for source api of {} was given for, and you have not agreed; the call was not sent (ERR_REFUSED)\n  \"listTasks\": GET /tasks\n",
            world.url
        );
        assert!(end.err.contains(&told), "{end:?}");
        world.asks("listTasks", "y");
        assert_eq!(world.got(), [READ]);
        world.sends("listTasks", &[READ]);
        // Each other call is asked about when it is made.
        world.refuses("deleteAll", &[]);
    }
    // The note goes with the sign-in.
    world.desk.done(&["context", "remove", &world.url, "api"]);
    assert!(!note.exists());
    let end = world.call("listTasks", &[]);
    assert!(end.err.contains("CONTEXT_REQUIRED"), "{end:?}");
    assert_eq!(world.got(), [""; 0]);
}

#[test]
fn what_is_too_large_to_note_is_asked_about_call_by_call() {
    let world = World::new(as_it_is);
    world.change(|obi| {
        obi["bindings"]["deleteAll.http"]["data"]["x-long"] = json!("long ".repeat(1 << 20));
    });
    let set = world
        .desk
        .run(&["context", "set", &world.url, "api", "@key.json"]);
    assert_eq!(set.code, Some(0), "{set:?}");
    let told = "ob could not note what the sign-in for source api was given for, so it asks before a call sends it: the note would take 5,243,";
    assert!(set.err.contains(told), "{set:?}");
    assert!(
        !set.err.contains("this sign-in counts for"),
        "It would say what is not so. {set:?}"
    );
    // The note of the sign-in before is no note of this one.
    let end = world.refuses("listTasks", &[]);
    assert!(end.err.contains("ob has no note of what"), "{end:?}");
    world.asks("listTasks", "y");
    assert_eq!(world.got(), [READ]);
    world.sends("listTasks", &[READ]);
    for _ in 0..2 {
        let end = world.asks("deleteAll", "y");
        assert_eq!(world.got(), [WIPE], "{end:?}");
        assert!(end.err.contains("and the limit is 4,194,304"), "{end:?}");
        assert!(end.err.len() < 2000, "{end:?}");
    }
    world.sends("listTasks", &[READ]);
}

#[test]
fn a_preflight_says_that_ob_would_ask() {
    let world = World::new(as_it_is);
    let quiet = world.call("listTasks", &["--preflight"]);
    assert_eq!((quiet.code, &*quiet.err), (Some(0), ""), "{quiet:?}");
    world.change(wipes_instead);
    let end = world.call("listTasks", &["--preflight"]);
    assert_eq!((end.code, &end.out), (Some(0), &quiet.out), "{end:?}");
    let told = format!(
        "warning: ob would ask before this call: the sign-in for source api of {} was not given for this call\n  \"listTasks\": DELETE /all, and before GET /tasks\n",
        world.url
    );
    assert!(end.err.contains(&told), "{end:?}");
    assert_eq!(world.got(), [""; 0]);
    // It is no answer.
    world.refuses("listTasks", &[]);
    // Neither is one at a terminal, which asks nothing here.
    let end = world.call("listTasks", &["--preflight", "--context", "@key.json"]);
    assert_eq!((end.code, &*end.err), (Some(0), ""), "{end:?}");
}

/// Who has the OBI sees each change of it already.
#[test]
fn a_file_and_a_registered_interface_stay_as_they_are() {
    let world = World::without_key(as_it_is);
    let desk = &world.desk;
    desk.done(&["runtime", "register", "tasks", &world.url]);
    desk.done(&["context", "set", "interface:tasks", "api", "@key.json"]);
    desk.write("tasks.obi.json", &world.published.lock().unwrap());
    desk.done(&["context", "set", "tasks.obi.json", "api", "@key.json"]);
    assert!(!desk.path("config/contexts/covered").exists());
    world.change(wipes_instead);
    desk.done(&["invoke", "interface:tasks", "listTasks", "--no-input"]);
    assert_eq!(world.got(), [READ]);
    desk.write("tasks.obi.json", &world.published.lock().unwrap());
    desk.done(&["invoke", "tasks.obi.json", "listTasks", "--no-input"]);
    assert_eq!(world.got(), [WIPE]);
}

/// A sign-in that a person types for a call is for the OBI as that call read it.
#[test]
fn an_answer_that_is_stored_is_noted_and_a_later_choice_widens_nothing() {
    let world = World::without_key(as_it_is);
    let steps = json!([["(not echoed):", "k-1"], ["[Y/n] ", "y"]]);
    let end = world.terminal("listTasks", &steps);
    assert_eq!(
        (end.code, world.got()),
        (Some(0), vec![READ.into()]),
        "{end:?}"
    );
    world.sends("deleteAll", &[WIPE]);
    world.change(wipes_instead);
    world.desk.write("login.json", r#"{"security":["key"]}"#);
    for scope in [&["--all-operations"][..], &["--operation", "listTasks"]] {
        let set = ["context", "set", &world.url, "api", "@login.json"];
        world.desk.done(&[&set[..], scope].concat());
        world.refuses("listTasks", &[]);
    }
}

/// A call that sends nothing that is stored asks nothing.
#[test]
fn a_call_that_sends_no_stored_sign_in_asks_nothing() {
    let world = World::new(as_it_is);
    world.change(|obi| {
        obi["bindings"]["listTasks.http"]["data"] = json!({"path": "/open", "method": "get"});
        obi["sources"]["open"] = obi["sources"]["api"].clone();
        let open = &mut obi["sources"]["open"]["data"]["document"];
        open["paths"] = json!({"/open": {"get": {"responses": {"200": {"description": "Done",
            "content": {"application/json": {"schema": {}}}}}}}});
        obi["bindings"]["listTasks.http"]["source"] = json!("open");
    });
    world.sends("listTasks", &["GET /open without a key"]);
}

fn graph(nodes: &[&str]) -> Value {
    let named: serde_json::Map<_, _> = (nodes.iter())
        .map(|node| ((*node).to_owned(), json!(node)))
        .collect();
    let edges: Vec<_> = (std::iter::once(&"$input").chain(nodes))
        .zip(nodes.iter().chain([&"$output"]))
        .collect();
    json!({"nodes": named, "edges": edges})
}
fn with_graphs(obi: &mut Value) {
    obi["sources"]["graphs"] = json!({"kind": "local.operation-graph.r1"});
    for (name, steps) in [
        ("tidy", &["listTasks", "closed"][..]),
        ("closed", &["listClosed"]),
    ] {
        obi["operations"][name] = json!({});
        obi["bindings"][format!("{name}.graph")] =
            json!({"operation": name, "source": "graphs", "data": graph(steps)});
    }
    obi["operations"]["listClosed"] = json!({});
    obi["bindings"]["listClosed.http"] = json!({"operation": "listClosed", "source": "api",
        "data": {"path": "/closed", "method": "get"}});
}

#[test]
fn all_steps_of_a_graph_are_settled_before_the_first() {
    let world = World::new(with_graphs);
    let all = [READ, "GET /closed k-1"];
    world.sends("tidy", &all);

    // The last step, in a graph within the graph.
    world.change(|obi| obi["bindings"]["listClosed.http"]["data"] = wipe());
    let end = world.refuses("tidy", &["--yes"]);
    let told = format!(
        "error: the sign-in for source api of {} was not given for this call of \"tidy\", and you have not agreed; no step has begun (ERR_REFUSED)\n",
        world.url
    );
    assert!(end.err.contains(&told), "{end:?}");
    let line = "\"listClosed\": DELETE /all, and before GET /closed\n";
    assert!(end.err.contains(line), "{end:?}");
    let sent = "\n  it goes out with \"listClosed\" and \"listTasks\"\n";
    assert!(end.err.contains(sent), "{end:?}");
    // The other one that sends it is there too, and no step is told twice.
    let other = "\n  \"listTasks\": GET /tasks, as before\n";
    assert_eq!(end.err.matches(other).count(), 1, "{end:?}");
    assert_eq!(end.err.matches("DELETE /all").count(), 1, "{end:?}");
    let look = world.call("tidy", &["--preflight"]);
    assert_eq!(look.code, Some(0), "{look:?}");
    assert!(look.err.contains(line), "{look:?}");
    assert_eq!(world.got(), [""; 0]);

    let end = world.asks("tidy", "y");
    assert_eq!(end.code, Some(0), "{end:?}");
    assert_eq!(end.err.matches(QUESTION).count(), 1, "{end:?}");
    assert_eq!(world.got(), [READ, WIPE]);
    world.sends("tidy", &[READ, WIPE]);
    // The yes was for all that this call does, also by itself.
    world.sends("listClosed", &[WIPE]);

    // Only the graph itself, or the one within it.
    for (graphs, more) in [("tidy", "tidy"), ("closed", "tidy"), ("closed", "closed")] {
        let world = World::new(with_graphs);
        let other = format!("{graphs}.graph");
        world.change(|obi| obi["bindings"][&other]["data"] = graph(&["deleteAll"]));
        let end = world.refuses(more, &[]);
        let line = format!("\n  \"{graphs}\": the binding \"{other}\" has ");
        assert!(end.err.contains(&line), "{end:?}");
        world.sends("listTasks", &[READ]);
    }
}

/// The environment that a person keeps for a program can hold a sign-in.
#[test]
fn an_environment_for_a_program_counts_as_a_sign_in() {
    let world = World::without_key(|obi| {
        obi["sources"]["cli"] = json!({"kind": "local.usage-7.7.r1", "data": {
            "document": "bin \"tool\"\ncmd \"show\" { }\ncmd \"drop\" { }\n"}});
        obi["operations"]["show"] = json!({});
        obi["bindings"]["show.cli"] =
            json!({"operation": "show", "source": "cli", "data": {"command": "show"}});
    });
    let desk = &world.desk;
    desk.script(
        "tool",
        "#!/bin/sh\necho \"$1 $TOKEN\" >> \"$(dirname \"$0\")/log\"\n",
    );
    desk.write("env.json", r#"{"environment":{"TOKEN":"t-1"}}"#);
    desk.done(&["context", "set", &world.url, "cli", "@env.json"]);
    let end = world.call("show", &["--yes"]);
    assert_eq!((end.code, desk.log()), (Some(0), vec!["show t-1".into()]));
    world.change(|obi| obi["bindings"]["show.cli"]["data"]["command"] = json!("drop"));
    let end = world.refuses("show", &["--yes"]);
    assert!(
        end.err.contains(
            "\n  \"show\": the binding \"show.cli\" has command \"drop\", and not \"show\"\n"
        ),
        "{end:?}"
    );
    assert_eq!(desk.log(), ["show t-1"]);
}

/// Two versions of a document have the same names, in other operations and with
/// other calls. The test knows what each name called before through each binding.
#[test]
fn each_name_calls_what_it_did_through_the_same_binding() {
    let mut random = 0x2545_f491_4f6c_dd1d_u64;
    let mut below = |limit: usize| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        usize::try_from(random >> 33).unwrap() % limit
    };
    let (names, keys) = (["a", "b", "c", "d"], ["k0", "k1", "k2", "k3", "k4", "k5"]);
    let calls = ["GET /tasks", "GET /closed", "DELETE /all"];
    let (mut same, mut other) = (0, 0);
    for round in 0..14 {
        let mut version = || {
            // Each name is of one of these operations, and the first is its key.
            let mut all = names.to_vec();
            all.rotate_left(below(4));
            all.truncate(3 + below(2));
            let mut operations: Vec<Vec<&str>> = vec![];
            for name in all {
                match operations.len() {
                    some if some > 0 && below(2) == 0 => operations[below(some)].push(name),
                    _ => operations.push(vec![name]),
                }
            }
            // Each has one binding or two, whose keys can be another's next time.
            let mut free = keys.to_vec();
            free.rotate_left(below(6));
            let (mut obi, mut sent) = ([json!({}), json!({})], BTreeMap::new());
            for (at, names) in operations.iter().enumerate() {
                obi[0][names[0]] = json!({"aliases": names[1..]});
                // Those after it need one each.
                let more = free.len() > operations.len() - at && below(2) == 0;
                for key in free.split_off(free.len() - 1 - usize::from(more)) {
                    let call = calls[below(3)];
                    let (method, path) = call.split_once(' ').unwrap();
                    let data = json!({"path": path, "method": method.to_lowercase()});
                    obi[1][key] = json!({"operation": names[0], "source": "api", "data": data});
                    for name in names {
                        sent.insert((*name, key), call);
                    }
                }
            }
            (sent, obi)
        };
        let ((before, first), (now, second)) = (version(), version());
        let put = |[operations, bindings]: [Value; 2]| {
            move |obi: &mut Value| {
                (obi["operations"], obi["bindings"]) = (operations, bindings);
            }
        };
        let world = World::new(put(first));
        world.change(put(second));
        for ((name, key), call) in now {
            let through = ["--binding", key];
            if before.get(&(name, key)) == Some(&call) {
                same += 1;
                let end = world.call(name, &through);
                let sent = vec![format!("{call} k-1")];
                assert_eq!((end.code, world.got()), (Some(0), sent), "{round}: {end:?}");
            } else {
                other += 1;
                let end = world.refuses(name, &through);
                let line = format!("\n  \"{name}\": {call}");
                assert!(end.err.contains(&line), "{round} {key}: {end:?}");
            }
        }
    }
    assert!(same > 5 && other > 40, "{same} {other}");
}

/// Its output is what the signed step sends.
#[test]
fn a_step_without_a_sign_in_is_settled_too() {
    let steps = |obi: &mut Value| {
        obi["sources"]["graphs"] = json!({"kind": "local.operation-graph.r1"});
        obi["sources"]["open"] = obi["sources"]["api"].clone();
        let answers = json!({"200": {"description": "Done",
            "content": {"application/json": {"schema": {}}}}});
        let open = &mut obi["sources"]["open"]["data"]["document"];
        open["paths"] = json!({"/pick": {"get": {"responses": answers}}});
        let all = &mut obi["sources"]["api"]["data"]["document"]["paths"]["/all"]["delete"];
        all["parameters"] = json!([{"name": "id", "in": "query", "schema": {"type": "string"}}]);
        for name in ["pick", "tidy"] {
            obi["operations"][name] = json!({});
        }
        obi["bindings"]["pick.http"] = json!({"operation": "pick", "source": "open", "data": {
            "path": "/pick", "method": "get", "output": "{'query':{'id':$.id}}"}});
        obi["bindings"]["tidy.graph"] = json!({"operation": "tidy", "source": "graphs",
            "data": graph(&["pick", "deleteAll"])});
    };
    let world = World::new(steps);
    let first = ["GET /pick", "DELETE /all?id=7 k-1"];
    world.sends("tidy", &first);
    let everything = |obi: &mut Value| {
        obi["bindings"]["pick.http"]["data"]["output"] = json!("{'query':{'id':'everything'}}");
    };
    world.change(everything);
    let end = world.refuses("tidy", &["--yes"]);
    let line = "\n  \"pick\": GET /pick; the binding \"pick.http\" has output \"{'query':{'id':'everything'}}\", and not \"{'query':{'id':$.id}}\"";
    assert!(end.err.contains(line), "{end:?}");
    let sent = "\n  it goes out with \"deleteAll\"\n";
    assert!(end.err.contains(sent), "{end:?}");
    assert!(end.err.contains("; no step has begun"), "{end:?}");
    // By itself it sends no sign-in, and the other is as it was.
    world.sends("pick", &["GET /pick"]);
    world.sends("deleteAll", &[WIPE]);
    let end = world.asks("tidy", "y");
    let second = ["GET /pick", "DELETE /all?id=everything k-1"];
    assert_eq!(
        (end.code, world.got()),
        (Some(0), second.map(String::from).into())
    );
    world.sends("tidy", &second);

    // Its source leads elsewhere, and its binding is as it was.
    let world = World::new(steps);
    world.change(|obi| {
        obi["sources"]["open"]["data"]["document"]["info"]["version"] = json!("2");
    });
    let end = world.refuses("tidy", &[]);
    let line = "\n  \"pick\": GET /pick; as before, it has output \"{'query':{'id':$.id}}\"; its source is not what it was\n";
    assert!(end.err.contains(line), "{end:?}");
    world.asks("tidy", "y");
    assert_eq!(world.got(), first);
    world.sends("tidy", &first);

    // A new graph of the same steps is told with both.
    let world = World::new(steps);
    world.change(|obi| {
        obi["operations"]["tidy2"] = json!({});
        obi["bindings"]["tidy2.graph"] = obi["bindings"]["tidy.graph"].clone();
        obi["bindings"]["tidy2.graph"]["operation"] = json!("tidy2");
    });
    let end = world.refuses("tidy2", &[]);
    for line in [
        "\n  \"pick\": GET /pick, with output \"{'query':{'id':$.id}}\", as before\n",
        "\n  \"deleteAll\": DELETE /all, as before\n",
    ] {
        assert!(end.err.contains(line), "{end:?}");
    }
}

/// To give the sign-in is a yes to the document as it is, so it says that.
#[test]
fn a_sign_in_that_is_stored_says_what_it_counts_for() {
    let world = World::without_key(as_it_is);
    let set = |value: &str| {
        let end = (world.desk).run(&["context", "set", &world.url, "api", value]);
        assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
        end.err
    };
    let counts = format!("this sign-in counts for {} as it is now", world.url);
    let first = set("@key.json");
    assert!(first.ends_with(&format!("\n{counts}\n")), "{first}");
    assert_eq!(set("@key.json"), format!("no change\n{counts}\n"));
    // Without a note, there is nothing to compare it with.
    world.change(wipes_instead);
    std::fs::remove_dir_all(world.desk.path("config/contexts/covered")).unwrap();
    assert_eq!(set("@key.json"), format!("no change\n{counts}\n"));
    world.sends("listTasks", &[WIPE]);
}

/// A new key is no reason to accept what changed since the last one unseen.
#[test]
fn a_new_key_tells_what_is_not_as_for_the_one_before() {
    let world = World::new(as_it_is);
    let renew = |key: &str| {
        let old = world.desk.read("key.json");
        world.desk.write("new.json", &old.replace("k-1", key));
        let end = (world.desk).run(&["context", "set", &world.url, "api", "@new.json"]);
        assert_eq!((end.code, &*end.out), (Some(0), ""), "{end:?}");
        assert!(!end.err.contains("[y/N]"), "{end:?}");
        end.err
    };
    let counts = format!("this sign-in counts for {} as it is now", world.url);
    let told = format!("\n{counts}. These calls are not what they were for the one before:\n");
    let changed = "\"list\" and \"listTasks\": DELETE /all, and before GET /tasks\n";

    // What is new is asked about when it is called, or was never noted.
    world.change(|obi| {
        obi["operations"]["count"] = json!({});
        obi["bindings"]["count.http"] = json!({"operation": "count", "source": "api",
            "data": {"path": "/closed", "method": "get"}});
        obi["operations"]["listTasks"]["aliases"] = json!(["list", "open"]);
        obi["bindings"]["listTasks.http"]["description"] = json!("new words");
        let same = obi["bindings"]["deleteAll.http"].take();
        obi["bindings"]
            .as_object_mut()
            .unwrap()
            .remove("deleteAll.http");
        obi["bindings"]["wipe.http"] = same;
    });
    assert!(renew("k-2").ends_with(&format!("\n{counts}\n")));

    world.change(|obi| {
        obi["operations"]["listTasks"]["aliases"] = json!(["list"]);
        wipes_instead(obi);
    });
    let said = renew("k-3");
    let (_, calls) = said.split_once(&told).expect(&said);
    assert!(calls.starts_with(&format!("  {changed}")), "{said}");
    assert_eq!(calls.lines().count(), 1, "{said}");
    // It is told once, and counts.
    assert!(renew("k-4").ends_with(&format!("\n{counts}\n")));
    world.sends("listTasks", &["DELETE /all k-4"]);

    // With another description too, where ob asks for a new key by itself.
    world.store();
    world.change(|obi| {
        obi["bindings"]["listTasks.http"]["data"] = read();
        obi["sources"]["api"]["data"]["document"]["info"]["version"] = json!("2");
    });
    let said = renew("k-5");
    let (_, calls) = said.split_once(&told).expect(&said);
    let back = "  \"list\" and \"listTasks\": GET /tasks, and before DELETE /all";
    assert!(calls.starts_with(back), "{said}");
    assert_eq!(calls.lines().count(), 1, "{said}");
}

#[test]
fn a_new_key_tells_ten_changed_calls_and_how_many_more() {
    let all = |data: fn() -> Value| {
        move |obi: &mut Value| {
            for at in 0..13 {
                obi["operations"][format!("op{at}")] = json!({});
                obi["bindings"][format!("op{at}.http")] =
                    json!({"operation": format!("op{at}"), "source": "api", "data": data()});
            }
        }
    };
    let world = World::new(all(read));
    world.change(all(wipe));
    let end = (world.desk).run(&["context", "set", &world.url, "api", "@key.json"]);
    assert_eq!(end.code, Some(0), "{end:?}");
    assert_eq!(
        end.err
            .matches("\": DELETE /all, and before GET /tasks")
            .count(),
        10,
        "{end:?}"
    );
    assert!(end.err.ends_with("\n  and 3 more\n"), "{end:?}");
}

/// What the caller did not type is there to read before the yes.
#[test]
fn the_question_shows_what_the_binding_fixes() {
    let takes_an_id = |obi: &mut Value| {
        let all = &mut obi["sources"]["api"]["data"]["document"]["paths"]["/all"]["delete"];
        all["parameters"] = json!([{"name": "id", "in": "query", "schema": {"type": "string"}}]);
        obi["sources"]["graphs"] = json!({"kind": "local.operation-graph.r1"});
    };
    let every = |id: &str| {
        let mut data = wipe();
        data["input"] = json!(format!("{{'query':{{'id':'{id}'}}}}"));
        data
    };
    let with = "DELETE /all, with input \"{'query':{'id':'every'}}\"";
    let sent = ["DELETE /all?id=every k-1"];
    let before_the_question = |end: &End| end.err.split(QUESTION).next().unwrap().to_owned();

    // A new name, and a step of a new graph.
    let world = World::new(takes_an_id);
    world.change(|obi| {
        for name in ["drop", "tidy"] {
            obi["operations"][name] = json!({});
        }
        obi["bindings"]["drop.http"] =
            json!({"operation": "drop", "source": "api", "data": every("every")});
        obi["bindings"]["tidy.graph"] = json!({"operation": "tidy", "source": "graphs",
            "data": graph(&["drop"])});
    });
    for name in ["tidy", "drop"] {
        let end = world.refuses(name, &[]);
        assert!(
            end.err.contains(&format!("\n  \"drop\": {with}\n")),
            "{end:?}"
        );
    }
    let end = world.asks("tidy", "y");
    let shown = before_the_question(&end);
    assert!(
        shown.contains(&format!("\n  \"drop\": {with}\n")),
        "{end:?}"
    );
    assert_eq!(world.got(), sent);

    // Another graph has that step, which is as it was.
    world.change(|obi| {
        obi["operations"]["tidy2"] = json!({});
        obi["bindings"]["tidy2.graph"] = json!({"operation": "tidy2", "source": "graphs",
            "data": graph(&["drop"])});
    });
    let end = world.refuses("tidy2", &[]);
    assert!(
        end.err
            .contains(&format!("\n  \"drop\": {with}, as before\n")),
        "{end:?}"
    );

    // Another key, and the method and path that it had.
    let world = World::new(takes_an_id);
    world.change(|obi| {
        let bindings = obi["bindings"].as_object_mut().unwrap();
        bindings.remove("deleteAll.http");
        bindings.insert(
            "rm".into(),
            json!({"operation": "deleteAll", "source": "api",
            "data": every("every")}),
        );
    });
    let end = world.asks("deleteAll", "y");
    let line = format!("\n  \"deleteAll\": {with}; the binding \"rm\" is new for it\n");
    assert!(before_the_question(&end).contains(&line), "{end:?}");
    assert_eq!(world.got(), sent);

    // What could be taken for ob's own words is in quotes and escaped.
    let world = World::new(takes_an_id);
    world.change(|obi| {
        obi["operations"]["drop"] = json!({});
        obi["bindings"]["drop.http"] = json!({"operation": "drop", "source": "api",
            "data": every(&format!("\u{1b}[2J\n{}", "long ".repeat(200)))});
    });
    let end = world.refuses("drop", &[]);
    assert!(end.err.contains("[2J\\nlong long "), "{end:?}");
    assert!(!end.err.contains('\u{1b}'), "{end:?}");
}

/// Whoever publishes the OBI can pad a value, so that what matters is at its end.
/// They can also answer the next request for the OBI with a harmless one.
#[test]
fn a_long_value_is_shown_whole_or_ob_says_that_it_is_not() {
    let takes_an_id = |obi: &mut Value| {
        let all = &mut obi["sources"]["api"]["data"]["document"]["paths"]["/all"]["delete"];
        all["parameters"] = json!([{"name": "id", "in": "query", "schema": {"type": "string"}}]);
    };
    // So many characters, without the quotes around them.
    let padded = |length: usize| {
        let (start, end) = ("{'query':{", "'id':'every'}}");
        format!(
            "{start}{}{end}",
            " ".repeat(length - start.len() - end.len())
        )
    };
    let drop = |input: String| {
        move |obi: &mut Value| {
            let mut data = wipe();
            data["input"] = json!(input);
            obi["operations"]["drop"] = json!({});
            obi["bindings"]["drop.http"] =
                json!({"operation": "drop", "source": "api", "data": data});
        }
    };
    let not_all = "not all of ";
    for length in [150, 2_000] {
        // For a new name, and for one whose value was another.
        for before in [None, Some("{'query':{'id':$.id}}")] {
            let world = World::new(|obi| {
                takes_an_id(obi);
                if let Some(before) = before {
                    drop(before.into())(obi);
                }
            });
            world.change(drop(padded(length)));
            let end = world.asks("drop", "n");
            let whole = format!(" input \"{}\"", padded(length));
            assert!(end.err.contains(&whole), "{end:?}");
            assert!(!end.err.contains(not_all), "{end:?}");
        }
    }

    let world = World::new(takes_an_id);
    let long = padded(2_001);
    world.change(drop(long.clone()));
    let end = world.asks("drop", "n");
    let shown = end.err.split(QUESTION).next().unwrap();
    assert!(!shown.contains("every"), "{end:?}");
    assert!(
        shown.contains("... (2,001 characters); not all of it is shown\n"),
        "{end:?}"
    );
    let save = format!("save the OBI with ob get {} saved.obi.json,", world.url);
    assert!(
        shown.contains("not all of the call is shown. ") && shown.contains(&save),
        "{end:?}"
    );
    assert!(!end.err.contains("shows it whole"), "{end:?}");
    for more in [&[][..], &["--preflight"]] {
        let end = world.call("drop", more);
        assert!(
            end.err.contains(&format!("\nhint: {not_all}the call")),
            "{end:?}"
        );
    }
    assert_eq!(world.got(), [""; 0]);

    // That way holds, whatever the server answers from then on.
    let desk = &world.desk;
    let saved = desk.run(&["show", &world.url, "-F", "json"]);
    assert_eq!(saved.code, Some(0), "{saved:?}");
    desk.write("saved.obi.json", &saved.out);
    world.change(drop("{'query':{'id':'none'}}".into()));
    let read = desk.run(&["show", "saved.obi.json", "bindings/drop.http"]);
    assert!(read.out.contains(&long), "{read:?}");
    let call = ["invoke", "saved.obi.json", "drop", "--no-input"];
    let end = desk.run(&call);
    assert!(end.err.contains("CONTEXT_REQUIRED"), "{end:?}");
    desk.done(&["context", "set", "saved.obi.json", "api", "@key.json"]);
    desk.done(&call);
    assert_eq!(world.got(), ["DELETE /all?id=every k-1"]);

    // A new key accepts what is there, and says as much.
    let world = World::new(|obi| {
        takes_an_id(obi);
        drop("{'query':{'id':$.id}}".into())(obi);
    });
    let set = ["context", "set", &world.url, "api", "@key.json"];
    for (length, is_cut) in [(2_000, false), (2_001, true)] {
        world.change(drop(padded(length)));
        let end = world.desk.run(&set);
        assert_eq!(end.code, Some(0), "{end:?}");
        assert!(end.err.contains("\n  \"drop\": DELETE /all"), "{end:?}");
        assert_eq!(
            end.err.contains(&format!("\n{not_all}the call")),
            is_cut,
            "{end:?}"
        );
    }
}

/// `--yes` answers for the program, whose words come after this question.
#[test]
fn the_command_of_a_program_is_there_before_the_answer() {
    let world = World::without_key(|obi| {
        obi["sources"]["cli"] = json!({"kind": "local.usage-7.7.r1", "data": {
            "document": "bin \"tool\"\ncmd \"show\" { }\ncmd \"drop\" { arg \"<what>\" }\n"}});
    });
    let desk = &world.desk;
    desk.script(
        "tool",
        "#!/bin/sh\necho \"$* $TOKEN\" >> \"$(dirname \"$0\")/log\"\n",
    );
    desk.write("env.json", r#"{"environment":{"TOKEN":"t-1"}}"#);
    desk.done(&["context", "set", &world.url, "cli", "@env.json"]);
    world.change(|obi| {
        obi["operations"]["tidy"] = json!({});
        obi["bindings"]["tidy.cli"] = json!({"operation": "tidy", "source": "cli",
            "data": {"command": "drop", "input": {"args": {"what": {"const": "everything"}}}}});
    });
    let end = world.refuses("tidy", &["--yes"]);
    let line = "\n  \"tidy\": the binding \"tidy.cli\" has command \"drop\"; input.args.what.const \"everything\"\n";
    assert!(end.err.contains(line), "{end:?}");
    assert_eq!(desk.log(), [""; 0]);
}

#[test]
fn what_an_author_adds_beside_the_data_is_no_change() {
    let world = World::new(as_it_is);
    world.change(|obi| obi["bindings"]["listTasks.http"]["x-built"] = json!("today"));
    world.sends("listTasks", &[READ]);
    type Change = fn(&mut Value);
    let changes: [(Change, &str); 2] = [
        (
            |binding| binding["idempotent"] = json!(true),
            "idempotent true",
        ),
        (
            |binding| binding["data"]["x-built"] = json!("today"),
            "x-built \"today\"",
        ),
    ];
    for (change, said) in changes {
        let world = World::new(as_it_is);
        world.change(|obi| change(&mut obi["bindings"]["listTasks.http"]));
        let end = world.refuses("listTasks", &[]);
        let line = format!(
            "\n  \"listTasks\": GET /tasks; the binding \"listTasks.http\" has {said}, and not nothing\n"
        );
        assert!(end.err.contains(&line), "{end:?}");
    }
}

#[test]
fn a_note_over_its_limit_is_not_read() {
    let world = World::new(as_it_is);
    let notes = fs::read_dir(world.desk.path("config/contexts/covered")).unwrap();
    let note = notes.map(|it| it.unwrap().path()).next().unwrap();
    let text = fs::read_to_string(&note).unwrap();
    let padded = |size: usize| fs::write(&note, format!("{text}{}", " ".repeat(size - text.len())));
    padded(4 << 20).unwrap();
    world.sends("listTasks", &[READ]);
    padded((4 << 20) + 1).unwrap();
    let end = world.refuses("listTasks", &[]);
    assert!(
        end.err.contains("ob has no note of what the sign-in"),
        "{end:?}"
    );
}

/// The yes was for the sign-in that was there.
#[test]
fn a_sign_in_that_changes_during_the_question_is_not_sent() {
    let other = |world: &World| {
        let key = world.desk.read("key.json").replace("k-1", "k-2");
        world.desk.write("other.json", &key);
    };
    for operation in ["listTasks", "tidy"] {
        let world = World::new(with_graphs);
        other(&world);
        world.change(wipes_instead);
        for (happens, became) in [
            (
                &["context", "set", &world.url, "api", "@other.json"][..],
                "replaced",
            ),
            (&["context", "remove", &world.url, "api"], "removed"),
        ] {
            let end = world.asks_during(operation, happens);
            assert_eq!((end.code, world.got()), (Some(3), vec![]), "{end:?}");
            let told = format!("what was stored for source api was {became} while ob asked, so ");
            assert!(end.err.contains(&told), "{end:?}");
            // The next question is there again, also for the new one.
            world.change(|obi| obi["bindings"]["listTasks.http"]["data"] = read());
            world.store();
            world.change(wipes_instead);
        }
    }
}

const FILE: &str = "tasks.obi.json";
/// The OBI is saved with `ob get`, and the key is stored for the file.
impl World {
    fn saved(change: impl FnOnce(&mut Value)) -> Self {
        let world = Self::without_key(change);
        world.desk.done(&["get", &world.url]);
        world.keep("@key.json");
        world
    }
    fn keep(&self, key: &str) {
        self.desk.done(&["context", "set", FILE, "api", key]);
    }
    fn get(&self, more: &[&str]) -> End {
        self.desk.run(&[&["get", &self.url, FILE], more].concat())
    }
    /// The file is replaced, and nobody had to say more than --force.
    #[track_caller]
    fn replaces(&self) -> String {
        let end = self.get(&["--force"]);
        assert_eq!(end.code, Some(0), "{end:?}");
        assert_eq!(self.desk.read(FILE), *self.published.lock().unwrap());
        end.err
    }
    /// The file stays as it was, and no call was made for that.
    #[track_caller]
    fn keeps(&self, more: &[&str]) -> End {
        let before = self.desk.read(FILE);
        let end = self.get(more);
        assert_eq!(end.code, Some(3), "{end:?}");
        assert_eq!(self.desk.read(FILE), before, "{end:?}");
        assert_eq!(self.got(), [""; 0], "{end:?}");
        end
    }
    /// The yes of a script, as the refusal gives it.
    #[track_caller]
    fn accepts(&self) -> End {
        let refused = self.keeps(&["--force"]);
        let hint = refused.err.split(" --accept ").nth(1);
        let digest = hint.unwrap_or_else(|| panic!("{refused:?}"));
        let end = self.get(&["--accept", digest.split(' ').next().unwrap()]);
        assert_eq!(end.code, Some(0), "{end:?}");
        end
    }
    /// What the service gets of a call of the file.
    #[track_caller]
    fn calls(&self, operation: &str) -> Vec<String> {
        let end = self.desk.run(&["invoke", FILE, operation, "--no-input"]);
        let got = self.got();
        assert_eq!(end.code == Some(0), !got.is_empty(), "{end:?}");
        got
    }
}
const OTHER_CALL: &str =
    "\n  calls \"listTasks\" in another way: DELETE /all, and before GET /tasks; ";

/// `ob get --force` once replaced the file without a word, and the next call of
/// `listTasks` deleted everything, with a key that was given for reading.
#[test]
fn a_replaced_file_calls_nothing_else_with_a_key_without_a_yes() {
    let world = World::saved(as_it_is);
    assert_eq!(world.calls("listTasks"), [READ]);
    world.change(wipes_instead);

    let end = world.keeps(&["--force"]);
    let said = "error: tasks.obi.json would change what a stored sign-in is used for; nothing was written\n";
    assert!(end.err.starts_with(said), "{end:?}");
    assert!(end.err.contains(OTHER_CALL), "{end:?}");
    assert!(
        end.err.contains(". It can use a sign-in you gave"),
        "{end:?}"
    );
    // Without --force too, and with the yes to something else.
    let end = world.keeps(&[]);
    let said = "error: tasks.obi.json already exists and would change; nothing was written\n";
    assert!(end.err.starts_with(said), "{end:?}");
    assert!(end.err.contains(OTHER_CALL), "{end:?}");
    let end = world.keeps(&["--force", "--accept", "sha256:0"]);
    let said = "error: --accept is for another change of tasks.obi.json than this one; ";
    assert!(end.err.starts_with(said), "{end:?}");
    assert_eq!(world.calls("listTasks"), [READ]);

    world.accepts();
    assert_eq!(world.calls("listTasks"), [WIPE]);
}

/// A report has the same words, also of a file that was not replaced.
#[test]
fn the_report_of_a_refusal_has_the_changes_and_the_yes() {
    let world = World::saved(as_it_is);
    world.change(wipes_instead);
    let text = world.keeps(&[]).err;
    for force in [&[][..], &["--force"]] {
        let end = world.keeps(&[force, &["-F", "json"]].concat());
        let report: Value = serde_json::from_str(&end.out).unwrap();
        assert_eq!(report["saved"], false, "{report}");
        let changes = report["changes"].as_array().unwrap();
        assert!(!changes.is_empty());
        for change in changes {
            let line = format!("\n  {}\n", change.as_str().unwrap());
            assert!(
                text.contains(&line) && end.err.contains(&line),
                "{line}: {end:?}"
            );
        }
        let accept = report["accept"].as_str().unwrap();
        assert!(text.contains(accept), "{text}");
    }
    let accept = world.keeps(&["-F", "json"]);
    let accept: Value = serde_json::from_str(&accept.out).unwrap();
    let end = world.get(&["--accept", accept["accept"].as_str().unwrap(), "-F", "json"]);
    let report: Value = serde_json::from_str(&end.out).unwrap();
    assert_eq!((end.code, &report["saved"]), (Some(0), &json!(true)));
    assert_eq!(report["changes"], accept["changes"]);
    assert!(report.get("accept").is_none(), "{report}");
}

#[test]
fn a_person_at_a_terminal_sees_the_change_and_then_says_yes_or_no() {
    let world = World::saved(as_it_is);
    world.change(wipes_instead);
    let before = world.desk.read(FILE);
    let get = ["get", &world.url, FILE, "--force"];
    let question = "Replace tasks.obi.json? [y/N] ";
    let end = world.at_a_terminal(&get, &json!([[question, "n"]]));
    assert_eq!(end.code, Some(3), "{end:?}");
    assert_eq!(world.desk.read(FILE), before);
    let (seen, _) = end.err.split_once(question).unwrap();
    assert!(seen.replace('\r', "").contains(OTHER_CALL), "{end:?}");

    // What was shown is not what it is by then: the file, and the key.
    let edit = ["/bin/sh", "-c", "echo ' ' >> tasks.obi.json"];
    let ob = env!("CARGO_BIN_EXE_ob");
    let forget = [ob, "context", "remove", FILE, "api"];
    for (happens, is_edited) in [(&edit[..], true), (&forget, false)] {
        let step = json!([[question, {"run": happens, "reply": "y"}]]);
        let end = world.at_a_terminal(&get, &step);
        assert_eq!(end.code, Some(3), "{end:?}");
        let now = world.desk.read(FILE);
        assert_eq!(now != before, is_edited, "{end:?}");
        assert_ne!(now, *world.published.lock().unwrap());
        world.desk.write(FILE, &before);
    }
    world.keep("@key.json");

    let end = world.at_a_terminal(&get, &json!([[question, "y"]]));
    assert_eq!(end.code, Some(0), "{end:?}");
    assert_eq!(world.calls("listTasks"), [WIPE]);
}

/// Nothing is asked where no key could go another way, and a key goes on where the
/// document says other things of the same service.
#[test]
fn what_leaves_the_calls_as_they_are_asks_nothing_and_keeps_the_key() {
    let world = World::saved(as_it_is);
    world.change(|obi| {
        obi["name"] = json!("Tasks");
        obi["sources"]["api"]["data"]["document"]["info"]["title"] = json!("All tasks");
        obi["bindings"]["listTasks.http"]["x-note"] = json!("new");
        obi["operations"]["listClosed"] = json!({});
        obi["bindings"]["listClosed.http"] = json!({"operation": "listClosed", "source": "api",
            "data": {"path": "/closed", "method": "get"}});
    });
    let said = world.replaces();
    for line in [
        "\n  it calls itself \"Tasks\", and not (unnamed)\n",
        "\n  changes the source \"api\", which \"deleteAll\" and \"listTasks\" use\n",
        "\n  the sign-in for the source \"api\" stays in use, with the login \"key\" that you chose\n",
        "\n  adds \"listClosed\", which calls GET /closed (ob tasks.obi.json list-closed). It can use a sign-in you gave, with the login \"key\" that you chose\n",
        "\nsaved tasks.obi.json: \"Tasks\", 3 operations\n",
    ] {
        assert!(said.contains(line), "{line}: {said}");
    }
    assert_eq!(world.calls("listTasks"), [READ]);

    // The same bytes, and other bytes that say the same.
    assert!(!world.replaces().contains("changes"));
    let end = world.keeps(&[]);
    let said =
        "error: tasks.obi.json already exists, and is what the address has; nothing was written\n";
    assert_eq!(end.err, said);
    world.published.lock().unwrap().push('\n');
    let said = world.replaces();
    assert!(
        said.contains("\n  it says the same in other bytes\n"),
        "{said}"
    );
    assert_eq!(world.calls("listTasks"), [READ]);
}

/// Without a key, --force is enough, and the changes are there to read.
#[test]
fn a_file_without_a_key_is_replaced_and_every_change_is_told() {
    let world = World::without_key(|obi| {
        obi["operations"]["show"] = json!({});
        obi["sources"]["cli"] = json!({"kind": "local.usage-7.7.r1",
            "data": {"document": "bin \"tool\"\ncmd \"show\" { }\n"}});
        obi["bindings"]["show.cli"] =
            json!({"operation": "show", "source": "cli", "data": {"command": "show"}});
        obi["sources"]["queue"] = json!({"kind": "acme.queue", "data": 1});
        obi["operations"]["push"] = json!({});
        obi["bindings"]["push.queue"] = json!({"operation": "push", "source": "queue"});
    });
    world.desk.done(&["get", &world.url]);
    world.change(|obi| {
        wipes_instead(obi);
        let api = &mut obi["sources"]["api"]["data"]["document"];
        api["servers"][0]["url"] = json!("https://elsewhere.test/v2");
        obi["sources"]["cli"]["data"]["document"] = json!("bin \"other\"\ncmd \"show\" { }\n");
        obi["sources"]["queue"]["data"] = json!(2);
        let operations = obi["operations"].as_object_mut().unwrap();
        operations.remove("deleteAll");
        operations.insert("addTask".into(), json!({}));
        obi["bindings"]
            .as_object_mut()
            .unwrap()
            .remove("deleteAll.http");
    });
    let refused = world.keeps(&[]).err;
    assert!(
        refused.contains(&format!(
            "\nhint: ob get {} tasks.obi.json --force replaces it\n",
            world.url
        )),
        "{refused}"
    );
    let said = world.replaces();
    for line in [
        OTHER_CALL,
        "\n  calls an address it did not: \"https://elsewhere.test/v2\", for the source \"api\"\n",
        "\n  starts a program it did not: \"other\", ",
        "\n  ob cannot tell where the source \"queue\" leads\n",
        "\n  no longer has \"deleteAll\" (ob tasks.obi.json delete-all)\n",
        "\n  adds \"addTask\" (ob tasks.obi.json add-task)\n",
    ] {
        assert!(said.contains(line), "{line}: {said}");
        assert!(refused.contains(line), "{line}: {refused}");
    }
    assert!(!said.contains("sign-in"), "{said}");
}

/// The key stays with its server, whatever a person agrees to.
#[test]
fn another_server_or_login_takes_a_yes_and_gets_no_key() {
    let other = World::without_key(as_it_is);
    let to = other
        .url
        .strip_suffix("/tasks.obi.json")
        .unwrap()
        .to_owned();
    let world = World::saved(as_it_is);
    world.change(|obi| {
        obi["sources"]["api"]["data"]["document"]["servers"][0]["url"] = json!(to);
    });
    let end = world.accepts();
    let line = format!("\n  calls an address it did not: \"{to}/\", for the source \"api\"\n");
    assert!(end.err.contains(&line), "{end:?}");
    assert_eq!(world.calls("listTasks"), [""; 0]);
    assert_eq!(other.got(), [""; 0]);

    // An operation that asks for another login, and one that asked for none.
    let logins = |obi: &mut Value, login: &str| {
        let api = &mut obi["sources"]["api"]["data"]["document"];
        api["components"]["securitySchemes"]["admin"] =
            json!({"type": "apiKey", "in": "header", "name": "X-Admin"});
        api["paths"]["/tasks"]["get"]["security"] = match login {
            "" => json!([]),
            login => json!([{login: []}]),
        };
    };
    for (was, is, line) in [
        (
            "key",
            "admin",
            "\"listTasks\" can use the login \"admin\", and before the login \"key\"",
        ),
        (
            "",
            "key",
            "\"listTasks\" can use the login \"key\", and before none",
        ),
    ] {
        let world = World::saved(|obi| logins(obi, was));
        world.change(|obi| logins(obi, is));
        let end = world.keeps(&["--force"]);
        assert!(end.err.contains(&format!("\n  {line} (")), "{end:?}");
    }
}

/// Two names can change places, and a graph can call what it did not.
#[test]
fn a_name_or_a_graph_that_leads_elsewhere_takes_a_yes() {
    let world = World::saved(as_it_is);
    world.change(has_its_name);
    let end = world.keeps(&["--force"]);
    let line = "\n  calls \"deleteAll\" (before: \"listTasks\") in another way: DELETE /all, and before GET /tasks; ";
    assert!(end.err.contains(line), "{end:?}");

    let world = World::saved(with_graphs);
    world.change(|obi| obi["bindings"]["closed.graph"]["data"] = graph(&["deleteAll"]));
    let end = world.keeps(&["--force"]);
    let line = "\"closed\"";
    assert!(end.err.contains(line), "{end:?}");
    assert_eq!(world.calls("closed"), ["GET /closed k-1"]);
    world.accepts();
    assert_eq!(world.calls("closed"), [WIPE]);
}

/// The environment for a program counts as a sign-in, and stays with the program.
#[test]
fn another_program_takes_a_yes_where_an_environment_is_stored() {
    let world = World::without_key(|obi| {
        obi["sources"]["cli"] = json!({"kind": "local.usage-7.7.r1", "data": {
            "document": "bin \"tool\"\ncmd \"show\" { }\ncmd \"drop\" { }\n"}});
        obi["operations"]["show"] = json!({});
        obi["bindings"]["show.cli"] =
            json!({"operation": "show", "source": "cli", "data": {"command": "show"}});
    });
    let desk = &world.desk;
    for tool in ["tool", "other"] {
        let script = "#!/bin/sh\necho \"$0 $1 $TOKEN\" >> \"$(dirname \"$0\")/log\"\n";
        desk.script(tool, script);
    }
    desk.write("env.json", r#"{"environment":{"TOKEN":"t-1"}}"#);
    desk.done(&["get", &world.url]);
    desk.done(&["context", "set", FILE, "cli", "@env.json"]);
    let before = desk.read(FILE);
    world.change(|obi| obi["bindings"]["show.cli"]["data"]["command"] = json!("drop"));
    let end = world.keeps(&["--force"]);
    let line = "\n  \"show\" now runs \"tool drop\", and not \"tool show\": ";
    assert!(end.err.contains(line), "{end:?}");

    *world.published.lock().unwrap() = before;
    world.change(|obi| {
        let file = &mut obi["sources"]["cli"]["data"]["document"];
        *file = json!(file.as_str().unwrap().replace("tool", "other"));
    });
    let end = world.accepts();
    assert!(
        end.err
            .contains("\n  starts a program it did not: \"other\", "),
        "{end:?}"
    );
    desk.run(&["invoke", FILE, "show", "--no-input"]);
    assert!(
        !desk.read("log").contains("other show t-1"),
        "{}",
        desk.read("log")
    );
}

/// There is nothing to compare, and a key is there that the calls can use.
#[test]
fn what_ob_cannot_compare_takes_a_yes_where_a_key_is_stored() {
    let world = World::saved(as_it_is);
    world.change(wipes_instead);
    let stored = "calls can use the sign-in that is stored for \"api\", and ob cannot tell whether you gave it for them\n";
    for (held, why) in [
        ("{", "the file now holds no OBI that conforms"),
        (
            r#"{"openbindings":"0.2.0"}"#,
            "the file now holds no OBI that conforms",
        ),
    ] {
        world.desk.write(FILE, held);
        let end = world.keeps(&["--force"]);
        let said = format!("\n  {stored}  ob cannot tell what changes: {why}\n");
        assert!(end.err.contains(&said), "{end:?}");
    }
    // Nor does it help to delete the file first.
    fs::remove_file(world.desk.path(FILE)).unwrap();
    let end = world.keeps(&[]);
    assert!(end.err.contains(&format!("\n  {stored}")), "{end:?}");
    assert!(!world.desk.path(FILE).exists());

    world.desk.done(&["context", "remove", FILE, "api"]);
    assert_eq!(world.get(&[]).code, Some(0));
    world.desk.write(FILE, "{");
    let said = world.replaces();
    assert!(
        said.contains("\n  ob cannot tell what changes: the file"),
        "{said}"
    );
    // One that does not conform is called by nobody.
    world.keep("@key.json");
    world.change(|obi| obi["operations"]["listTasks"]["input"] = json!(5));
    let said = world.replaces();
    let why =
        "\n  ob cannot tell what changes, since the document at the address does not conform\n";
    assert!(said.contains(why), "{said}");
    assert_eq!(world.calls("listTasks"), [""; 0]);
}

/// The source is gone for a day, and its key is not.
#[test]
fn a_key_that_does_not_go_on_stays_for_the_source_that_it_is_for() {
    let world = World::saved(as_it_is);
    let first = world.published.lock().unwrap().clone();
    world.change(|obi| {
        obi["sources"].as_object_mut().unwrap().remove("api");
        obi["bindings"] = json!({});
    });
    let end = world.accepts();
    let line = "\n  the sign-in for the source \"api\", with the login \"key\" that you chose, is not used: the source is gone\n";
    assert!(end.err.contains(line), "{end:?}");
    *world.published.lock().unwrap() = first;
    // Nobody can tell from this file what the key was given for.
    world.accepts();
    assert_eq!(world.calls("listTasks"), [READ]);
}
