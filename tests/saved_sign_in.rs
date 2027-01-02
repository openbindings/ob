//! A sign-in stored for an OBI goes out only for the calls that it was given for,
//! whether the OBI is at a URL or in a file. One server here publishes the OBI and
//! answers its calls, and notes each call with the key it got, so what was sent is
//! not told by `ob`.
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
const PICK: &str = "GET /pick without a key";
const QUESTION: &str = "[y/N] ";

/// Where the OBI is that is called.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Url,
    File,
}
/// Each of these holds for an OBI at its URL and for one in a file.
macro_rules! at_both_places {
    ($($test:ident)*) => {
        mod at_a_url {
            $(#[test] fn $test() { super::$test(super::Place::Url) })*
        }
        mod in_a_file {
            $(#[test] fn $test() { super::$test(super::Place::File) })*
        }
    };
}
at_both_places! {
    a_changed_binding_gets_no_sign_in_that_was_given_for_another
    a_new_binding_is_a_change_and_words_for_a_reader_are_none
    a_binding_is_compared_with_itself_and_with_no_other
    a_name_that_leads_elsewhere_is_another_call_though_that_operation_is_as_it_was
    a_new_name_is_asked_about_also_for_an_operation_that_is_as_it_was
    a_yes_is_for_this_call_and_is_remembered
    a_sign_in_without_a_note_is_asked_about_once
    what_is_too_large_to_note_is_asked_about_call_by_call
    a_preflight_says_that_ob_would_ask
    an_answer_that_is_stored_is_noted_and_a_later_choice_widens_nothing
    a_call_that_sends_no_stored_sign_in_asks_nothing
    all_steps_of_a_graph_are_settled_before_the_first
    the_sign_ins_of_two_sources_are_settled_together
    each_name_calls_what_it_did_through_the_same_binding
    a_new_key_tells_ten_changed_calls_and_how_many_more
    the_question_shows_what_the_binding_fixes
    what_an_author_adds_beside_the_data_is_no_change
    a_note_over_its_limit_is_not_read
    a_sign_in_that_changes_during_the_question_is_not_sent
    a_key_beside_a_note_for_another_one_is_asked_about
    an_answer_replaces_no_key_that_was_stored_since
}

/// A publisher who is also the service, and somebody who calls it.
struct World {
    desk: Desk,
    url: String,
    /// The OBI that is called: the one at the URL, or a file.
    doc: String,
    published: Arc<Mutex<String>>,
    got: Arc<Mutex<Vec<String>>>,
}
impl World {
    /// The key is stored for the OBI as it is now.
    fn at(place: Place, change: impl FnOnce(&mut Value)) -> Self {
        let world = Self::without_key_at(place, change);
        world.store();
        world
    }
    fn new(change: impl FnOnce(&mut Value)) -> Self {
        Self::at(Place::Url, change)
    }
    /// The same with the OBI in a file, which `change` edits.
    fn of_a_file(change: impl FnOnce(&mut Value)) -> Self {
        Self::at(Place::File, change)
    }
    fn without_key_at(place: Place, change: impl FnOnce(&mut Value)) -> Self {
        let mut world = Self::without_key(change);
        if place == Place::File {
            world.doc = "tasks.obi.json".into();
            world.change(as_it_is);
        }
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
                    _ => {
                        let key = head.lines().find_map(|line| {
                            let (name, value) = line.split_once(": ")?;
                            let named = |it: &str| name.eq_ignore_ascii_case(it);
                            (named("x-key") || named("authorization")).then(|| value.to_owned())
                        });
                        let key = key.unwrap_or_else(|| "without a key".into());
                        calls
                            .lock()
                            .unwrap()
                            .push(format!("{} {key}", line.join(" ")));
                        let picks = line[..] == ["GET", "/pick"];
                        if picks {
                            r#"{"one":{"query":{"id":"7"}},"all":{"query":{"id":"everything"}}}"#
                        } else {
                            "{}"
                        }
                        .into()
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
        let url = format!("{at}/tasks.obi.json");
        Self {
            desk,
            doc: url.clone(),
            url,
            published,
            got,
        }
    }
    fn store(&self) {
        self.desk
            .done(&["context", "set", &self.doc, "api", "@key.json"]);
    }
    /// The publisher, or whoever has the file, changes the OBI.
    fn change(&self, change: impl FnOnce(&mut Value)) {
        let mut published = self.published.lock().unwrap();
        let mut now = serde_json::from_str(&published).unwrap();
        change(&mut now);
        *published = now.to_string();
        if self.doc != self.url {
            self.desk.write(&self.doc, &published);
        }
    }
    fn call(&self, operation: &str, more: &[&str]) -> End {
        let call = ["invoke", &self.doc, operation, "--no-input"];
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
        self.terminal(operation, &[], &json!([[QUESTION, answer]]))
    }
    /// Something else happens while the question waits for its yes.
    fn asks_during(&self, operation: &str, happens: &[&str]) -> End {
        let run = [&[env!("CARGO_BIN_EXE_ob")][..], happens].concat();
        let steps = json!([[QUESTION, {"run": run, "reply": "y"}]]);
        self.terminal(operation, &[], &steps)
    }
    fn terminal(&self, operation: &str, more: &[&str], steps: &Value) -> End {
        let call = ["invoke", &self.doc, operation];
        let ob = self.desk.ob(&[&call[..], more].concat());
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
        "sources": {"api": {"kind": "local.openapi-3.1.r4", "data": {"document": api}}},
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

fn a_changed_binding_gets_no_sign_in_that_was_given_for_another(place: Place) {
    let world = World::at(place, as_it_is);
    world.sends("listTasks", &[READ]);
    world.change(wipes_instead);
    let end = world.refuses("listTasks", &[]);
    let url = &world.doc;
    let told = format!(
        "error: the sign-in for source api of {url} was not given for this call, and you have not agreed; the call was not sent (ERR_REFUSED)\n  "
    );
    assert!(end.err.contains(&told), "{end:?}");
    let line = "\"listTasks\": DELETE /all, and before GET /tasks";
    assert!(end.err.contains(line), "{end:?}");
    assert!(end.err.contains("hint: --context @FILE"), "{end:?}");
    for obsolete in ["runtime register", "interface:<name>"] {
        assert!(!end.err.contains(obsolete), "{end:?}");
    }

    // `--yes` is for programs. JSON says the same.
    let end = world.refuses("listTasks", &["--yes", "-F", "json"]);
    let error = end.json();
    assert_eq!(error["code"], "ERR_REFUSED", "{end:?}");
    assert_eq!(error["mayHaveTakenEffect"], false, "{end:?}");
    assert!(!end.err.contains("runtime register"), "{end:?}");
    assert!(!end.err.contains("interface:<name>"), "{end:?}");
    let details = error["details"].as_array().unwrap();
    assert!(details[0].as_str().unwrap().contains(line), "{end:?}");
    // At a terminal it does not answer the question either.
    let end = world.terminal("listTasks", &["--yes"], &json!([[QUESTION, "n"]]));
    assert_eq!((end.code, world.got()), (Some(3), vec![]), "{end:?}");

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

fn a_new_binding_is_a_change_and_words_for_a_reader_are_none(place: Place) {
    let world = World::at(place, as_it_is);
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

/// What another version of a file's source does with the key decides whether it
/// goes out. A changed title is not a reason to give it again.
#[test]
fn a_file_keeps_its_sign_in_where_the_use_is_the_same() {
    let world = World::of_a_file(as_it_is);
    world.sends("listTasks", &[READ]);
    let of_api = |obi: &mut Value, change: fn(&mut Value)| {
        change(&mut obi["sources"]["api"]["data"]["document"]);
    };
    world.change(|obi| of_api(obi, |api| api["info"]["title"] = json!("Your tasks")));
    world.sends("listTasks", &[READ]);
    let list = world
        .desk
        .run(&["context", "list", &world.doc, "api", "-F", "json"]);
    assert_eq!(
        serde_json::from_str::<Value>(&list.out).unwrap()["contexts"][0]["stale"],
        false,
        "{list:?}"
    );
    // It is as if it had been given for that version.
    world.store();
    world.change(|obi| of_api(obi, |api| api["info"]["title"] = json!("Tasks")));
    world.sends("listTasks", &[READ]);
}

/// The same JSON with each object's members in the other order.
fn reversed(value: &Value) -> String {
    match value {
        Value::Object(members) => {
            let members = members.iter().rev();
            let members: Vec<_> = members
                .map(|(name, value)| format!("{}:{}", json!(name), reversed(value)))
                .collect();
            format!("{{{}}}", members.join(","))
        }
        Value::Array(all) => {
            let all: Vec<_> = all.iter().map(reversed).collect();
            format!("[{}]", all.join(","))
        }
        _ => value.to_string(),
    }
}

/// What a publisher says to a reader of the description decides nothing about a call.
/// With the same words, another server, login or way to carry the key does.
#[test]
fn words_of_a_publisher_ask_for_no_sign_in_again() {
    fn api(obi: &mut Value) -> &mut Value {
        &mut obi["sources"]["api"]["data"]["document"]
    }
    let words = |obi: &mut Value| {
        let api = api(obi);
        api["info"] = json!({"title": "Your tasks", "version": "2", "summary": "Tasks",
            "description": "All of them", "termsOfService": "https://a.test/terms",
            "contact": {"name": "Ann", "email": "ann@a.test"}, "license": {"name": "MIT"}});
        api["tags"] = json!([{"name": "tasks", "description": "About tasks"}]);
        api["externalDocs"] = json!({"url": "https://a.test/docs"});
        api["servers"][0]["description"] = json!("in use");
        api["components"]["securitySchemes"]["key"]["description"] = json!("Ask Ann");
        let list = &mut api["paths"]["/tasks"]["get"];
        list["summary"] = json!("Your tasks");
        list["description"] = json!("Those that are open");
        list["tags"] = json!(["tasks"]);
        list["operationId"] = json!("yourTasks");
        list["responses"]["200"]["description"] = json!("The tasks");
    };
    let world = World::of_a_file(as_it_is);
    world.change(words);
    world.sends("listTasks", &[READ]);
    let text = world.desk.read(&world.doc);
    let other_order = reversed(&serde_json::from_str(&text).unwrap());
    assert_ne!(text, other_order);
    world.desk.write(&world.doc, &other_order);
    world.sends("listTasks", &[READ]);

    let elsewhere = World::without_key(as_it_is);
    let other = elsewhere.url.trim_end_matches("/tasks.obi.json");
    type Change<'a> = &'a dyn Fn(&mut Value);
    let server = |obi: &mut Value| api(obi)["servers"][0]["url"] = json!(other);
    let login = |obi: &mut Value| {
        api(obi)["components"]["securitySchemes"]["key"] =
            json!({"type": "http", "scheme": "bearer"});
    };
    let header = |obi: &mut Value| {
        api(obi)["components"]["securitySchemes"]["key"]["name"] = json!("X-Id");
    };
    let address = |obi: &mut Value| {
        api(obi)["components"]["securitySchemes"]["key"]["in"] = json!("query");
    };
    let hidden = |obi: &mut Value| {
        let was = api(obi)["components"]["securitySchemes"].clone();
        header(obi);
        api(obi)["securityDefinitions"] = was;
    };
    let changes: [(&str, Change<'_>); 5] = [
        ("a copy of the login before", &hidden),
        ("server", &server),
        ("login", &login),
        ("header", &header),
        ("address", &address),
    ];
    let published = world.published.lock().unwrap().clone();
    for (what, change) in changes {
        world.published.lock().unwrap().clone_from(&published);
        world.change(change);
        let end = world.call("listTasks", &[]);
        assert_eq!(end.code, Some(3), "{what}: {end:?}");
        assert_eq!((world.got(), elsewhere.got()), (vec![], vec![]), "{what}");
        world.desk.write(&world.doc, &other_order);
        world.sends("listTasks", &[READ]);
    }
}

/// A new server, another place to sign in, a key that would be in the address,
/// another kind, and a description that ob does not see: each time the key stays
/// where it is, and is there again for the version that it was given for.
#[test]
fn a_file_gives_no_sign_in_to_another_use_of_it() {
    let elsewhere = World::without_key(as_it_is);
    let other = elsewhere.url.trim_end_matches("/tasks.obi.json").to_owned();
    fn api(obi: &mut Value) -> &mut Value {
        &mut obi["sources"]["api"]["data"]["document"]
    }
    let connects =
        |at: &str| json!({"type": "openIdConnect", "openIdConnectUrl": format!("https://{at}/c")});
    let signs_in = |obi: &mut Value| {
        api(obi)["components"]["securitySchemes"]["key"] = connects("login.example.com");
    };
    type Change<'a> = &'a dyn Fn(&mut Value);
    let server = |obi: &mut Value| api(obi)["servers"] = json!([{"url": other}]);
    let provider = |obi: &mut Value| {
        api(obi)["components"]["securitySchemes"]["key"] = connects("other.example.com");
    };
    let address = |obi: &mut Value| {
        api(obi)["components"]["securitySchemes"]["key"]["in"] = json!("query");
    };
    let kind = |obi: &mut Value| {
        api(obi)["openapi"] = json!("3.0.4");
        obi["sources"]["api"]["kind"] = json!("local.openapi-3.0.r4");
    };
    let unseen = |obi: &mut Value| {
        obi["sources"]["api"]["data"] = json!({"location": format!("{other}/api.json")});
    };
    // Staleness describes the whole record. The security choice can still
    // apply to the same kind even when the credential must stay behind.
    let check_record = |world: &World, stale: bool| {
        let list = world
            .desk
            .run(&["context", "list", &world.doc, "api", "-F", "json"]);
        assert_eq!(list.code, Some(0));
        assert!(!list.out.contains("k-1") && !list.err.contains("k-1"));
        let report = serde_json::from_str::<Value>(&list.out).unwrap();
        assert_eq!(report["contexts"][0]["stale"], stale, "{list:?}");
        assert_eq!((world.got(), elsewhere.got()), (vec![], vec![]));
    };
    let cases: [(Change<'_>, Change<'_>, &str, &str, bool); 4] = [
        (
            &as_it_is,
            &server,
            READ,
            "calls go to other servers now",
            false,
        ),
        (
            &signs_in,
            &provider,
            "GET /tasks Bearer k-1",
            "people sign in for it at another place now",
            false,
        ),
        (
            &as_it_is,
            &address,
            READ,
            "it would be sent in an address, which services often keep",
            false,
        ),
        (&as_it_is, &kind, READ, "the source has another kind", true),
    ];
    for (first, later, sent, why, stale) in cases {
        let world = World::of_a_file(first);
        world.sends("listTasks", &[sent]);
        let before = world.desk.read(&world.doc);
        world.change(later);
        let end = world.call("listTasks", &[]);
        assert_eq!(end.code, Some(3), "{why}: {end:?}");
        assert!(
            end.err
                .contains(&format!("so this call does not use it: {why}\n")),
            "{end:?}"
        );
        assert!(!end.err.contains("k-1"), "{end:?}");
        assert_eq!((world.got(), elsewhere.got()), (vec![], vec![]), "{why}");
        check_record(&world, stale);
        world.desk.write(&world.doc, &before);
        world.sends("listTasks", &[sent]);
    }

    // An unavailable description stops the call before a sign-in challenge.
    let world = World::of_a_file(as_it_is);
    world.sends("listTasks", &[READ]);
    let before = world.desk.read(&world.doc);
    world.change(unseen);
    let end = world.call("listTasks", &[]);
    assert_eq!(end.code, Some(3), "{end:?}");
    assert!(
        end.err.contains("document-retrieval-unimplemented")
            && end.err.contains("the call was not sent"),
        "{end:?}"
    );
    assert!(!end.err.contains("k-1") && !end.out.contains("k-1"));
    check_record(&world, false);
    world.desk.write(&world.doc, &before);
    world.sends("listTasks", &[READ]);

    // Without the security choice the same server change leaves nothing
    // usable. The original file can still use its stored credential.
    let world = World::without_key_at(Place::File, as_it_is);
    let origin = world.url.trim_end_matches("/tasks.obi.json");
    let key = json!({"credentials": {origin: {"key": "k-1"}}});
    world.desk.write("key.json", &key.to_string());
    world.store();
    world.sends("listTasks", &[READ]);
    let before = world.desk.read(&world.doc);
    world.change(server);
    let end = world.call("listTasks", &[]);
    assert_eq!(end.code, Some(3), "{end:?}");
    assert!(end.err.contains("calls go to other servers now"), "{end:?}");
    assert!(!end.err.contains("k-1"));
    check_record(&world, true);
    world.desk.write(&world.doc, &before);
    world.sends("listTasks", &[READ]);
}

/// One of two keys goes on, and the call that needs the other one says why it has
/// none.
#[test]
fn a_file_keeps_one_of_two_sign_ins() {
    let two = |obi: &mut Value| {
        let api = &mut obi["sources"]["api"]["data"]["document"];
        api["components"]["securitySchemes"]["other"] =
            json!({"type": "apiKey", "in": "header", "name": "Authorization"});
        api["paths"]["/all"]["delete"]["security"] = json!([{"other": []}]);
    };
    let world = World::without_key_at(Place::File, two);
    let at = world.url.trim_end_matches("/tasks.obi.json").to_owned();
    let keys = json!({"credentials": {&at: {"key": "k-1", "other": "k-2"}}});
    world.desk.write("key.json", &keys.to_string());
    world.store();
    world.sends("deleteAll", &["DELETE /all k-2"]);
    world.change(|obi| {
        let api = &mut obi["sources"]["api"]["data"]["document"];
        api["components"]["securitySchemes"]["other"]["in"] = json!("query");
    });
    world.sends("listTasks", &[READ]);
    let end = world.call("deleteAll", &[]);
    assert_eq!((end.code, world.got()), (Some(3), vec![]), "{end:?}");
    let why = format!(
        "the sign-in \"other\" for {at} stored for api was given when api had different data, so this call does not use it: it would be sent in an address, which services often keep\n"
    );
    assert!(end.err.contains(&why), "{end:?}");
}

/// The two have swapped what they call, so that each was one that the operation
/// had. What the caller names is the binding, not what it held.
fn a_binding_is_compared_with_itself_and_with_no_other(place: Place) {
    let world = World::at(place, |obi| {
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

fn a_name_that_leads_elsewhere_is_another_call_though_that_operation_is_as_it_was(place: Place) {
    for name in ["listTasks", "list"] {
        let world = World::at(place, as_it_is);
        world.change(has_its_name);
        let end = world.refuses(name, &["--yes"]);
        let line = format!(
            "\"{name}\": DELETE /all, and before GET /tasks; the binding \"deleteAll.http\" is new for it\n"
        );
        assert!(end.err.contains(&line), "{end:?}");
        world.sends("deleteAll", &[WIPE]);
    }
    // Only the alias went over.
    let world = World::at(place, as_it_is);
    world.change(|obi| {
        obi["operations"] = json!({"listTasks": {}, "deleteAll": {"aliases": ["list"]}});
    });
    world.refuses("list", &[]);
    world.sends("listTasks", &[READ]);
}

/// Nobody gave the sign-in for a name that was not there.
fn a_new_name_is_asked_about_also_for_an_operation_that_is_as_it_was(place: Place) {
    let world = World::at(place, as_it_is);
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
    let world = World::at(place, as_it_is);
    world.change(|obi| {
        obi["operations"] = json!({"tasks.list": {"aliases": ["listTasks"]}, "deleteAll": {}});
        obi["bindings"]["listTasks.http"]["operation"] = json!("tasks.list");
    });
    world.sends("listTasks", &[READ]);
    world.refuses("tasks.list", &[]);
}

fn a_yes_is_for_this_call_and_is_remembered(place: Place) {
    let world = World::at(place, as_it_is);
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
        world.doc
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

fn a_sign_in_without_a_note_is_asked_about_once(place: Place) {
    let world = World::at(place, as_it_is);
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
            world.doc
        );
        assert!(end.err.contains(&told), "{end:?}");
        world.asks("listTasks", "y");
        assert_eq!(world.got(), [READ]);
        world.sends("listTasks", &[READ]);
        // Each other call is asked about when it is made.
        world.refuses("deleteAll", &[]);
    }
    // The note goes with the sign-in.
    world.desk.done(&["context", "remove", &world.doc, "api"]);
    assert!(!note.exists());
    let end = world.call("listTasks", &[]);
    assert!(end.err.contains("CONTEXT_REQUIRED"), "{end:?}");
    assert_eq!(world.got(), [""; 0]);
}

fn what_is_too_large_to_note_is_asked_about_call_by_call(place: Place) {
    let world = World::at(place, as_it_is);
    world.change(|obi| {
        obi["bindings"]["deleteAll.http"]["data"]["x-long"] = json!("long ".repeat(1 << 20));
    });
    let set = world
        .desk
        .run(&["context", "set", &world.doc, "api", "@key.json"]);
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

fn a_preflight_says_that_ob_would_ask(place: Place) {
    let world = World::at(place, as_it_is);
    let quiet = world.call("listTasks", &["--preflight"]);
    assert_eq!((quiet.code, &*quiet.err), (Some(0), ""), "{quiet:?}");
    world.change(wipes_instead);
    let end = world.call("listTasks", &["--preflight"]);
    assert_eq!((end.code, &end.out), (Some(0), &quiet.out), "{end:?}");
    let told = format!(
        "warning: ob would ask before this call: the sign-in for source api of {} was not given for this call\n  \"listTasks\": DELETE /all, and before GET /tasks\n",
        world.doc
    );
    assert!(end.err.contains(&told), "{end:?}");
    assert_eq!(world.got(), [""; 0]);
    // It is no answer.
    world.refuses("listTasks", &[]);
    // Neither is one at a terminal, which asks nothing here.
    let end = world.call("listTasks", &["--preflight", "--context", "@key.json"]);
    assert_eq!((end.code, &*end.err), (Some(0), ""), "{end:?}");
    assert_eq!(world.got(), [""; 0]);
}

/// A file is the only saved copy. Reading it does not depend on a registration.
#[test]
fn a_shortcut_to_a_saved_file_ignores_later_changes_at_the_address() {
    let world = World::without_key(as_it_is);
    let desk = &world.desk;
    desk.done(&["get", &world.url, "tasks.obi.json"]);
    desk.done(&["shortcut", "add", "tasks", "tasks.obi.json"]);
    desk.done(&["context", "set", "tasks", "api", "@key.json"]);
    world.change(wipes_instead);
    desk.done(&["invoke", "tasks", "listTasks", "--no-input"]);
    assert_eq!(world.got(), [READ]);
    assert!(!desk.path("config/interfaces").exists());
}

#[test]
fn a_file_stays_as_it_is() {
    let world = World::without_key(as_it_is);
    let desk = &world.desk;
    desk.done(&["get", &world.url, "tasks.obi.json"]);
    desk.done(&["context", "set", "tasks.obi.json", "api", "@key.json"]);
    assert!(desk.path("config/contexts/covered").is_dir());
    world.change(wipes_instead);
    desk.done(&["invoke", "tasks.obi.json", "listTasks", "--no-input"]);
    assert_eq!(world.got(), [READ]);
}

/// The description in a file is compared for the call that is made, and all of it
/// that can change what the call sends.
#[test]
fn a_file_is_asked_about_where_its_description_changes_the_request() {
    fn api(obi: &mut Value) -> &mut Value {
        &mut obi["sources"]["api"]["data"]["document"]
    }
    let takes_tags = |obi: &mut Value| {
        let tags = json!({"name": "tags", "in": "query",
            "schema": {"type": "array", "items": {"type": "string"}}});
        api(obi)["components"]["parameters"] = json!({"Tags": tags});
        let list = &mut api(obi)["paths"]["/tasks"]["get"];
        list["parameters"] = json!([{"$ref": "#/components/parameters/Tags"}]);
    };
    let of_tags = |obi: &mut Value, name: &str, value: Value| {
        api(obi)["components"]["parameters"]["Tags"][name] = value;
    };
    let world = World::of_a_file(takes_tags);
    let input = json!({"query": {"tags": ["a", "b"]}}).to_string();
    let call = ["--input", &input];
    let got = |end: End, sent: &str| {
        assert_eq!(
            (end.code, world.got()),
            (Some(0), vec![sent.into()]),
            "{end:?}"
        );
    };
    got(
        world.call("listTasks", &call),
        "GET /tasks?tags=a&tags=b k-1",
    );

    // Words, what holds anyway, and another operation.
    world.change(|obi| {
        of_tags(obi, "description", json!("Any of these"));
        of_tags(obi, "explode", json!(true));
        api(obi)["info"]["version"] = json!("2");
        api(obi)["paths"]["/closed"]["get"]["parameters"] =
            json!([{"name": "day", "in": "query", "schema": {}}]);
    });
    got(
        world.call("listTasks", &call),
        "GET /tasks?tags=a&tags=b k-1",
    );

    world.change(|obi| of_tags(obi, "explode", json!(false)));
    let end = world.refuses("listTasks", &call);
    let line = "\n  \"listTasks\": GET /tasks; its source is not what it was\n";
    assert!(end.err.contains(line), "{end:?}");
    world.sends("deleteAll", &[WIPE]);
    let end = world.terminal("listTasks", &call, &json!([[QUESTION, "y"]]));
    got(end, "GET /tasks?tags=a,b k-1");
    got(world.call("listTasks", &call), "GET /tasks?tags=a,b k-1");

    // Of another way to put the key into the request, too.
    world.change(|obi| api(obi)["components"]["securitySchemes"]["key"]["name"] = json!("X-Id"));
    world.refuses("listTasks", &call);
}

/// The note goes with the sign-in to the new place of the file.
#[test]
fn a_moved_file_is_asked_about_as_before() {
    let mut world = World::of_a_file(as_it_is);
    world.change(wipes_instead);
    let from = world.desk.path(&world.doc);
    world.doc = "moved.obi.json".into();
    fs::rename(from, world.desk.path(&world.doc)).unwrap();
    let moves = "Move it to moved.obi.json? [y/N] ";
    let end = world.terminal("deleteAll", &[], &json!([[moves, "y"]]));
    assert_eq!(
        (end.code, world.got()),
        (Some(0), vec![WIPE.into()]),
        "{end:?}"
    );
    let end = world.refuses("listTasks", &[]);
    let line = "\"listTasks\": DELETE /all, and before GET /tasks\n";
    assert!(end.err.contains(line), "{end:?}");
}

/// A second key is typed when a call needs it. Nobody gave either of the two for all
/// that the other one was given for.
#[test]
fn two_keys_that_were_given_at_two_times_share_only_what_both_saw() {
    let world = World::without_key_at(Place::File, |obi| {
        let api = &mut obi["sources"]["api"]["data"]["document"];
        api["components"]["securitySchemes"]["other"] =
            json!({"type": "apiKey", "in": "header", "name": "Authorization"});
        api["paths"]["/closed"]["get"]["security"] = json!([{"other": []}]);
        obi["operations"]["closed"] = json!({});
        obi["bindings"]["closed.http"] = json!({"operation": "closed", "source": "api",
            "data": {"path": "/closed", "method": "get"}});
    });
    let key = world
        .desk
        .read("key.json")
        .replace(r#""security":["key"],"#, "");
    let key = key.replace(r#","security":["key"]"#, "");
    assert!(!key.contains("security"), "{key}");
    world.desk.write("key.json", &key);
    world.store();
    let first = world.desk.read(&world.doc);
    world.change(wipes_instead);
    let steps = json!([["(not echoed):", "k-2"], ["[Y/n] ", "y"]]);
    let end = world.terminal("closed", &[], &steps);
    let sent = vec!["GET /closed k-2".to_owned()];
    assert_eq!((end.code, world.got()), (Some(0), sent), "{end:?}");
    world.sends("closed", &["GET /closed k-2"]);
    world.sends("deleteAll", &[WIPE]);
    // The first was given for another call, and the second not for that one.
    world.refuses("listTasks", &[]);
    world.desk.write(&world.doc, &first);
    world.refuses("listTasks", &[]);
}

/// As where ob is stopped after it has stored the key and before it has noted what for.
fn a_key_beside_a_note_for_another_one_is_asked_about(place: Place) {
    let world = World::at(place, as_it_is);
    let notes = world.desk.path("config/contexts/covered");
    let note = fs::read_dir(&notes)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let of_the_first = fs::read(&note).unwrap();
    let key = world.desk.read("key.json").replace("k-1", "k-2");
    world.desk.write("key.json", &key);
    world.store();
    world.sends("listTasks", &["GET /tasks k-2"]);
    fs::write(&note, of_the_first).unwrap();
    let end = world.refuses("listTasks", &[]);
    assert!(end.err.contains("ob has no note of what"), "{end:?}");
    // Also where it is the key that was there at first.
    let key = world.desk.read("key.json").replace("k-2", "k-1");
    world.desk.write("key.json", &key);
    let of_the_second = fs::read(&note).unwrap();
    world.store();
    fs::write(&note, of_the_second).unwrap();
    world.refuses("listTasks", &[]);
}

/// Somebody stores a key while another call waits for a person to type one.
fn an_answer_replaces_no_key_that_was_stored_since(place: Place) {
    let world = World::without_key_at(place, as_it_is);
    let ob = env!("CARGO_BIN_EXE_ob");
    let set = [ob, "context", "set", &world.doc, "api", "@key.json"];
    let steps = json!([
        ["(not echoed):", {"run": set, "reply": "k-2"}],
        ["[Y/n] ", "y"]
    ]);
    let end = world.terminal("listTasks", &[], &steps);
    assert_eq!(end.code, Some(0), "{end:?}");
    assert_eq!(world.got(), ["GET /tasks k-2"], "{end:?}");
    let told = "the answer for source api was not stored because";
    assert!(end.err.contains(told), "{end:?}");
    world.sends("listTasks", &[READ]);
}

/// A sign-in that a person types for a call is for the OBI as that call read it.
fn an_answer_that_is_stored_is_noted_and_a_later_choice_widens_nothing(place: Place) {
    let world = World::without_key_at(place, as_it_is);
    let steps = json!([["(not echoed):", "k-1"], ["[Y/n] ", "y"]]);
    let end = world.terminal("listTasks", &[], &steps);
    assert_eq!(
        (end.code, world.got()),
        (Some(0), vec![READ.into()]),
        "{end:?}"
    );
    world.sends("deleteAll", &[WIPE]);
    world.change(wipes_instead);
    world.desk.write("login.json", r#"{"security":["key"]}"#);
    for scope in [&["--all-operations"][..], &["--operation", "listTasks"]] {
        let set = ["context", "set", &world.doc, "api", "@login.json"];
        world.desk.done(&[&set[..], scope].concat());
        world.refuses("listTasks", &[]);
    }
}

/// A call that sends nothing that is stored asks nothing.
fn a_call_that_sends_no_stored_sign_in_asks_nothing(place: Place) {
    let world = World::at(place, as_it_is);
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
        .map(|node| ((*node).to_owned(), json!({"operation":node})))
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

fn all_steps_of_a_graph_are_settled_before_the_first(place: Place) {
    let world = World::at(place, with_graphs);
    let all = [READ, "GET /closed k-1"];
    world.sends("tidy", &all);

    // The last step, in a graph within the graph.
    world.change(|obi| obi["bindings"]["listClosed.http"]["data"] = wipe());
    let end = world.refuses("tidy", &["--yes"]);
    let told = format!(
        "error: the sign-in for source api of {} was not given for this call of \"tidy\", and you have not agreed; no step has begun (ERR_REFUSED)\n",
        world.doc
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

    let end = world.asks("tidy", "n");
    assert_eq!((end.code, world.got()), (Some(3), vec![]), "{end:?}");
    let end = world.asks("tidy", "y");
    assert_eq!(end.code, Some(0), "{end:?}");
    assert_eq!(end.err.matches(QUESTION).count(), 1, "{end:?}");
    assert_eq!(world.got(), [READ, WIPE]);
    world.sends("tidy", &[READ, WIPE]);
    // The yes was for all that this call does, also by itself.
    world.sends("listClosed", &[WIPE]);

    // Only the graph itself, or the one within it.
    for (graphs, more) in [("tidy", "tidy"), ("closed", "tidy"), ("closed", "closed")] {
        let world = World::at(place, with_graphs);
        let other = format!("{graphs}.graph");
        world.change(|obi| obi["bindings"][&other]["data"] = graph(&["deleteAll"]));
        let end = world.refuses(more, &[]);
        let line = format!("\n  \"{graphs}\": the binding \"{other}\" has ");
        assert!(end.err.contains(&line), "{end:?}");
        world.sends("listTasks", &[READ]);
    }
}

/// The steps send what is stored for two sources. Both are in the one refusal.
fn the_sign_ins_of_two_sources_are_settled_together(place: Place) {
    let world = World::at(place, |obi| {
        with_graphs(obi);
        obi["sources"]["more"] = obi["sources"]["api"].clone();
        obi["bindings"]["listClosed.http"]["source"] = json!("more");
    });
    let store = ["context", "set", &world.doc, "more", "@key.json"];
    world.desk.done(&store);
    world.sends("tidy", &[READ, "GET /closed k-1"]);
    world.change(|obi| {
        for binding in ["listTasks.http", "listClosed.http"] {
            obi["bindings"][binding]["data"] = wipe();
        }
    });
    let end = world.refuses("tidy", &[]);
    let told = format!(
        "error: the sign-ins for sources api and more of {} were not given for this call of \"tidy\", and you have not agreed; no step has begun (ERR_REFUSED)\n",
        world.doc
    );
    assert!(end.err.contains(&told), "{end:?}");
}

/// The environment that a person keeps for a program can hold a sign-in. From an
/// address it reaches no program, neither the one it was given for nor another.
#[test]
fn an_environment_stored_for_an_address_reaches_no_program() {
    let world = World::without_key(|obi| {
        obi["sources"]["cli"] = json!({"kind": "local.usage-7.7.r2", "data": {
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
    for command in ["show", "drop"] {
        world.change(|obi| obi["bindings"]["show.cli"]["data"]["command"] = json!(command));
        let end = world.refuses("show", &["--yes"]);
        let rule = "from an address ob starts no program";
        assert!(end.err.contains(rule), "{end:?}");
        assert!(!end.err.contains("t-1"), "{end:?}");
    }
    assert_eq!(desk.log(), [""; 0]);
    // The file is another document, and has what is stored for the file.
    desk.done(&["get", &world.url, "mine.obi.json"]);
    desk.done(&["context", "set", "mine.obi.json", "cli", "@env.json"]);
    desk.done(&["invoke", "mine.obi.json", "show"]);
    assert_eq!(desk.log(), ["drop t-1"]);
    let mine = desk.read("mine.obi.json");
    desk.write(
        "mine.obi.json",
        &mine.replace(r#""command":"drop""#, r#""command":"show""#),
    );
    let end = desk.run(&["invoke", "mine.obi.json", "show", "--no-input"]);
    assert_eq!(end.code, Some(3), "{end:?}");
    assert!(end.err.contains("was not given for this call"), "{end:?}");
    assert_eq!(desk.log(), ["drop t-1"]);
}

/// Two versions of a document have the same names, in other operations and with
/// other calls. The test knows what each name called before through each binding.
fn each_name_calls_what_it_did_through_the_same_binding(place: Place) {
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
        let world = World::at(place, put(first));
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
            "path": "/pick", "method": "get", "output": {"pointer":"/one"}}});
        obi["bindings"]["tidy.graph"] = json!({"operation": "tidy", "source": "graphs",
            "data": graph(&["pick", "deleteAll"])});
    };
    let world = World::new(steps);
    let first = [PICK, "DELETE /all?id=7 k-1"];
    world.sends("tidy", &first);
    let everything = |obi: &mut Value| {
        obi["bindings"]["pick.http"]["data"]["output"] = json!({"pointer":"/all"});
    };
    world.change(everything);
    let end = world.refuses("tidy", &["--yes"]);
    let line = "\n  \"pick\": GET /pick; the binding \"pick.http\" has output.pointer \"/all\", and not \"/one\"";
    assert!(end.err.contains(line), "{end:?}");
    let sent = "\n  it goes out with \"deleteAll\"\n";
    assert!(end.err.contains(sent), "{end:?}");
    assert!(end.err.contains("; no step has begun"), "{end:?}");
    // By itself it sends no sign-in, and the other is as it was.
    world.sends("pick", &[PICK]);
    world.sends("deleteAll", &[WIPE]);
    let end = world.asks("tidy", "y");
    let second = [PICK, "DELETE /all?id=everything k-1"];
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
    let line = "\n  \"pick\": GET /pick; as before, it has output.pointer \"/one\"; its source is not what it was\n";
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
        "\n  \"pick\": GET /pick, with output.pointer \"/one\", as before\n",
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

fn a_new_key_tells_ten_changed_calls_and_how_many_more(place: Place) {
    let all = |data: fn() -> Value| {
        move |obi: &mut Value| {
            for at in 0..13 {
                obi["operations"][format!("op{at}")] = json!({});
                obi["bindings"][format!("op{at}.http")] =
                    json!({"operation": format!("op{at}"), "source": "api", "data": data()});
            }
        }
    };
    let world = World::at(place, all(read));
    world.change(all(wipe));
    let end = (world.desk).run(&["context", "set", &world.doc, "api", "@key.json"]);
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
fn the_question_shows_what_the_binding_fixes(place: Place) {
    let takes_an_id = |obi: &mut Value| {
        let all = &mut obi["sources"]["api"]["data"]["document"]["paths"]["/all"]["delete"];
        all["parameters"] = json!([{"name": "id", "in": "query", "schema": {"type": "string"}}]);
        obi["sources"]["graphs"] = json!({"kind": "local.operation-graph.r1"});
    };
    let every = |id: &str| {
        let mut data = wipe();
        data["input"] = json!({"query":{"id":{"const":id}}});
        data
    };
    let with = "DELETE /all, with input.query.id.const \"every\"";
    let sent = ["DELETE /all?id=every k-1"];
    let before_the_question = |end: &End| end.err.split(QUESTION).next().unwrap().to_owned();

    // A new name, and a step of a new graph.
    let world = World::at(place, takes_an_id);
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
    let world = World::at(place, takes_an_id);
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
    let world = World::at(place, takes_an_id);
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
    let padded = |length: usize| format!("{}every", "x".repeat(length - 5));
    let drop = |input: String| {
        move |obi: &mut Value| {
            let mut data = wipe();
            data["input"] = json!({"query":{"id":{"const":input}}});
            obi["operations"]["drop"] = json!({});
            obi["bindings"]["drop.http"] =
                json!({"operation": "drop", "source": "api", "data": data});
        }
    };
    let not_all = "not all of ";
    for length in [150, 2_000] {
        // For a new name, and for one whose value was another.
        for before in [None, Some("other")] {
            let world = World::new(|obi| {
                takes_an_id(obi);
                if let Some(before) = before {
                    drop(before.into())(obi);
                }
            });
            world.change(drop(padded(length)));
            let end = world.asks("drop", "n");
            let whole = format!(" input.query.id.const \"{}\"", padded(length));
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
    world.change(drop("none".into()));
    let read = desk.run(&["show", "saved.obi.json", "bindings/drop.http"]);
    assert!(read.out.contains(&long), "{read:?}");
    let call = ["invoke", "saved.obi.json", "drop", "--no-input"];
    let end = desk.run(&call);
    assert!(end.err.contains("CONTEXT_REQUIRED"), "{end:?}");
    desk.done(&["context", "set", "saved.obi.json", "api", "@key.json"]);
    desk.done(&call);
    assert_eq!(world.got(), [format!("DELETE /all?id={long} k-1")]);

    // A new key accepts what is there, and says as much.
    let world = World::new(|obi| {
        takes_an_id(obi);
        drop("other".into())(obi);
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

fn what_an_author_adds_beside_the_data_is_no_change(place: Place) {
    let world = World::at(place, as_it_is);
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
        let world = World::at(place, as_it_is);
        world.change(|obi| change(&mut obi["bindings"]["listTasks.http"]));
        let end = world.refuses("listTasks", &[]);
        let line = format!(
            "\n  \"listTasks\": GET /tasks; the binding \"listTasks.http\" has {said}, and not nothing\n"
        );
        assert!(end.err.contains(&line), "{end:?}");
    }
}

fn a_note_over_its_limit_is_not_read(place: Place) {
    let world = World::at(place, as_it_is);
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
fn a_sign_in_that_changes_during_the_question_is_not_sent(place: Place) {
    let other = |world: &World| {
        let key = world.desk.read("key.json").replace("k-1", "k-2");
        world.desk.write("other.json", &key);
    };
    for operation in ["listTasks", "tidy"] {
        let world = World::at(place, with_graphs);
        other(&world);
        world.change(wipes_instead);
        for (happens, became) in [
            (
                &["context", "set", &world.doc, "api", "@other.json"][..],
                "replaced",
            ),
            (&["context", "remove", &world.doc, "api"], "removed"),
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

#[test]
fn identical_files_keep_separate_logins_through_shortcuts_and_removal() {
    let world = World::of_a_file(as_it_is);
    let desk = &world.desk;
    let copy = "copy.obi.json";
    desk.write(copy, &desk.read(&world.doc));
    let at = world.url.trim_end_matches("/tasks.obi.json");
    let other = json!({"credentials":{(at):{"key":"k-2"}}});
    desk.write("second.json", &other.to_string());
    desk.done(&["shortcut", "add", "first", &world.doc]);
    desk.done(&["shortcut", "add", "second", copy]);
    desk.done(&["context", "set", "second", "api", "@second.json"]);
    let call = |doc: &str, code, sent: &[&str]| {
        let end = desk.run(&["--no-input", doc, "listTasks"]);
        assert_eq!(end.code, Some(code), "{end:?}");
        assert_eq!(world.got(), sent, "{end:?}");
        for marker in ["k-1", "k-2"] {
            assert!(!end.err.contains(marker) && !end.out.contains(marker));
        }
    };
    for (first, second) in [("first", copy), (world.doc.as_str(), "second")] {
        call(first, 0, &[READ]);
        call(second, 0, &["GET /tasks k-2"]);
    }
    desk.done(&["context", "remove", "first", "api"]);
    call(&world.doc, 3, &[]);
    call("second", 0, &["GET /tasks k-2"]);
    desk.done(&["shortcut", "remove", "second"]);
    call(copy, 0, &["GET /tasks k-2"]);
}

#[test]
fn a_header_key_does_not_move_to_the_query_after_an_unsigned_version() {
    let world = World::without_key_at(Place::File, as_it_is);
    let at = world.url.trim_end_matches("/tasks.obi.json");
    world.desk.write(
        "key.json",
        &json!({"credentials":{(at):{"key":"k-1"}}}).to_string(),
    );
    world.store();
    world.sends("listTasks", &[READ]);
    world.change(|obi| {
        let api = &mut obi["sources"]["api"]["data"]["document"];
        for (path, verb) in [("/tasks", "get"), ("/closed", "get"), ("/all", "delete")] {
            api["paths"][path][verb]["security"] = json!([]);
        }
    });
    let open = world.call("listTasks", &[]);
    assert_eq!(
        (open.code, world.got()),
        (Some(0), vec!["GET /tasks without a key".to_owned()]),
        "{open:?}"
    );
    world.change(|obi| {
        let api = &mut obi["sources"]["api"]["data"]["document"];
        api["paths"]["/tasks"]["get"]["security"] = json!([{"key":[]}]);
        api["components"]["securitySchemes"]["key"]["in"] = json!("query");
    });
    let end = world.call("listTasks", &[]);
    assert_eq!((end.code, world.got()), (Some(3), vec![]), "{end:?}");
    assert!(
        end.err.contains("it would be sent in an address"),
        "{end:?}"
    );
    assert!(!end.err.contains("k-1") && !end.out.contains("k-1"));
}

#[test]
fn a_different_tenant_at_the_same_token_endpoint_gets_no_saved_login() {
    let tenant = |value: &str| {
        let url = format!("https://id.test/token?tenant={value}");
        json!({"type":"oauth2","flows":{"clientCredentials":{"tokenUrl":url,"scopes":{"read":""}}}})
    };
    let world = World::of_a_file(|obi| {
        let api = &mut obi["sources"]["api"]["data"]["document"];
        api["components"]["securitySchemes"]["key"] = tenant("private-one");
        api["paths"]["/tasks"]["get"]["security"] = json!([{"key":["read"]}]);
    });
    world.sends("listTasks", &["GET /tasks Bearer k-1"]);
    world.change(|obi| {
        obi["sources"]["api"]["data"]["document"]["components"]["securitySchemes"]["key"] =
            tenant("private-two");
    });
    let end = world.call("listTasks", &["--yes"]);
    assert_eq!((end.code, world.got()), (Some(3), vec![]), "{end:?}");
    assert!(
        end.err
            .contains("people sign in for it at another place now"),
        "{end:?}"
    );
    for marker in ["private-one", "private-two", "k-1"] {
        assert!(!end.err.contains(marker) && !end.out.contains(marker));
    }
}
