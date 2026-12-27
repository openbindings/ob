//! The Tab key for the commands of registered interfaces: what ob answers
//! the scripts of `ob completion`, and what real shells make of it.
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

#[path = "support/shells.rs"]
mod shells;
use shells::installed;

struct Work(tempfile::TempDir);
impl Work {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    /// A program that finds this ob first, and only what this test registered.
    fn program(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut folders = vec![folder_of_ob().to_owned()];
        folders.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        let mut command = Command::new(program);
        command
            .current_dir(self.0.path())
            .env("OB_CONFIG_DIR", self.path("config"))
            .env("PATH", std::env::join_paths(folders).unwrap())
            .stdin(Stdio::null());
        command
    }
    fn ob(&self, args: &[&str]) -> String {
        let run = self.program(env!("CARGO_BIN_EXE_ob")).args(args).output();
        good(run.unwrap())
    }
    fn register(&self, name: &str, document: &Value, exposed: &[&[&str]]) {
        fs::write(self.path("document.obi"), document.to_string()).unwrap();
        self.ob(&["runtime", "register", name, "document.obi"]);
        for exposed in exposed {
            self.ob(&[&["runtime", "expose", name], *exposed].concat());
        }
    }
    fn record(&self, name: &str) -> PathBuf {
        self.path(&format!("config/interfaces/{name}.obi"))
    }
    /// What a script gets for the last of these words: the lines, and whether
    /// words of ob's own can stand there too. Nothing is ever said beside it.
    fn asked(&self, words: &[&str]) -> (Vec<String>, bool) {
        let (last, before) = words.split_last().unwrap();
        let run = (self.program(env!("CARGO_BIN_EXE_ob")))
            .args(["ob-complete", &format!("--last={last}")])
            .args(before)
            .output()
            .unwrap();
        assert!(run.stderr.is_empty(), "{words:?}: {run:?}");
        let own = match run.status.code() {
            Some(0) => false,
            Some(1) => true,
            _ => panic!("{words:?}: {run:?}"),
        };
        let lines = String::from_utf8(run.stdout).unwrap();
        (lines.lines().map(str::to_owned).collect(), own)
    }
    /// The words alone, where only a registered interface's can stand.
    fn words(&self, words: &[&str]) -> Vec<String> {
        let (lines, own) = self.asked(words);
        assert!(!own, "{words:?}");
        let word = |line: &String| line.split_once('\t').unwrap().0.to_owned();
        lines.iter().map(word).collect()
    }
}
fn folder_of_ob() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_ob")).parent().unwrap()
}
fn good(run: Output) -> String {
    assert!(run.status.success(), "{run:?}");
    String::from_utf8(run.stdout).unwrap()
}

fn tasks() -> Value {
    let input = json!({"type": "object", "required": ["status"], "properties": {
        "status": {"enum": ["open", "done"], "description": "Which ones"},
        "payload": {"type": "object", "properties": {"title": {"type": "string"}, "dueDate": {}}}
    }});
    json!({
        "openbindings": "0.2.0",
        "operations": {
            "listTasks": {"description": "List the tasks.\nMore about it.", "input": input},
            "show": {"description": "Named as a command of ob"},
            "issues:close": {}
        },
        "sources": {"s": {"kind": "example.none"}},
        "bindings": {"b": {"operation": "listTasks", "source": "s"}}
    })
}
const GROUP: &[&str] = &["--at", "my tasks"];
const ONE: &[&str] = &["listTasks", "--at", "find"];

#[test]
fn tab_knows_what_help_and_a_call_know() {
    let work = Work::new();
    assert_eq!(work.asked(&[""]), (vec![], true));
    work.register("tasks", &tasks(), &[GROUP, ONE]);
    // A path beside ob's own commands, and what it leads to.
    let paths = ["find\t\"listTasks\" of interface:tasks", "my\t"].map(String::from);
    assert_eq!(work.asked(&[""]), (paths.to_vec(), true));
    assert_eq!(work.asked(&["help", ""]), (paths.to_vec(), true));
    assert_eq!(work.asked(&["f"]).0, paths[..1]);
    assert_eq!(
        work.asked(&["my", ""]),
        (
            vec!["tasks\tevery operation of interface:tasks".into()],
            false
        )
    );
    // The listing names a command that ob cannot call, and so does Tab.
    let commands = [
        "issues:close\t",
        "list-tasks\tList the tasks.",
        "show\tNamed as a command of ob",
    ];
    for before in [&["my", "tasks"][..], &["help", "my", "tasks"]] {
        let asked = work.asked(&[before, &[""]].concat());
        assert_eq!(asked, (commands.map(String::from).to_vec(), false));
    }
    assert_eq!(work.words(&["my", "tasks", "--", "li"]), ["list-tasks"]);
    // The same options at both paths, after ob's own ones too.
    for path in [
        &["my", "tasks", "listTasks"][..],
        &["find"],
        &["--context", "@x.json", "--preflight", "find"],
    ] {
        let words = |rest: &[&str]| work.words(&[path, rest].concat());
        assert_eq!(
            words(&[""]),
            [
                "--payload",
                "--payload.due-date",
                "--payload.title",
                "--status",
                "--input",
                "--help"
            ]
        );
        assert_eq!(words(&["--status", ""]), ["open", "done"]);
        assert_eq!(words(&["--status=o"]), ["--status=open"]);
        assert_eq!(
            words(&["--status", "open", "--payload.t"]),
            ["--payload.title"]
        );
    }
    assert_eq!(work.asked(&["find", "--s"]).0, ["--status\tWhich ones"]);
    // The value of one of ob's own options, and a word that help ignores.
    assert!(work.words(&["--context", ""]).is_empty());
    assert!(work.words(&["help", "find", "--"]).is_empty());
    // ob's own commands and the lines that lead nowhere.
    for line in [
        &["show", ""][..],
        &["help", "show", ""],
        &["nothing", ""],
        &["--context", "x", "validate", ""],
        &["Ab", ""],
    ] {
        assert_eq!(work.asked(line), (vec![], true), "{line:?}");
    }
    // One path goes, and the other stays.
    work.ob(&["runtime", "unexpose", "tasks", "--at", "find"]);
    assert_eq!(work.asked(&[""]).0, ["my\t"]);
    assert_eq!(work.asked(&["find", ""]), (vec![], true));
    assert_eq!(work.words(&["my", "tasks", "list"]), ["list-tasks"]);
    work.ob(&["runtime", "remove", "tasks"]);
    assert_eq!(work.asked(&["my", "tasks", ""]), (vec![], true));
}

/// Tab offers the words of the version that is in place: the old ones up to
/// the yes, and then the new ones. Nothing that is stored is ever among them.
#[test]
fn tab_follows_an_update_and_shows_nothing_stored() {
    let work = Work::new();
    let origin = "http://127.0.0.1:9";
    let key = json!({"type": "apiKey", "in": "header", "name": "X-Key"});
    let api = json!({
        "openapi": "3.1.0", "info": {"title": "T", "version": "1"}, "servers": [{"url": origin}],
        "components": {"securitySchemes": {"staff-login": key, "guest-login": key}},
        "security": [{"staff-login": []}, {"guest-login": []}],
        "paths": {"/tasks": {"get": {"responses": {"200": {"description": "Done"}}}}}
    });
    let version = |operations: Value, bound: &str| {
        json!({
            "openbindings": "0.2.0", "operations": operations,
            "sources": {"api": {"kind": openbindings_openapi::KIND_31, "data": {"document": api}}},
            "bindings": {"b": {"operation": bound, "source": "api",
                "data": {"path": "/tasks", "method": "get"}}}
        })
    };
    let status =
        |values: [&str; 2]| json!({"type": "object", "properties": {"status": {"enum": values}}});
    let old = version(
        json!({"listTasks": {"input": status(["open", "done"])}, "closeTask": {}}),
        "listTasks",
    );
    // `listTasks` has another key now, and its command `find` follows it.
    let new = version(
        json!({
            "findTasks": {"aliases": ["listTasks"], "input": status(["open", "later"])},
            "addTask": {}
        }),
        "findTasks",
    );
    work.register("tasks", &old, &[GROUP, ONE]);
    let stored = json!({"credentials": {(origin): {"staff-login": "s3cr3t"}}});
    let login = json!({"security": ["staff-login"]});
    fs::write(work.path("key.json"), stored.to_string()).unwrap();
    fs::write(work.path("login.json"), login.to_string()).unwrap();
    let set = ["context", "set", "interface:tasks", "api"];
    work.ob(&[&set[..], &["@key.json"]].concat());
    work.ob(&[&set[..], &["--operation", "listTasks", "@login.json"]].concat());

    // Every word and text that Tab gives, with those of these places apart.
    let offered = || {
        let group = work.words(&["my", "tasks", ""]);
        let values = work.words(&["find", "--status", ""]);
        let mut all = work.asked(&[""]).0;
        for command in &group {
            all.extend(work.asked(&["my", "tasks", command, ""]).0);
            all.extend(work.asked(&["my", "tasks", command, "--"]).0);
        }
        all.extend(work.asked(&["my", "tasks", ""]).0);
        all.extend(work.asked(&["find", ""]).0);
        let all = all.join("\n");
        for held in ["s3cr3t", "-login", "127.0.0.1", "X-Key"] {
            assert!(!all.contains(held), "{held}: {all}");
        }
        (group, values, all)
    };
    let before = offered();
    assert_eq!(before.0, ["close-task", "list-tasks"]);
    assert_eq!(before.1, ["open", "done"]);
    assert!(before.2.contains("find\t\"listTasks\" of interface:tasks"));

    fs::write(work.path("document.obi"), new.to_string()).unwrap();
    let refused = (work.program(env!("CARGO_BIN_EXE_ob")))
        .args(["runtime", "update", "tasks"])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(3), "{refused:?}");
    assert_eq!(offered(), before);
    let review = String::from_utf8(refused.stderr).unwrap();
    let (_, digest) = review.split_once("--accept ").unwrap();
    let digest = digest.split(' ').next().unwrap();
    work.ob(&["runtime", "update", "tasks", "--accept", digest]);

    let after = offered();
    // The name before is an alias now, and stays a word of its own.
    assert_eq!(after.0, ["add-task", "find-tasks", "listTasks"]);
    assert_eq!(after.1, ["open", "later"]);
    assert!(after.2.contains("find\t\"findTasks\" of interface:tasks"));
    assert_eq!(
        work.words(&["my", "tasks", "listTasks", "--st"]),
        ["--status"]
    );
}

/// A file as the first word has the words that a registered interface of the same
/// document has.
#[test]
fn tab_knows_the_words_of_a_file() {
    let work = Work::new();
    work.register("tasks", &tasks(), &[GROUP]);
    fs::create_dir(work.path("api")).unwrap();
    for name in ["my tasks.json", "api/tasks"] {
        fs::write(work.path(name), tasks().to_string()).unwrap();
    }
    for file in ["my tasks.json", "./my tasks.json", "api/tasks"] {
        for after in [
            &[""][..],
            &["l"],
            &["--exact", ""],
            &["--", ""],
            &["list-tasks", ""],
            &["listTasks", "--status", ""],
            &["list-tasks", "--status=o"],
        ] {
            let of = |path: &[&str]| work.asked(&[path, after].concat());
            let registered = of(&["my", "tasks"]);
            assert!(!registered.0.is_empty(), "{after:?}");
            assert_eq!(of(&[file]), registered, "{file} {after:?}");
            assert_eq!(of(&["--preflight", file]), registered);
        }
        assert_eq!(work.words(&["help", file, "li"]), ["list-tasks"]);
    }
    // What is no document, or not there, gives nothing.
    fs::write(work.path("half.json"), &tasks().to_string()[..99]).unwrap();
    for file in ["half.json", "none.json", "api/", ".", "https://a.test/x"] {
        assert_eq!(work.asked(&[file, ""]), (vec![], false), "{file}");
    }
}

#[test]
fn tab_knows_a_shortcut_and_what_it_stands_for() {
    let work = Work::new();
    fs::write(work.path("my tasks.json"), tasks().to_string()).unwrap();
    work.ob(&["shortcut", "add", "tt", "my tasks.json"]);
    work.ob(&["shortcut", "add", "gone", "my tasks.json"]);
    // The folder as the system names it to ob, which looks nothing up: Windows keeps the
    // spelling a person came by, even a short one such as RUNNER~1.
    let folder = work.0.path();
    let folder = match cfg!(windows) {
        true => folder.to_owned(),
        false => folder.canonicalize().unwrap(),
    };
    let whole = folder.join("my tasks.json").display().to_string();
    let both = [format!("gone\t{whole}"), format!("tt\t{whole}")];
    assert_eq!(work.asked(&[""]), (both.to_vec(), true));
    assert_eq!(work.asked(&["help", ""]).0, both);
    assert_eq!(work.asked(&["t"]), (both[1..].to_vec(), true));
    // To remove one takes its word. Whatever else ob takes there stays.
    assert_eq!(
        work.asked(&["shortcut", "remove", ""]),
        (both.to_vec(), true)
    );
    assert_eq!(work.asked(&["shortcut", "add", ""]), (vec![], true));
    for after in [
        &[""][..],
        &["l"],
        &["--exact", ""],
        &["list-tasks", ""],
        &["listTasks", "--status", ""],
    ] {
        let of = |word: &str| work.asked(&[&[word], after].concat());
        let file = of("my tasks.json");
        assert!(!file.0.is_empty(), "{after:?}");
        assert_eq!(of("tt"), file, "{after:?}");
        assert_eq!(work.asked(&[&["--preflight", "tt"], after].concat()), file);
    }
    assert_eq!(work.words(&["help", "tt", "li"]), ["list-tasks"]);
    // Beside the files that the shell offers, wherever an interface goes and nowhere
    // else.
    for before in [
        &["show"][..],
        &["validate", "a.json", "-q"],
        &["compat", "a.json"],
        &["merge", "a.json"],
        &["fmt", "--"],
        &["source", "pull"],
        &["source", "add", "--from", "x"],
        &["invoke", "--timeout", "5s"],
        &["context", "set"],
        &["runtime", "register", "name"],
        &["delegate", "add"],
    ] {
        assert_eq!(
            work.asked(&[before, &["t"]].concat()),
            (both[1..].to_vec(), true),
            "{before:?}"
        );
    }
    for before in [
        &["init"][..],
        &["show", "a.json"],
        &["source"],
        &["source", "add", "a.json", "key", "--from"],
        &["invoke", "a.json"],
        &["kind"],
        &["list"],
        // It takes an address, and both stand for a file.
        &["get"],
    ] {
        assert_eq!(
            work.asked(&[before, &["t"]].concat()).0,
            [""; 0],
            "{before:?}"
        );
    }
    // An exposed command goes first, and is offered once.
    work.register("other", &tasks(), &[&["--at", "gone"]]);
    let offered = work.asked(&[""]).0;
    let exposed = "gone\tevery operation of interface:other".to_owned();
    assert_eq!(offered, [exposed, both[1].clone()]);
    // A file that is gone gives nothing, and nor does a damaged store.
    fs::remove_file(work.path("my tasks.json")).unwrap();
    assert_eq!(work.asked(&["tt", ""]), (vec![], false));
    fs::write(work.path("config/shortcuts/shortcuts.json"), "{").unwrap();
    assert_eq!(work.asked(&["tt", ""]), (vec![], true));
}

/// Neither a record nor a document that ob cannot use says anything, or
/// takes the words of another registered interface away.
#[test]
fn what_ob_cannot_read_gives_no_word() {
    let work = Work::new();
    work.register("good", &tasks(), &[&["--at", "good"]]);
    work.register("bad", &tasks(), &[&["--at", "bad"]]);
    let whole = fs::read_to_string(work.record("bad")).unwrap();
    // The document alone: its path is known.
    fs::write(work.record("bad"), whole.replace("listTasks", "lostTasks")).unwrap();
    assert!(work.words(&["bad", ""]).is_empty());
    assert_eq!(work.asked(&[""]).0.len(), 2);
    fs::write(work.record("bad"), "damaged").unwrap();
    assert_eq!(work.asked(&["bad", ""]), (vec![], true));
    assert_eq!(
        work.asked(&[""]).0,
        ["good\tevery operation of interface:good"]
    );
    assert_eq!(work.words(&["good", "li"]), ["list-tasks"]);
    fs::remove_dir_all(work.path("config/interfaces")).unwrap();
    fs::write(work.path("config/interfaces"), "no folder").unwrap();
    assert_eq!(work.asked(&["good", ""]), (vec![], true));
}

/// The bytes of every file below a folder, by name.
fn files(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    for item in fs::read_dir(folder).unwrap() {
        let path = item.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            let bytes = fs::read(&path).unwrap();
            found.push((path, bytes));
        }
    }
    found.sort();
    found
}

/// The service's port hears nothing, the program does not run, and no file
/// is made or changed.
#[test]
#[ignore = "requires a loopback socket; run with --ignored on a socket-enabled host"]
fn tab_calls_nothing_and_writes_nothing() {
    let work = Work::new();
    let service = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    service.set_nonblocking(true).unwrap();
    let origin = format!("http://{}", service.local_addr().unwrap());
    let input = json!({"type": "object", "properties": {"id": {"enum": ["a", "b"]}}});
    let api = json!({
        "openapi": "3.1.0", "info": {"title": "T", "version": "1"}, "servers": [{"url": origin}],
        "paths": {"/open": {"get": {"responses": {"200": {"description": "Done"}}}}}
    });
    let program = work.path("program").display().to_string();
    let usage = format!("name \"program\"\nbin {}\n", json!(program));
    let document = json!({
        "openbindings": "0.2.0",
        "operations": {"web": {"input": input}, "local": {"input": input}},
        "sources": {
            "api": {"kind": openbindings_openapi::KIND_31, "data": {"document": api}},
            "usage": {"kind": "local.usage-7.7.r1", "data": {"document": usage}}
        },
        "bindings": {
            "web.api": {"operation": "web", "source": "api", "data": {"path": "/open", "method": "get"}},
            "local.usage": {"operation": "local", "source": "usage", "data": {}}
        }
    });
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::write(work.path("program"), "#!/bin/sh\necho > \"$0.ran\"\n").unwrap();
        fs::set_permissions(work.path("program"), fs::Permissions::from_mode(0o755)).unwrap();
    }
    work.register("both", &document, &[&["--at", "both"]]);
    let before = files(work.0.path());
    for words in [
        &[""][..],
        &["both", ""],
        &["both", "web", ""],
        &["both", "web", "--id", ""],
        &["both", "local", "--id="],
        &["./document.obi", ""],
        &["document.obi", "web", "--id", ""],
        &["document.obi", "local", "--id="],
    ] {
        assert!(!work.asked(words).0.is_empty(), "{words:?}");
    }
    let address = format!("{origin}/document.obi");
    assert!(work.asked(&[&address, ""]).0.is_empty());
    assert_eq!(files(work.0.path()), before);
    let heard = service.accept().map(drop).map_err(|e| e.kind());
    assert_eq!(heard, Err(std::io::ErrorKind::WouldBlock));
}

/// A document whose every name and text attacks the shell or the terminal,
/// and the few words of it that may be offered.
fn hostile() -> Value {
    let names = [
        "$(touch ran)",
        "`touch ran`",
        "a;touch ran",
        "a b",
        "a\nb",
        "a\tb",
        "-rf",
        "--yes",
        "'q",
        "\"q",
        "a\\b",
        "a|b",
        "a&b",
        "a>ran",
        "*",
        "~",
        "!!",
        "{a,b}",
        "%self",
        "\u{202e}live",
        "a\u{200b}b",
        "\u{1b}[2J",
        "\r",
    ];
    let said = "%F{red}$(touch ran)`touch ran`\u{1b}[31m\u{7}\u{202e}:\\ \t'\"\nsecond line";
    let member = json!({"description": said, "enum": names.iter().chain(&["fine", "fair"]).collect::<Vec<_>>()});
    let mut members = json!({"kind": member, "keep": member});
    let mut operations = json!({});
    for name in names {
        members[name] = member.clone();
        operations[name] = json!({"description": said});
    }
    let input = json!({"type": "object", "properties": members});
    operations["safe"] = json!({"description": said, "input": input});
    operations["saga:x"] = json!({"description": said});
    json!({"openbindings": "0.2.0", "operations": operations})
}

#[test]
fn no_word_or_text_of_a_document_reaches_the_shell_raw() {
    let work = Work::new();
    work.register("evil", &hostile(), &[&["--at", "evil"]]);
    for (words, expected) in [
        (&["evil", ""][..], &["safe", "saga:x"][..]),
        (
            &["evil", "safe", ""],
            &[
                "--%self", "----yes", "---rf", "--keep", "--kind", "--input", "--help",
            ],
        ),
        (&["evil", "safe", "--kind", ""], &["fine", "fair"]),
        (
            &["evil", "safe", "--kind="],
            // Attached, a value is one word whatever it starts with.
            &["--kind=--yes", "--kind=-rf", "--kind=fine", "--kind=fair"],
        ),
        (&["evil", "a"], &[]),
        (&["evil", "$(touch ran)", ""], &["--input", "--help"]),
    ] {
        let (lines, _) = work.asked(words);
        let given: Vec<_> = (lines.iter())
            .map(|line| line.split_once('\t').unwrap())
            .collect();
        let mut names: Vec<_> = given.iter().map(|(word, _)| *word).collect();
        let mut expected = expected.to_vec();
        names.sort();
        expected.sort();
        assert_eq!(names, expected, "{words:?}");
        for (_, said) in given {
            let hidden = |c: char| c.is_control() || matches!(c, '\u{202e}' | '\u{200b}');
            assert!(!said.contains(hidden), "{said:?}");
            assert!(!said.contains("second"), "{said:?}");
        }
    }
}

#[cfg(unix)]
const PYTHON: &str = "python3";
#[cfg(unix)]
fn support(script: &str) -> String {
    format!("{}/tests/support/{script}", env!("CARGO_MANIFEST_DIR"))
}
/// The bashes of this system: macOS has an old one, and may have a new one.
#[cfg(unix)]
fn bashes() -> Vec<PathBuf> {
    let mut found = Vec::new();
    for path in ["/bin/bash", "/usr/local/bin/bash", "/opt/homebrew/bin/bash"] {
        if let Ok(real) = fs::canonicalize(path)
            && !found.contains(&real)
        {
            found.push(real);
        }
    }
    found
}

/// A real interactive bash: Tab, then Enter, and what the command received.
#[cfg(unix)]
#[test]
fn bash_completes_the_commands_of_interfaces() {
    if !installed("bash") || !installed(PYTHON) {
        return;
    }
    let work = Work::new();
    let script = work.path("ob.bash");
    fs::write(&script, work.ob(&["completion", "bash"])).unwrap();
    work.register("tasks", &tasks(), &[GROUP, ONE]);
    fs::write(work.path("my orders.json"), tasks().to_string()).unwrap();
    work.register("evil", &hostile(), &[&["--at", "evil"]]);
    fs::create_dir(work.path("folder one")).unwrap();
    fs::write(work.path("folder.json"), "").unwrap();
    work.ob(&["shortcut", "add", "word", "my orders.json"]);
    work.ob(&["shortcut", "add", "docs", "my orders.json"]);
    let lines: [(&str, &[&str]); 40] = [
        // A shortcut, and the commands of its file.
        ("ob wor", &["word"]),
        ("ob word li", &["word", "list-tasks"]),
        (
            "ob word list-tasks --status o",
            &["word", "list-tasks", "--status", "open"],
        ),
        ("ob show wor", &["show", "word"]),
        // A shortcut and a file, of which Tab writes what both begin with.
        ("ob show do", &["show", "doc"]),
        ("ob show -- do", &["show", "--", "doc"]),
        ("ob shortcut remove do", &["shortcut", "remove", "docs"]),
        ("ob validate -q wor", &["validate", "-q", "word"]),
        ("ob source pull wor", &["source", "pull", "word"]),
        ("ob shortcut rem", &["shortcut", "remove"]),
        ("ob shortcut remove wo", &["shortcut", "remove", "word"]),
        (
            "ob shortcut add x my",
            &["shortcut", "add", "x", "my orders.json"],
        ),
        // A folder alone, though a file begins so too.
        ("ob list fol", &["list", "folder one/"]),
        // A file, which bash itself completes where no command begins so.
        ("ob docu", &["document.obi"]),
        ("ob ./docu", &["./document.obi"]),
        ("ob my\\ o", &["my orders.json"]),
        ("ob document.obi sag", &["document.obi", "saga:x"]),
        ("ob my\\ orders.json l", &["my orders.json", "list-tasks"]),
        (
            "ob './my orders.json' list-tasks --status o",
            &["./my orders.json", "list-tasks", "--status", "open"],
        ),
        (
            "ob ~/'my orders.json' iss",
            &["~/my orders.json", "issues:close"],
        ),
        ("ob m", &["m"]),
        ("ob my", &["my"]),
        ("ob my t", &["my", "tasks"]),
        ("ob my tasks l", &["my", "tasks", "list-tasks"]),
        ("ob my tasks iss", &["my", "tasks", "issues:close"]),
        ("ob my tasks issues:c", &["my", "tasks", "issues:close"]),
        (
            "ob my tasks list-tasks --st",
            &["my", "tasks", "list-tasks", "--status"],
        ),
        // Named as a command of ob, whose options are not offered.
        ("ob my tasks show --eff", &["my", "tasks", "show", "--eff"]),
        ("ob find --status o", &["find", "--status", "open"]),
        ("ob find --status=o", &["find", "--status=open"]),
        ("ob find --payload.d", &["find", "--payload.due-date"]),
        (
            "ob find --status=open --payload.t",
            &["find", "--status=open", "--payload.title"],
        ),
        ("ob --preflight fi", &["--preflight", "find"]),
        (
            "ob help my tasks li",
            &["help", "my", "tasks", "list-tasks"],
        ),
        // ob's own commands stay as they were.
        ("ob val", &["validate"]),
        ("ob show document.o", &["show", "document.obi"]),
        ("ob evil s", &["evil", "sa"]),
        ("ob evil safe --kind=fi", &["evil", "safe", "--kind=fine"]),
        (
            "ob evil safe --kind '$(touch ran)' --kee",
            &["evil", "safe", "--kind", "$(touch ran)", "--keep"],
        ),
        ("ob evil a", &["evil", "a"]),
    ];
    for bash in bashes() {
        let run = (work.program(PYTHON).arg(support("completion_bash.py")))
            .args([&bash, &script, &work.0.path().to_owned()])
            .args(lines.map(|(line, _)| line))
            .output()
            .unwrap();
        let received: Vec<Option<Vec<String>>> = serde_json::from_str(&good(run)).unwrap();
        for ((line, expected), got) in lines.iter().zip(received) {
            let home = work.0.path().to_str().unwrap();
            let got: Vec<_> = (got.unwrap().iter())
                .map(|word| word.replace(home, "~"))
                .collect();
            // More than one word fits `m`, one of them ob's own.
            assert_eq!(got, *expected, "{}: {line}", bash.display());
        }
    }
    // A person's own IFS changes neither ob's own words nor these.
    let split = work.path("split.bash");
    let own = fs::read_to_string(&script).unwrap() + "\nIFS=$'\\n\\t'\n";
    fs::write(&split, own).unwrap();
    for bash in bashes() {
        let run = (work.program(PYTHON).arg(support("completion_bash.py")))
            .args([&bash, &split, &work.0.path().to_owned()])
            .args(["ob val", "ob my tasks l", "ob find --status o"])
            .output()
            .unwrap();
        let received: Value = serde_json::from_str(&good(run)).unwrap();
        assert_eq!(
            received,
            json!([
                ["validate"],
                ["my", "tasks", "list-tasks"],
                ["find", "--status", "open"]
            ])
        );
    }
    // An interface that goes needs no new script.
    work.ob(&["runtime", "remove", "tasks"]);
    let run = (work.program(PYTHON).arg(support("completion_bash.py")))
        .args([Path::new("/bin/bash"), &script, work.0.path()])
        .arg("ob fi")
        .output()
        .unwrap();
    assert_eq!(good(run).trim(), r#"[["fi"]]"#);
    assert!(!work.path("ran").exists());
}

/// A real interactive zsh, and what it shows after Tab.
#[cfg(unix)]
#[test]
fn zsh_completes_the_commands_of_interfaces() {
    if !installed("zsh") || !installed(PYTHON) {
        return;
    }
    let work = Work::new();
    fs::create_dir(work.path("functions")).unwrap();
    fs::write(work.path("functions/_ob"), work.ob(&["completion", "zsh"])).unwrap();
    work.register("tasks", &tasks(), &[GROUP, ONE]);
    work.register("evil", &hostile(), &[&["--at", "evil"]]);
    fs::write(work.path("my orders.json"), tasks().to_string()).unwrap();
    fs::create_dir(work.path("folder one")).unwrap();
    fs::write(work.path("folder.json"), "").unwrap();
    work.ob(&["shortcut", "add", "word", "my orders.json"]);
    work.ob(&["shortcut", "add", "docs", "my orders.json"]);
    let lines: [(&str, &[&str], &[&str]); 29] = [
        ("ob wor", &["ob word "], &[]),
        ("ob word li", &["list-tasks "], &[]),
        ("ob show wor", &["show word "], &[]),
        ("ob show do", &["docs", "document.obi"], &[]),
        ("ob shortcut remove do", &["remove docs "], &[]),
        ("ob source pull wor", &["pull word "], &[]),
        ("ob shortcut remove wo", &["remove word "], &[]),
        ("ob list fol", &["folder\\ one/"], &["folder.json"]),
        // A file, which zsh itself completes where no command begins so.
        ("ob docu", &["ob document.obi "], &[]),
        ("ob ./docu", &["ob ./document.obi "], &[]),
        // Only the second way to match finds these.
        ("ob DOCU", &["document.obi "], &[]),
        ("ob show DOCU", &["document.obi "], &[]),
        ("ob validate --QUI", &["--quiet "], &[]),
        ("ob document.obi sag", &["document.obi saga:x "], &[]),
        ("ob my\\ orders.json l", &["orders.json list-tasks "], &[]),
        (
            "ob ~/my\\ orders.json list-tasks --status ",
            &["open", "done"],
            &[],
        ),
        ("ob ", &["my", "find ", "validate"], &["ob-complete"]),
        ("ob fi", &["ob find "], &[]),
        (
            "ob my tasks ",
            &["issues:close", "-- List the tasks."],
            &["More"],
        ),
        ("ob my tasks iss", &["issues:close "], &[]),
        ("ob my tasks show --eff", &[], &["--effective"]),
        ("ob find --payload.d", &["--payload.due-date "], &[]),
        ("ob find --status ", &["open", "done"], &[]),
        ("ob find --status=o", &["--status=open "], &[]),
        ("ob --preflight fi", &["--preflight find "], &[]),
        ("ob help my tasks li", &["list-tasks "], &[]),
        ("ob show document.o", &["document.obi "], &[]),
        (
            "ob evil ",
            &[
                "safe",
                "saga:x",
                "%F{red}$(touch ran)",
                r"\u001b[31m",
                r"\u202e",
            ],
            &["second", "\u{202e}", "a b", "-rf"],
        ),
        ("ob evil safe --kind ", &["fine", "fair"], &["touch", "a|b"]),
    ];
    let run = (work.program(PYTHON).arg(support("completion_terminal.py")))
        .args([work.path("functions"), work.0.path().to_owned()])
        .args(lines.map(|(line, ..)| line))
        .env("HOME", work.0.path())
        .env("COLUMNS", "200")
        .output()
        .unwrap();
    let shown: Vec<String> = serde_json::from_str(&good(run)).unwrap();
    for ((line, has, lacks), shown) in lines.iter().zip(shown) {
        for text in *has {
            assert!(shown.contains(text), "{line}: no {text:?} in {shown:?}");
        }
        for text in *lacks {
            assert!(!shown.contains(text), "{line}: {text:?} in {shown:?}");
        }
        assert!(!shown.contains("command not found"), "{line}: {shown:?}");
    }
    assert!(!work.path("ran").exists());
}

#[test]
fn powershell_completes_the_commands_of_interfaces() {
    if !installed("pwsh") {
        return;
    }
    let work = Work::new();
    fs::write(work.path("ob.ps1"), work.ob(&["completion", "powershell"])).unwrap();
    let mut document = tasks();
    document["operations"]["a,b"] = json!({});
    work.register("tasks", &document, &[GROUP, ONE]);
    work.register("evil", &hostile(), &[&["--at", "evil"]]);
    fs::write(work.path("orders.json"), tasks().to_string()).unwrap();
    work.ob(&["shortcut", "add", "word", "orders.json"]);
    work.ob(&["shortcut", "add", "docs", "orders.json"]);
    let check = r#"
$ErrorActionPreference = 'Stop'
. ./ob.ps1
foreach ($case in @(
    @('ob fi', 'find'),
    @('ob wor', 'word'),
    @('ob word li', 'list-tasks'),
    @('ob show wor', 'word'),
    @('ob show do', 'docs document.obi'),
    @('ob show -- do', 'docs document.obi'),
    @('ob source pull do', 'docs document.obi'),
    @('ob show docu', 'document.obi'),
    @('ob shortcut add x do', 'document.obi'),
    @('ob shortcut remove do', 'docs'),
    @('ob show my', 'my orders.json'),
    @('ob get x do', 'document.obi'),
    @('ob shortcut rem', 'remove'),
    @('ob val', 'validate'),
    @('ob my ', 'tasks'),
    @('ob my tasks li', 'list-tasks'),
    @('ob my tasks a', "'a,b'"),
    @('ob find --status ', 'done open'),
    @('ob find --status=o', '--status=open'),
    @('ob find --payload.d', '--payload.due-date'),
    @('ob evil ', 'safe saga:x'),
    @('ob ./document.obi sa', 'safe saga:x'),
    @("ob './my orders.json' li", 'list-tasks')
)) {
    # PowerShell writes ./ or .\ before the name of a file, and quotes one with a space.
    $found = (TabExpansion2 $case[0] $case[0].Length).CompletionMatches.CompletionText |
        ForEach-Object { $_ -replace '^(''?)\.[\\/](.*(?:json|obi))\1$', '$2' } | Sort-Object
    if ("$found" -cne $case[1]) { throw "$($case[0]) gives $found" }
}
# A file, which PowerShell itself completes where no command begins so.
$found = (TabExpansion2 'ob docu' 7).CompletionMatches.CompletionText
if ("$found" -notlike '*document.obi') { throw "ob docu gives $found" }
"#;
    fs::write(work.path("my orders.json"), document.to_string()).unwrap();
    fs::write(work.path("check.ps1"), check).unwrap();
    let run = (work.program("pwsh"))
        .args(["-NoProfile", "-File", "check.ps1"])
        .output();
    good(run.unwrap());
    assert!(!work.path("ran").exists());
}

/// PowerShell leaves the arguments of a batch file for cmd.exe to read, which
/// runs what follows a &, so Tab must not start one.
#[test]
fn powershell_asks_no_batch_file() {
    let work = Work::new();
    let script = work.ob(&["completion", "powershell"]);
    assert!(script.contains("if ($ob -and $ob.Extension -in '', '.exe' -and "));
    if !cfg!(windows) || !installed("pwsh") {
        return;
    }
    fs::write(work.path("ob.ps1"), script).unwrap();
    fs::create_dir(work.path("first")).unwrap();
    let makes = |file: &str| format!("@echo x> \"{}\"\r\n", work.path(file).display());
    fs::write(work.path("first/ob.cmd"), makes("asked")).unwrap();
    fs::write(work.path("canary.cmd"), makes("ran")).unwrap();
    let check = r#"
$ErrorActionPreference = 'Stop'
$env:PATH = "$PWD\first;$env:PATH"
. ./ob.ps1
foreach ($line in "ob a'&'canary.cmd ", "ob a'&'canary.cmd", 'ob ') {
    $null = TabExpansion2 $line $line.Length
}
if ((Test-Path asked) -or (Test-Path ran)) { throw 'Tab ran a batch file' }
# The wrapper is the ob that a person's own Enter would run.
ob
if (!(Test-Path asked)) { throw 'the wrapper is not found' }
"#;
    fs::write(work.path("check.ps1"), check).unwrap();
    let run = (work.program("pwsh"))
        .args(["-NoProfile", "-File", "check.ps1"])
        .output();
    good(run.unwrap());
}

/// fish and PowerShell offer files beside the words of ob only where a script says so.
/// These rules are read here, also where neither shell is installed.
#[test]
fn scripts_offer_files_beside_shortcuts() {
    let work = Work::new();
    let fish = work.ob(&["completion", "fish"]);
    let powershell = work.ob(&["completion", "powershell"]);
    let tree = (powershell.lines()).find_map(|line| line.split_once("-InputObject '"));
    let tree = tree.unwrap().1.strip_suffix('\'').unwrap();
    let tree: Value = serde_json::from_str(&tree.replace("''", "'")).unwrap();
    for (command, files) in [
        ("show", true),
        ("validate", true),
        ("compat", true),
        ("merge", true),
        ("bundle", true),
        ("fmt", true),
        ("invoke", true),
        ("source add", true),
        ("source pull", true),
        ("context set", true),
        ("context list", true),
        ("context remove", true),
        ("delegate add", true),
        ("runtime register", true),
        ("shortcut add", true),
        ("shortcut remove", false),
        ("source", false),
        ("delegate remove", false),
        ("kind", false),
        // The file to write.
        ("get", true),
        ("list", false),
    ] {
        let words = command.replace(' ', "; and __fish_seen_subcommand_from ");
        let rule = format!("complete -c ob -n \"__fish_ob_using_subcommand {words}\" -F");
        assert_eq!(fish.lines().any(|line| line == rule), files, "{command}");
        assert_eq!(tree[format!("ob {command}")]["files"], files, "{command}");
    }
    let folders = "\"__fish_ob_using_subcommand list\" -f -a \"(__fish_complete_directories)\"";
    assert!(fish.contains(folders));
}

#[test]
fn fish_completes_the_commands_of_interfaces() {
    if !installed("fish") {
        return;
    }
    let work = Work::new();
    fs::write(work.path("ob.fish"), work.ob(&["completion", "fish"])).unwrap();
    work.register("tasks", &tasks(), &[GROUP, ONE]);
    work.register("evil", &hostile(), &[&["--at", "evil"]]);
    fs::write(work.path("my orders.json"), tasks().to_string()).unwrap();
    fs::create_dir(work.path("folder one")).unwrap();
    fs::write(work.path("folder.json"), "").unwrap();
    work.ob(&["shortcut", "add", "word", "my orders.json"]);
    work.ob(&["shortcut", "add", "docs", "my orders.json"]);
    for (line, expected) in [
        ("ob fi", &["find"][..]),
        ("ob wor", &["word"]),
        ("ob word li", &["list-tasks"]),
        ("ob show wor", &["word"]),
        ("ob show docu", &["document.obi"]),
        ("ob show do", &["docs", "document.obi"]),
        ("ob show -- do", &["docs", "document.obi"]),
        ("ob source pull do", &["docs", "document.obi"]),
        ("ob shortcut add x do", &["document.obi"]),
        ("ob shortcut remove do", &["docs"]),
        ("ob show --format do", &[]),
        ("ob source do", &[]),
        ("ob get x do", &["document.obi"]),
        ("ob list fol", &["folder one/"]),
        ("ob my ", &["tasks"]),
        ("ob my tasks li", &["list-tasks"]),
        ("ob find --status ", &["done", "open"]),
        ("ob find --status=o", &["--status=open"]),
        ("ob evil ", &["safe", "saga:x"]),
        // A file, which fish itself completes where no command begins so.
        ("ob docu", &["document.obi"]),
        ("ob ./docu", &["./document.obi"]),
        ("ob document.obi sag", &["saga:x"]),
        ("ob my\\ orders.json li", &["list-tasks"]),
    ] {
        let ask = "source ob.fish; complete -C \"$argv[1]\"";
        let run = (work.program("fish"))
            .args(["--no-config", "-c", ask, line])
            .output();
        let shown = good(run.unwrap());
        // fish also gives words that only contain what is typed.
        let typed = line.rsplit(' ').next().unwrap();
        let words = shown.lines().map(|line| line.split('\t').next().unwrap());
        let words = words.filter(|word| word.starts_with(typed));
        let mut words: Vec<_> = words.collect();
        words.sort();
        assert_eq!(words, expected, "{line}");
    }
    assert!(!work.path("ran").exists());
}
