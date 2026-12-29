//! ob called through an OBI over its own commands, as docs/examples/ob.usage.kdl describes them.
//! Everything happens in a folder of the test, the store of ob included.
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

#[path = "support/job_contract.rs"]
mod job_contract;
#[path = "support/programs.rs"]
#[allow(dead_code, reason = "tests/usage_kind.rs needs more of it")]
mod programs;

#[path = "../src/commands/own_bindings.rs"]
mod own_bindings;
#[path = "support/partial_bindings.rs"]
mod partial;
use own_bindings::{FILE, FILE_BINDINGS};

fn bindings() -> impl Iterator<Item = (&'static str, &'static str)> {
    FILE_BINDINGS
        .into_iter()
        .map(|(name, data)| (name, partial::binding(name).unwrap_or(data)))
        .chain(REGISTRATION_BINDINGS)
}

/// The one command that no binding here has, and why.
const LEFT_OUT: [(&str, &str); 1] = [(
    "context set",
    "its value is a secret, which would become the input of an operation",
)];

/// Keep exercising the current registration commands in this test.
const REGISTRATION_BINDINGS: [(&str, &str); 9] = [
    (
        "registerInterface",
        r#"{"command": "runtime register", "format": "json",
        "input": {"args": {"name": "name", "obi": "file"}, "flags": {"at": "path"}}}"#,
    ),
    (
        "listInterfaces",
        r#"{"command": "runtime list", "format": "json"}"#,
    ),
    (
        "showInterface",
        r#"{"command": "runtime show", "format": "json", "input": {"args": {"name": "name"}}}"#,
    ),
    (
        "describeCommands",
        r#"{"command": "runtime describe", "stdoutFraming": "json", "input": {"args": {"name": "name"}}}"#,
    ),
    (
        "addCommand",
        r#"{"command": "runtime expose", "format": "json",
        "input": {"args": {"name": "name", "operation": "operation"}, "flags": {"at": "path"}}}"#,
    ),
    (
        "removeCommand",
        r#"{"command": "runtime unexpose",
        "input": {"args": {"name": "name"}, "flags": {"at": "path"}}}"#,
    ),
    (
        "updateInterface",
        r#"{"command": "runtime update", "format": "json",
        "input": {"args": {"name": "name", "obi": "file"}, "flags": {"accept": "digest"}}}"#,
    ),
    (
        "removeInterface",
        r#"{"command": "runtime remove", "input": {"args": {"name": "name"}}}"#,
    ),
    (
        "restoreInterface",
        r#"{"command": "runtime restore", "format": "json", "input": {"args": {"name": "name"}}}"#,
    ),
];

/// The commands that ob runs inside itself when the program is the same file.
const INSIDE: [&str; 2] = ["checkDocument", "callOperation"];

struct Desk {
    folder: tempfile::TempDir,
    /// Where `ob` is found.
    programs: PathBuf,
}
impl Desk {
    fn new(own: bool) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let ob = Path::new(env!("CARGO_BIN_EXE_ob"));
        let programs = match own {
            true => ob.parent().unwrap().to_owned(),
            // Another program than the ob that calls it, so it gets a process.
            false => {
                let programs = folder.path().join("bin");
                fs::create_dir(&programs).unwrap();
                programs::copy(ob, &programs.join(ob.file_name().unwrap()));
                programs
            }
        };
        let desk = Self { folder, programs };
        let mut document = json!({
            "openbindings": "0.2.0", "operations": {}, "bindings": {},
            "sources": {"ob": {"kind": "local.usage-7.7.r1", "data": {"document": FILE}}}
        });
        for (name, data) in bindings() {
            let data: Value = serde_json::from_str(data).unwrap();
            document["operations"][name] = json!({});
            document["bindings"][name] = json!({"operation": name, "source": "ob", "data": data});
        }
        desk.write("ob.obi", &document);
        desk
    }
    fn write(&self, name: &str, value: &Value) {
        fs::write(self.folder.path().join(name), value.to_string()).unwrap();
    }
    fn read(&self, name: &str) -> Value {
        serde_json::from_slice(&fs::read(self.folder.path().join(name)).unwrap()).unwrap()
    }
    fn ob(&self, args: &[&str]) -> Output {
        self.ob_in(self.folder.path(), args)
    }
    fn ob_in(&self, dir: &Path, args: &[&str]) -> Output {
        let mut ob = Command::new(env!("CARGO_BIN_EXE_ob"));
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
            ob.env_remove(key).env_remove(key.to_lowercase());
        }
        ob.args(args)
            .current_dir(dir)
            .env("OB_CONFIG_DIR", self.folder.path().join("config"))
            .env("PATH", &self.programs)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }
    fn called(
        &self,
        operation: &str,
        input: &Value,
        more: &[&str],
    ) -> (Option<i32>, String, String) {
        // From a file, since a document can be too long for a command line of Windows.
        self.write("input.json", input);
        let call = ["invoke", "ob.obi", operation, "--no-input"];
        let given = ["--input", "@input.json"];
        let given = if input.is_null() { &[][..] } else { &given };
        let ended = self.ob(&[&call, given, more].concat());
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (ended.status.code(), text(ended.stdout), text(ended.stderr))
    }
    /// The one value of a call.
    #[track_caller]
    fn call(&self, operation: &str, input: Value) -> Value {
        let (code, out, err) = self.called(operation, &input, &[]);
        assert_eq!(code, Some(0), "{operation}: {out} {err}");
        serde_json::from_str(&out).unwrap_or_else(|why| panic!("{operation}: {why}: {out} {err}"))
    }
    /// What a call says that does not come to an answer.
    #[track_caller]
    fn fails(&self, operation: &str, input: Value, code: i32) -> String {
        let (ended, out, err) = self.called(operation, &input, &[]);
        assert_eq!((ended, &*out), (Some(code), ""), "{operation}: {err}");
        err
    }
}

fn tasks() -> Value {
    json!({
        "openbindings": "0.2.0", "name": "Tasks",
        "operations": {"listTasks": {"output": {"type": "array"}}, "addTask": {"input": {"type": "object"}}}
    })
}

#[test]
fn every_command_has_a_binding_or_a_reason() {
    let cli = ob_usage::read(FILE.as_bytes()).unwrap();
    let paths = cli.commands.iter().map(|command| command.path.join(" "));
    let paths: BTreeSet<_> = paths.collect();
    // A group is no command of its own.
    let group = |path: &String| {
        paths
            .iter()
            .any(|other| other.starts_with(&format!("{path} ")))
    };
    let commands: BTreeSet<_> = paths
        .iter()
        .filter(|path| !path.is_empty() && !group(path))
        .cloned()
        .collect();
    let bound = bindings().map(|(_, data)| {
        let data: Value = serde_json::from_str(data).unwrap();
        data["command"].as_str().unwrap().to_owned()
    });
    let named = LEFT_OUT.iter().map(|(command, _)| (*command).to_owned());
    let all: Vec<_> = bound.chain(named).collect();
    assert_eq!(all.len(), commands.len());
    assert_eq!(BTreeSet::from_iter(all), commands);
}

/// Each command does its work through the OBI, in memory where ob can and with
/// a process where it cannot, or where the program is another file.
#[test]
fn ob_is_called_through_its_own_usage_file() {
    for own in [true, false] {
        let desk = Desk::new(own);
        for (operation, data) in bindings() {
            let any = json!({
                "file": "interface:documents", "key": "k", "from": "f", "operation": "validate", "input": {},
                "document": "{}", "contract": "c", "source": "s", "name": "n", "id": "i", "jobs": ["pull"],
                "shell": "zsh", "path": "p", "address": "https://a.test", "folder": ".", "word": "w"
            });
            let any = if data.contains("input") {
                any
            } else {
                Value::Null
            };
            let (code, out, err) = desk.called(operation, &any, &["--preflight"]);
            assert_eq!(code, Some(0), "{operation}: {err}");
            let run = &serde_json::from_str::<Value>(&out).unwrap()["run"];
            let inside = own && INSIDE.contains(&operation);
            let how = if inside { "memory" } else { "process" };
            assert_eq!(run["delivery"], how, "{operation}: {run}");
        }
        let described = desk.call("describeInterface", json!({}));
        for (name, _) in FILE_BINDINGS {
            assert_eq!(described["bindings"][name]["operation"], name);
        }
        documents(&desk);
        sources(&desk);
        this_installation(&desk);
        interfaces(&desk);
        shortcuts(&desk);
    }
}

fn documents(desk: &Desk) {
    let name = "Say \"größe\" 100% %PATH%";
    let made = desk.call("createDocument", json!({"name": name}));
    assert_eq!(
        made,
        json!({"openbindings": "0.2.0", "name": name, "operations": {}})
    );
    // Without a name the option is left out.
    let made = desk.call("createDocument", json!({}));
    assert_eq!(made, json!({"openbindings": "0.2.0", "operations": {}}));

    let text = tasks().to_string();
    assert_eq!(
        desk.call("showDocument", json!({"document": text})),
        tasks()
    );
    // Refused before anything is fetched, since the file is there.
    let get = json!({"address": "http://127.0.0.1:9", "file": "ob.obi"});
    let why = desk.fails("getDocument", get, 1);
    assert!(why.contains("ended with exit status 3: refused"), "{why}");
    let checked = desk.call("checkDocument", json!({"document": text}));
    assert_eq!(
        checked["documents"][0]["conclusion"], "conformant",
        "{checked}"
    );
    // Status 1 is an answer here, since the binding says so.
    let checked = desk.call("checkDocument", json!({"document": "{}"}));
    assert_eq!(
        checked["documents"][0]["conclusion"], "non-conformant",
        "{checked}"
    );

    desk.write("contract.obi", &tasks());
    let compare = |document: Value| {
        let input = json!({"document": document.to_string(), "contract": "contract.obi"});
        desk.call("compareDocuments", input)
    };
    let same = compare(tasks());
    let mut less = tasks();
    less["operations"]
        .as_object_mut()
        .unwrap()
        .remove("addTask");
    assert_ne!(compare(less), same);

    desk.write("mine.obi", &desk.call("createDocument", json!({})));
    let input = json!({"file": "mine.obi", "from": "contract.obi", "operations": ["listTasks"]});
    desk.call("copyOperations", input);
    let mine = desk.read("mine.obi");
    let copied: Vec<_> = mine["operations"].as_object().unwrap().keys().collect();
    assert_eq!(copied, ["listTasks"]);
    desk.call("embedSchemas", json!({"file": "mine.obi"}));
    assert_eq!(desk.read("mine.obi"), mine);

    let formatted = desk.call("formatDocument", json!({"document": text}));
    let formatted = formatted.as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(formatted).unwrap(), tasks());

    // The page's text for a status is what the caller reads.
    let why = desk.fails("showDocument", json!({"document": "not JSON"}), 1);
    assert!(
        why.contains(
            "ob show ended with exit status 2: bad arguments, a part the document does not have"
        ),
        "{why}"
    );
}

fn sources(desk: &Desk) {
    let answer =
        json!({"200": {"description": "Done", "content": {"application/json": {"schema": {}}}}});
    let api = json!({
        "openapi": "3.1.0", "info": {"title": "Notes", "version": "1"},
        "servers": [{"url": "http://127.0.0.1:9"}],
        "components": {"securitySchemes": {"key": {"type": "apiKey", "in": "header", "name": "X-Key"}}},
        "security": [{"key": []}],
        "paths": {"/notes": {"get": {"operationId": "listNotes", "responses": answer}}}
    });
    desk.write("api.json", &api);
    let mut add = json!({"file": "mine.obi", "key": "api", "from": "api.json"});
    desk.call("addSource", add.clone());
    desk.call("pullSource", json!({"file": "mine.obi", "key": "api"}));
    let mine = desk.read("mine.obi");
    assert!(mine["sources"]["api"].is_object() && mine["operations"]["listNotes"].is_object());

    // What the kind cannot give to an option is refused, and nothing is called.
    let refused = |operation: &str, input: &Value, why: &str| {
        let said = desk.fails(operation, input.clone(), 3);
        assert!(said.contains(why), "{said}");
        assert_eq!(desk.read("mine.obi"), mine);
    };
    add["native"] = json!("https://a.test/x");
    let several = "flags.native-file takes several words at once: that is not supported";
    refused("addSource", &add, several);
    let either =
        "flags.apply can be given with or without a value: value_optional is not supported";
    for apply in [json!(true), json!("listNotes")] {
        let input = json!({"file": "mine.obi", "key": "api", "apply": apply});
        refused("pullSource", &input, either);
    }

    desk.write(
        "key.json",
        &json!({"security": ["key"], "credentials": {"http://127.0.0.1:9": {"key": "k-1"}}}),
    );
    let set = desk.ob(&["context", "set", "mine.obi", "api", "@key.json"]);
    assert!(set.status.success(), "{set:?}");
    let stored = || desk.call("listContexts", json!({"file": "mine.obi"}));
    assert_eq!(stored()["contexts"].as_array().unwrap().len(), 1);
    desk.call(
        "removeContext",
        json!({"file": "mine.obi", "source": "api"}),
    );
    assert_eq!(stored()["contexts"], json!([]));
}

fn this_installation(desk: &Desk) {
    let kind = "local.usage-7.7.r1";
    let all = desk.call("listKinds", Value::Null);
    assert!(
        all["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["kind"] == kind),
        "{all}"
    );
    let one = desk.call("listKinds", json!({"kind": kind}));
    assert!(one.to_string().contains(kind) && one != all, "{one}");
    let script = desk.call("printCompletion", json!({"shell": "zsh"}));
    assert!(
        script.as_str().unwrap().starts_with("#compdef ob"),
        "{script}"
    );

    let document = job_contract::callable_pull();
    let added = desk.call(
        "addDelegate",
        json!({"document": document, "jobs": ["pull"]}),
    );
    let id = added["delegate"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{added}"));
    let there = || {
        let list = desk.call("listDelegates", Value::Null);
        list.to_string().contains(id)
    };
    assert!(there());
    desk.call("removeDelegate", json!({"id": id}));
    assert!(!there());
}

fn interfaces(desk: &Desk) {
    let register = json!({"name": "acme", "file": "contract.obi", "path": "shop"});
    desk.call("registerInterface", register.clone());
    let names = || {
        let list = desk.call("listInterfaces", Value::Null);
        let rows = list["interfaces"].as_array().unwrap().iter();
        rows.map(|row| row["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(), ["acme"]);
    // A second one of that name is refused, and the first stays.
    let why = desk.fails("registerInterface", register, 1);
    assert!(
        why.contains("exit status 3: refused, nothing registered"),
        "{why}"
    );

    let one = json!({"name": "acme", "operation": "addTask", "path": "add"});
    let shown = || {
        desk.call("showInterface", json!({"name": "acme"}))
            .to_string()
    };
    let before = shown();
    desk.call("addCommand", one);
    assert_ne!(shown(), before);
    desk.call("removeCommand", json!({"name": "acme", "path": "add"}));
    assert_eq!(shown(), before);

    let mut new = tasks();
    new["name"] = json!("New tasks");
    desk.write("new.obi", &new);
    let mut update = json!({"name": "acme", "file": "new.obi"});
    let why = desk.fails("updateInterface", update.clone(), 1);
    // The status's own text names the option too, without a digest.
    let mut words = why.split_whitespace();
    let digest = words.find(|word| word.starts_with("sha256:"));
    update["digest"] = json!(digest.unwrap_or_else(|| panic!("{why}")));
    desk.call("updateInterface", update);
    assert!(shown().contains("New tasks"));

    desk.call("restoreInterface", json!({"name": "documents"}));
    assert_eq!(names(), ["acme", "documents"]);
    let told = desk.call("describeCommands", json!({"name": "documents"}));
    assert!(told["operations"]["validate"].is_object(), "{told}");
    let call = json!({"file": "interface:documents", "operation": "validate", "input": {"document": "{}"}});
    assert_eq!(
        desk.call("callOperation", call)["conclusion"],
        "non-conformant"
    );
    for name in ["acme", "documents"] {
        desk.call("removeInterface", json!({"name": name}));
    }
    assert_eq!(names(), [""; 0]);
}

fn shortcuts(desk: &Desk) {
    let words = || {
        let list = desk.call("listFolder", json!({}));
        let rows = list["shortcuts"].as_array().unwrap().iter();
        rows.map(|row| (row["word"].clone(), row["state"].clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(words(), []);
    desk.call("addShortcut", json!({"word": "jobs", "file": "new.obi"}));
    assert_eq!(words(), [(json!("jobs"), json!("interface"))]);
    let folder = desk.call("listFolder", json!({"folder": "."}));
    assert!(folder.get("shortcuts").is_none(), "{folder}");
    desk.call("removeShortcut", json!({"word": "jobs"}));
    assert_eq!(words(), []);
}

/// A description names a location. Only a caller using the shortcut itself
/// follows a later change to that shortcut.
#[test]
fn a_saved_command_keeps_the_file_and_reads_it_again() {
    let supplier = |name: &str| {
        json!({
            "openbindings": "0.2.0",
            "operations": {"buildInvoice": {}},
            "sources": {"cmd": {"kind": "local.usage-7.7.r1", "data": {"document": FILE}}},
            "bindings": {"write": {"operation": "buildInvoice", "source": "cmd", "data": {
                "command": "init", "stdoutFraming": "json",
                "input": {"args": {"obi": {"const": "-"}}, "flags": {"name": {"const": name}}}
            }}}
        })
    };
    let desk = Desk::new(true);
    let home = desk.folder.path();
    let other = home.join("other");
    fs::create_dir(&other).unwrap();
    let file = "source file.json";
    desk.write(file, &supplier("Alpha"));
    desk.write("other.json", &supplier("Beta"));
    desk.write("other/source file.json", &supplier("Shadow"));
    let ok = |dir: &Path, args: &[&str]| {
        let run = desk.ob_in(dir, args);
        assert!(run.status.success(), "{args:?}: {run:?}");
        run.stdout
    };
    let shortcut = ["shortcut", "add", "orders", "other.json"];
    let remove = ["shortcut", "remove", "orders"];
    ok(home, &["shortcut", "add", "orders", file]);
    let from_word = ok(home, &["describe", "orders"]);
    let doc: Value = serde_json::from_slice(&from_word).unwrap();
    let bindings = doc["bindings"].as_object().unwrap();
    assert_eq!(bindings.len(), 1);
    let binding = bindings.values().next().unwrap();
    assert_eq!(binding["operation"], "buildInvoice");
    let words = binding["data"]["command"].as_array().unwrap();
    assert_eq!(words.len(), 2);
    assert_eq!(words[1], "buildInvoice");
    let absolute = words[0].as_str().unwrap();
    assert!(Path::new(absolute).is_absolute());
    assert_eq!(
        fs::canonicalize(absolute).unwrap(),
        fs::canonicalize(home.join(file)).unwrap()
    );
    for target in [absolute, file] {
        assert_eq!(ok(home, &["describe", target]), from_word);
    }
    let saved = other.join("saved.json");
    fs::write(&saved, &from_word).unwrap();
    let call = |args: &[&str], name: &str| {
        let got: Value = serde_json::from_slice(&ok(&other, args)).unwrap();
        assert_eq!(
            got,
            json!({"openbindings": "0.2.0", "name": name, "operations": {}})
        );
    };
    let direct = ["orders", "--exact", "buildInvoice"];
    let via = ["invoke", "saved.json", "buildInvoice", "--no-input"];
    ok(home, &remove);
    ok(home, &shortcut);
    call(&direct, "Beta");
    call(&via, "Alpha");
    ok(home, &remove);
    desk.write(file, &supplier("Revised"));
    call(&via, "Revised");
    fs::rename(home.join(file), home.join("aside.json")).unwrap();
    let missing = || {
        let out = desk.ob_in(&other, &via);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty());
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(
            err.contains(file) && err.contains("ERR_DOCUMENT_UNREADABLE"),
            "{err}"
        );
    };
    missing();
    // Even a live shortcut and a same-named file in the caller's folder
    // cannot take over the missing location.
    ok(home, &shortcut);
    missing();
    call(&direct, "Beta");
    assert_eq!(fs::read(saved).unwrap(), from_word);
}

/// The written interface describes its own inputs. Exercise all of them
/// separately from the partial projections above, on both delivery paths.
#[test]
fn written_commands_take_their_described_inputs() {
    for own in [true, false] {
        let desk = Desk::new(own);
        let output = desk.ob(&["describe"]);
        assert!(output.status.success());
        let writer: Value = serde_json::from_slice(&output.stdout).unwrap();
        desk.write("ob.obi", &writer);
        let cases = [
            ("createDocument", json!({})),
            (
                "getDocument",
                json!({"address":"http://127.0.0.1:9/ob.obi","file":"ob.obi"}),
            ),
            ("showDocument", json!({"document":"{}"})),
            ("checkDocument", json!({"document":"{}"})),
            (
                "compareDocuments",
                json!({"contract":"ob.obi","document":"{}"}),
            ),
            ("copyOperations", json!({"file":"target","from":"donor"})),
            ("embedSchemas", json!({"file":"target"})),
            ("formatDocument", json!({"document":"{}"})),
            (
                "addSource",
                json!({"file":"target","key":"a","from":"other"}),
            ),
            ("pullSource", json!({"file":"target"})),
            (
                "callOperation",
                json!({"file":"interface:documents","operation":"validate","input":{"document":"{}"}}),
            ),
            ("listKinds", Value::Null),
            ("listContexts", json!({"file":"ob.obi"})),
            ("removeContext", json!({"file":"target","source":"a"})),
            ("listFolder", Value::Null),
            ("addShortcut", json!({"word":"atlas","file":"ob.obi"})),
            ("removeShortcut", json!({"word":"atlas"})),
            ("addDelegate", json!({"document":"{}","jobs":["pull"]})),
            ("listDelegates", Value::Null),
            ("removeDelegate", json!({"id":"missing"})),
            ("describeInterface", Value::Null),
            ("printCompletion", json!({"shell":"zsh"})),
        ];
        let keys: BTreeSet<_> = cases.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            keys,
            FILE_BINDINGS.into_iter().map(|(name, _)| name).collect()
        );
        for (op, input) in cases {
            let (status, out, err) = desk.called(op, &input, &["--preflight"]);
            assert_eq!(status, Some(0), "{op}: {err}");
            let value: Value = serde_json::from_str(&out).unwrap();
            let delivery = if own && INSIDE.contains(&op) {
                "memory"
            } else {
                "process"
            };
            assert_eq!(value["run"]["delivery"], delivery, "{op}: {value}");
        }
        assert_eq!(desk.read("ob.obi"), writer);
    }
}

#[test]
fn written_commands_refuse_unknown_fields_before_acting() {
    let desk = Desk::new(true);
    let output = desk.ob(&["describe"]);
    assert!(output.status.success());
    let writer: Value = serde_json::from_slice(&output.stdout).unwrap();
    desk.write("ob.obi", &writer);
    let initial = json!({"openbindings":"0.2.0","operations":{}});
    desk.write("target", &initial);
    desk.write("donor", &tasks());
    for (op, input, unknown, hint) in [
        (
            "copyOperations",
            json!({"file":"target","from":"donor"}),
            "operation",
            "file, from, operations",
        ),
        (
            "embedSchemas",
            json!({"file":"target"}),
            "schema",
            "file, schemas",
        ),
        ("pullSource", json!({"file":"target"}), "apply", "file, key"),
        (
            "removeContext",
            json!({"file":"target","source":"a"}),
            "operation",
            "file, source",
        ),
        (
            "getDocument",
            json!({"address":"http://127.0.0.1:9/ob.obi","file":"ob.obi"}),
            "fil",
            "address, file",
        ),
        (
            "callOperation",
            json!({"file":"ob.obi","operation":"createDocument"}),
            "preflight",
            "file, input, operation",
        ),
        (
            "addSource",
            json!({"file":"target","from":"api.json","key":"api"}),
            "native",
            "file, from, key",
        ),
        (
            "addShortcut",
            json!({"file":"target","word":"journal"}),
            "dryRun",
            "file, word",
        ),
        (
            "removeShortcut",
            json!({"word":"journal"}),
            "dryRun",
            "word",
        ),
        (
            "addDelegate",
            json!({"document":"{}","jobs":["pull"]}),
            "dryRun",
            "document, jobs",
        ),
        ("removeDelegate", json!({"id":"test"}), "dryRun", "id"),
    ] {
        let mut extra = input.clone();
        extra[unknown] = json!("caller value");
        let mut metadata = input.clone();
        metadata["unrelated"] = json!("caller value");
        // Null passed to Desk means no --input at all.
        let unusual = ["", " ", "file,operation", "x.y", "é"].map(|key| {
            let mut obj = input.clone();
            obj[key] = Value::Null;
            obj
        });
        for bad in [Value::Null, extra, metadata].into_iter().chain(unusual) {
            for flags in [&["--preflight", "-Fjson"][..], &["-Fjson"][..]] {
                let (status, out, err) = desk.called(op, &bad, flags);
                assert_eq!(status, Some(3), "{op}: {out} {err}");
                assert!(out.is_empty());
                let error: Value = serde_json::from_str(err.lines().last().unwrap()).unwrap();
                assert_eq!(error["code"], "ERR_REFUSED", "{op}: {err}");
                assert_eq!(error["mayHaveTakenEffect"], false);
                assert!(err.contains(&format!("Use only {hint}.")), "{op}: {err}");
                assert!(!err.contains("caller value"));
                assert_eq!(desk.read("target"), initial);
            }
        }
    }
    let selected = json!({"file":"target","from":"donor","operations":"addTask"});
    desk.call("copyOperations", selected);
    assert_eq!(
        desk.read("target")["operations"],
        json!({"addTask":{"input":{"type":"object"}}})
    );
    assert_eq!(desk.read("ob.obi"), writer);
}

#[test]
fn written_commands_distinguish_preflight_from_an_unrecognized_option() {
    for own in [true, false] {
        let desk = Desk::new(own);
        let output = desk.ob(&["describe"]);
        assert!(output.status.success());
        let writer: Value = serde_json::from_slice(&output.stdout).unwrap();
        desk.write("ob.obi", &writer);

        // Exercise a real preflight and an invented safety option separately.
        let check = |op: &str, input: &Value| {
            let (code, out, err) = desk.called(op, input, &["--preflight"]);
            assert_eq!(code, Some(0), "{op}: {out} {err}");
            let mut extra = input.clone();
            extra["dryRun"] = json!(true);
            let why = desk.fails(op, extra, 3);
            assert!(why.contains("Use only "), "{op}: {why}");
        };
        let silent = |op: &str, input: &Value| {
            let (code, out, err) = desk.called(op, input, &[]);
            assert_eq!(code, Some(0), "{op}: {out} {err}");
            assert!(out.is_empty(), "{op}: {out}");
        };

        let shortcuts = || desk.call("listFolder", json!({}))["shortcuts"].clone();
        let add = json!({"word":"journal","file":"ob.obi"});
        check("addShortcut", &add);
        assert_eq!(shortcuts(), json!([]));
        silent("addShortcut", &add);
        let saved = shortcuts();
        assert_eq!(saved[0]["word"], "journal");
        let remove = json!({"word":"journal"});
        check("removeShortcut", &remove);
        assert_eq!(shortcuts(), saved);
        silent("removeShortcut", &remove);
        assert_eq!(shortcuts(), json!([]));

        let delegates = || desk.call("listDelegates", Value::Null);
        let before = delegates();
        for jobs in [json!("pull"), json!(["pull"])] {
            let register = json!({"document":job_contract::callable_pull(),"jobs":jobs});
            check("addDelegate", &register);
            assert_eq!(delegates(), before);
            let reply = desk.call("addDelegate", register);
            let id = reply["delegate"]["id"].as_str().unwrap();
            let remove = json!({"id":id});
            check("removeDelegate", &remove);
            assert!(delegates().to_string().contains(id));
            silent("removeDelegate", &remove);
            assert_eq!(delegates(), before);
        }

        desk.write("notes.obi", &tasks());
        desk.write(
            "api.json",
            &json!({
                "openapi":"3.1.0", "info":{"title":"Notes","version":"1"},
                "servers":[{"url":"http://127.0.0.1:9"}],
                "paths":{"/notes":{"get":{"operationId":"listNotes","responses":{
                    "200":{"description":"Done","content":{"application/json":{"schema":{}}}}
                }}}}
            }),
        );
        let path = desk.folder.path().join("notes.obi");
        let before = fs::read(&path).unwrap();
        let add = json!({"file":"notes.obi","key":"api","from":"api.json"});
        check("addSource", &add);
        assert_eq!(fs::read(&path).unwrap(), before);
        desk.call("addSource", add);
        assert!(desk.read("notes.obi")["sources"]["api"].is_object());
        assert_eq!(desk.read("ob.obi"), writer);
    }
}
