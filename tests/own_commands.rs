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

const FILE: &str = include_str!("../docs/examples/ob.usage.kdl");

/// The one command that no binding here has, and why.
const LEFT_OUT: [(&str, &str); 1] = [(
    "context set",
    "its value is a secret, which would become the input of an operation",
)];

/// An operation for each other command: its name, and the data of its binding.
const BINDINGS: [(&str, &str); 30] = [
    (
        "createDocument",
        r#"{"command": "init", "stdoutFraming": "json",
        "input": {"args": {"obi": {"const": "-"}}, "flags": {"name": "name"}}}"#,
    ),
    (
        "getDocument",
        r#"{"command": "get", "format": "json",
        "input": {"args": {"address": "address", "file": "file"}}}"#,
    ),
    (
        "showDocument",
        r#"{"command": "show", "format": "json",
        "input": {"args": {"obi": {"const": "-"}, "part": "part"}, "stdin": "document"}}"#,
    ),
    (
        "checkDocument",
        r#"{"command": "validate", "format": "json", "failure": [1],
        "input": {"args": {"obi": {"const": "-"}}, "stdin": "document"}}"#,
    ),
    (
        "compareDocuments",
        r#"{"command": "compat", "format": "json", "failure": [1],
        "input": {"args": {"obi": {"const": "-"}, "shared-contract": "contract"}, "stdin": "document"}}"#,
    ),
    (
        "copyOperations",
        r#"{"command": "merge", "format": "json",
        "input": {"args": {"obi": "file", "from": "from"}, "flags": {"operation": "operations"}}}"#,
    ),
    (
        "embedSchemas",
        r#"{"command": "bundle", "format": "json",
        "input": {"args": {"obi": "file", "uri": "schemas"}}}"#,
    ),
    (
        "formatDocument",
        r#"{"command": "fmt",
        "input": {"args": {"obi": {"const": "-"}}, "stdin": "document"}}"#,
    ),
    (
        "addSource",
        r#"{"command": "source add", "format": "json",
        "input": {"args": {"obi": "file", "key": "key"}, "flags": {"from": "from", "native-file": "native"}}}"#,
    ),
    (
        "pullSource",
        r#"{"command": "source pull", "format": "json",
        "input": {"args": {"obi": "file", "key": "key"}, "flags": {"apply": "apply"}}}"#,
    ),
    (
        "callOperation",
        r#"{"command": "invoke",
        "input": "{'args': {'obi': file, 'operation': operation}, 'flags': {'input': $string(input), 'no-input': true}}"}"#,
    ),
    (
        "listKinds",
        r#"{"command": "kind", "format": "json", "input": {"args": {"kind": "kind"}}}"#,
    ),
    (
        "listContexts",
        r#"{"command": "context list", "format": "json", "input": {"args": {"obi": "file"}}}"#,
    ),
    (
        "removeContext",
        r#"{"command": "context remove", "input": {"args": {"obi": "file", "source": "source"}}}"#,
    ),
    (
        "listFolder",
        r#"{"command": "list", "format": "json", "input": {"args": {"folder": "folder"}}}"#,
    ),
    (
        "addShortcut",
        r#"{"command": "shortcut add", "input": {"args": {"word": "word", "obi": "file"}}}"#,
    ),
    (
        "removeShortcut",
        r#"{"command": "shortcut remove", "input": {"args": {"word": "word"}}}"#,
    ),
    (
        "addDelegate",
        r#"{"command": "delegate add", "format": "json",
        "input": {"args": {"delegate-obi": {"const": "-"}}, "flags": {"job": "jobs"}, "stdin": "document"}}"#,
    ),
    (
        "listDelegates",
        r#"{"command": "delegate list", "format": "json"}"#,
    ),
    (
        "removeDelegate",
        r#"{"command": "delegate remove", "input": {"args": {"id": "id"}}}"#,
    ),
    (
        "printCompletion",
        r#"{"command": "completion", "input": {"args": {"shell": "shell"}}}"#,
    ),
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
        for (name, data) in BINDINGS {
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
        let mut ob = Command::new(env!("CARGO_BIN_EXE_ob"));
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
            ob.env_remove(key).env_remove(key.to_lowercase());
        }
        ob.args(args)
            .current_dir(self.folder.path())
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
    let bound = BINDINGS.iter().map(|(_, data)| {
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
        for (operation, data) in BINDINGS {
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
