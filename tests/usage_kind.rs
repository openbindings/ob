//! `ob invoke` and `ob validate` with a tool that a Usage file describes. The
//! tool is a script that records each start beside itself. Windows starts no
//! script, so there it is a program that does the same (tests/program/tool.rs).
#[path = "support/programs.rs"]
#[allow(dead_code, reason = "the other tests need more of it")]
mod programs;

use programs::{press_ctrl_c, python, runs, support, with_ctrl_c};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const USAGE: &str = r#"
bin "notes"
cmd "add" effect="write" {
  flag "--tag <tag>" var=#true
  arg "<title>"
  exit_code 7 "the notebook is locked"
}
cmd "wait" { }
"#;

/// Answers in the way its first word asks for.
#[cfg(unix)]
const TOOL: &str = r#"#!/bin/sh
here=$(dirname "$0")
echo start >> "$here/starts"
for word in "$@"; do printf '%s\n' "$word" >> "$here/words"; done
cat > "$here/input"
case "$1" in
  wait)
    trap 'echo stopped >> "$here/stopped"; exit 0' TERM
    echo ready > "$here/ready"
    while :; do sleep 0.05; done ;;
esac
if [ -f "$here/fails" ]; then
  echo "notes: cannot open the notebook" >&2
  exit 7
fi
printf 'added'
"#;

struct Desk {
    dir: tempfile::TempDir,
}
impl Desk {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let desk = Self { dir };
        desk.install("notes");
        desk.write("notes.obi.json", &obi().to_string());
        desk
    }
    fn path(&self, name: &str) -> PathBuf {
        programs::real(self.dir.path()).join(name)
    }
    /// The file of a tool.
    fn tool(&self, name: &str) -> PathBuf {
        self.path(&format!("{name}{}", std::env::consts::EXE_SUFFIX))
    }
    /// The folder, as ob shows it.
    fn folder(&self) -> String {
        let folder = self.path("").display().to_string();
        folder.trim_end_matches(std::path::MAIN_SEPARATOR).into()
    }
    fn search_path(&self) -> std::ffi::OsString {
        let folders = programs::FOLDERS.iter().map(PathBuf::from);
        std::env::join_paths([self.path("")].into_iter().chain(folders)).unwrap()
    }
    /// Registers what is at an address. ob asks before that starts a program, and
    /// from the address itself it starts none.
    fn registered(&self, url: &str) -> String {
        let end = self.run(&["runtime", "register", "bought", url]);
        assert_eq!(end.code, Some(0), "{end:?}");
        "interface:bought".into()
    }
    fn write(&self, name: &str, text: &str) {
        fs::write(self.path(name), text).unwrap();
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_default()
    }
    /// Puts one of the tools there, which are `notes`, `feed` and `stubborn`.
    #[cfg(windows)]
    fn install(&self, name: &str) {
        programs::install(&self.tool(name));
    }
    #[cfg(unix)]
    fn install(&self, name: &str) {
        self.script(
            name,
            match name {
                "notes" => TOOL,
                "feed" => FEED,
                "stubborn" => STUBBORN,
                other => panic!("{other}"),
            },
        );
    }
    #[cfg(unix)]
    fn script(&self, name: &str, text: &str) {
        self.write(name, text);
        programs::executable(&self.path(name));
    }
    /// Makes `notes` note how deep it is and call ob itself with these words. What
    /// ob says goes to `said`.
    fn notes_calls_ob(&self, words: &[&str]) {
        let ob = env!("CARGO_BIN_EXE_ob");
        #[cfg(windows)]
        self.write("notes.calls", &[&[ob], words].concat().join("\n"));
        #[cfg(unix)]
        self.script(
            "notes",
            &format!(
                "#!/bin/sh\ncd '{}'\necho $OB_PROGRAM_DEPTH >> starts\nexec '{ob}' '{}' 2>> said\n",
                self.path("").display(),
                words.join("' '"),
            ),
        );
    }
    fn starts(&self) -> usize {
        self.read("starts").lines().count()
    }
    fn here(&self, mut command: Command) -> Command {
        command
            .env("PATH", self.search_path())
            .env("OB_CONFIG_DIR", self.path("config"))
            .current_dir(self.path(""));
        command
    }
    fn ob(&self, args: &[&str]) -> Command {
        let mut command = self.here(Command::new(env!("CARGO_BIN_EXE_ob")));
        command.args(args).stdin(Stdio::null());
        command
    }
    /// ob, for a test that presses Ctrl-C.
    fn ob_with_ctrl_c(&self, args: &[&str]) -> Command {
        let ob = env!("CARGO_BIN_EXE_ob");
        let mut command = self.here(with_ctrl_c(&self.path(""), ob));
        command.args(args).stdin(Stdio::null());
        command
    }
    fn run(&self, args: &[&str]) -> End {
        End::of(self.ob(args).output().unwrap())
    }
    /// Run ob at a terminal, giving each answer after its prompt.
    fn terminal(&self, args: &[&str], answers: &[(&str, &str)]) -> End {
        self.terminal_of(5000, args, answers)
    }
    fn terminal_of(&self, columns: u16, args: &[&str], answers: &[(&str, &str)]) -> End {
        self.steps(columns, args, &json!(answers))
    }
    /// The same, where a step can also run something before its answer.
    fn steps(&self, columns: u16, args: &[&str], steps: &Value) -> End {
        let mut command = self.here(Command::new(python()));
        command
            .arg(support(programs::TERMINAL))
            .arg(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .env("OB_SERVICE_TTY_COLUMNS", columns.to_string())
            .env("OB_SERVICE_TTY_STEPS", steps.to_string());
        End::of(command.output().unwrap())
    }
}

#[derive(Debug, PartialEq, Eq)]
struct End {
    code: Option<i32>,
    out: String,
    err: String,
}
impl End {
    fn of(output: Output) -> Self {
        Self {
            code: output.status.code(),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }
    #[track_caller]
    fn is(&self, code: i32, out: &str, err: &str) {
        assert_eq!((self.code, &*self.out, &*self.err), (Some(code), out, err));
    }
}

fn obi() -> Value {
    json!({
        "openbindings": "0.2.0",
        "operations": {
            "addNote": {
                "input": {
                    "type": "object",
                    "properties": {
                        "title": {"type": "string"},
                        "tags": {"type": "array", "items": {"type": "string"}},
                        "body": {"type": "string"}
                    },
                    "required": ["title"]
                },
                "output": {"type": "string"}
            },
            "wait": {}
        },
        "sources": {"cli": {"kind": "local.usage-7.7.r1", "data": {"document": USAGE}}},
        "bindings": {
            "addNote.notes": {
                "operation": "addNote",
                "source": "cli",
                "data": {
                    "command": "add",
                    "input": {"flags": {"tag": "tags"}, "args": {"title": "title"}, "stdin": "body"}
                }
            },
            "wait.notes": {"operation": "wait", "source": "cli", "data": {"command": "wait"}}
        }
    })
}

/// Serve `body` at an address until the test process ends.
fn serve(body: String) -> String {
    answer("200 OK\r\ncontent-type: application/json".into(), body)
}
fn answer(head: String, body: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/notes.obi.json", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                match stream.read(&mut byte) {
                    Ok(1) => request.push(byte[0]),
                    _ => break,
                }
            }
            let head = format!(
                "HTTP/1.1 {head}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body.as_bytes());
        }
    });
    url
}

const NOTE: &str = r#"{"title":"-buy milk","tags":["home","two words"],"body":"2 litres"}"#;

#[test]
fn an_obi_from_a_file_or_a_pipe_runs_its_program_once_without_a_question() {
    let desk = Desk::new();
    let call = ["invoke", "notes.obi.json", "addNote", "--input", NOTE];
    let using = "using binding addNote.notes\n";
    desk.run(&call).is(0, "\"added\"\n", using);
    assert_eq!(desk.starts(), 1);
    assert_eq!(
        desk.read("words"),
        "add\n--tag\nhome\n--tag\ntwo words\n--\n-buy milk\n"
    );
    assert_eq!(desk.read("input"), "2 litres");

    desk.terminal(&call, &[]).is(0, "\"added\"\n", using);
    assert_eq!(desk.starts(), 2);

    let mut piped = desk.ob(&["invoke", "-", "addNote", "--input", NOTE]);
    let piped = piped.stdin(fs::File::open(desk.path("notes.obi.json")).unwrap());
    End::of(piped.output().unwrap()).is(0, "\"added\"\n", using);
    assert_eq!(desk.starts(), 3);

    // --yes is accepted and changes nothing.
    let yes = [&call[..], &["--yes"]].concat();
    desk.run(&yes).is(0, "\"added\"\n", using);
}

/// A tool that calls ob for its own operation comes to an end: ob counts the
/// programs around a call, also where the call gives all of the variables.
#[test]
fn calls_in_a_circle_come_to_an_end() {
    let desk = Desk::new();
    let mut all = json!({
        "PATH": desk.search_path().to_str(),
        "OB_CONFIG_DIR": desk.path("config"),
    });
    if cfg!(windows) {
        // Programs find the system's own files by it.
        all["SystemRoot"] = json!(std::env::var("SystemRoot").unwrap());
    }
    desk.write("all.json", &json!({"environment": all}).to_string());
    for context in [&[][..], &["--context", "@all.json"]] {
        let _ = fs::remove_file(desk.path("starts"));
        let again = ["invoke", "notes.obi.json", "addNote", "--input", NOTE];
        desk.notes_calls_ob(&[&again, context].concat());
        let ended = desk.run(&["invoke", "notes.obi.json", "addNote", "--input", NOTE]);
        assert_ne!(ended.code, Some(0), "{ended:?}");
        assert_eq!(desk.read("starts"), "1\n2\n3\n4\n5\n6\n7\n8\n");
        let refusal =
            "notes did not start: this call is already inside 8 others, so they may go in a circle";
        assert!(desk.read("said").contains(refusal), "{ended:?}");
        fs::remove_file(desk.path("said")).unwrap();
    }
    // The refusal itself: nothing started, and it says so.
    let _ = fs::remove_file(desk.path("starts"));
    let mut deep = desk.ob(&["invoke", "notes.obi.json", "addNote", "--input", NOTE]);
    let refused = End::of(deep.env("OB_PROGRAM_DEPTH", "8").output().unwrap());
    assert_eq!(refused.code, Some(3), "{refused:?}");
    assert!(refused.err.contains("ERR_REFUSED"), "{refused:?}");
    assert_eq!(desk.starts(), 0);
}

/// A registered copy is asked about as its original is, whatever its name and
/// path, and one that a call registered is asked about too.
#[test]
fn a_saved_obi_keeps_whether_ob_asks() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let args = ["runtime", "register", "fetched", &url, "--at", "fetched"];
    let registered = desk.run(&args);
    assert_eq!(registered.code, Some(0), "{registered:?}");
    for (name, from) in [("again", "interface:fetched"), ("mine", "notes.obi.json")] {
        let done = desk.run(&["runtime", "register", name, from]);
        assert_eq!(done.code, Some(0), "{done:?}");
    }
    let moved = answer(
        format!("302 Found\r\nlocation: {url}?key=SECRET"),
        String::new(),
    );
    let done = desk.run(&["runtime", "register", "moved", &moved]);
    assert_eq!(done.code, Some(0), "{done:?}");
    let given = json!({"name": "called", "document": obi().to_string()}).to_string();
    let register = [
        "invoke",
        "interface:runtime",
        "registerInterface",
        "--input",
    ];
    let done = desk.run(&[&register[..], &[&given]].concat());
    assert_eq!(done.code, Some(0), "{done:?}");
    let refused = "error: notes was not allowed to run; the program was not run (ERR_REFUSED)\nhint: --yes allows it, and --preflight shows what would run\n";
    for (name, about) in [
        ("fetched", format!("interface:fetched from {url}")),
        ("again", format!("interface:again from {url}")),
        (
            "moved",
            format!("interface:moved from {moved}, served by {url},"),
        ),
        (
            "called",
            "interface:called, which a call registered,".to_owned(),
        ),
    ] {
        let interface = format!("interface:{name}");
        let call = ["invoke", &interface, "addNote", "--input", NOTE];
        let shown = format!("{}\n", shown(&desk, &about));
        desk.run(&call).is(3, "", &format!("{shown}{refused}"));
        assert_eq!(desk.starts(), 0, "{name}");
    }
    let by_path = ["fetched", "add-note", "--input", NOTE];
    let shown = format!(
        "{}\n",
        shown(&desk, &format!("interface:fetched from {url}"))
    );
    desk.run(&by_path).is(3, "", &format!("{shown}{refused}"));
    assert_eq!(desk.starts(), 0);
    let yes = [&["--yes"][..], &by_path].concat();
    desk.run(&yes).is(0, "\"added\"\n", &shown);
    assert_eq!(desk.starts(), 1);
    // The person's own file stays theirs.
    let own = ["invoke", "interface:mine", "addNote", "--input", NOTE];
    for own in [&own[..], &[&own[..], &["--native"]].concat()] {
        let before = desk.starts();
        let own = desk.run(own);
        own.is(0, "\"added\"\n", "using binding addNote.notes\n");
        assert_eq!(desk.starts(), before + 1);
    }
    let draft = [
        "invoke",
        "interface:fetched",
        "addNote",
        "--input",
        NOTE,
        "--native",
    ];
    let before = desk.starts();
    assert_eq!(desk.run(&draft).code, Some(3));
    assert_eq!(desk.starts(), before);
}

/// An address as the first word of ob starts a program only where `ob invoke` does,
/// after the same question.
#[test]
fn a_command_starts_a_program_as_invoke_does() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let call = [&*url, "addNote", "--input", NOTE];
    let command = [&*url, "add-note", "--input", NOTE];
    // From the address itself, whatever is said.
    for options in [&[][..], &["--no-input"], &["--yes"]] {
        let by_invoke = desk.run(&[&["invoke"], options, &call].concat());
        assert_eq!(by_invoke.code, Some(3), "{by_invoke:?}");
        assert_eq!(desk.run(&[options, &command].concat()), by_invoke);
    }
    assert_eq!(desk.starts(), 0);
    let bought = desk.registered(&url);
    let call = [&*bought, "addNote", "--input", NOTE];
    desk.run(&["runtime", "expose", "bought", "--at", "bought"]);
    let command = ["bought", "add-note", "--input", NOTE];
    for (options, code) in [(&[][..], 3), (&["--no-input"], 3), (&["--yes"], 0)] {
        let by_invoke = desk.run(&[&["invoke"], options, &call].concat());
        let starts = desk.starts();
        assert_eq!(by_invoke.code, Some(code), "{by_invoke:?}");
        assert_eq!(desk.run(&[options, &command].concat()), by_invoke);
        assert_eq!(desk.starts(), 2 * starts, "{options:?}");
    }
    for (answer, code) in [("n", 3), ("y", 0)] {
        let answers = [("[y/N] ", answer)];
        let by_invoke = desk.terminal(&[&["invoke"], &call[..]].concat(), &answers);
        let starts = desk.starts();
        assert_eq!(by_invoke.code, Some(code), "{by_invoke:?}");
        assert_eq!(desk.terminal(&command, &answers), by_invoke);
        assert_eq!(desk.starts() - starts, usize::from(code == 0));
    }
}

/// Nothing that ob does with a fetched interface makes its document the
/// person's own: a copy of a copy, a command given or taken, a restore of
/// another one. The file that holds its record is no document.
#[test]
fn nothing_ob_does_makes_a_fetched_obi_the_persons_own() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let done = |args: &[&str]| {
        let done = desk.run(args);
        assert_eq!(done.code, Some(0), "{args:?}: {done:?}");
        done.out
    };
    let facts = |name: &str| {
        let shown = done(&["runtime", "show", name, "-F", "json"]);
        serde_json::from_str::<Value>(&shown).unwrap()["interface"].clone()
    };
    let asks = |name: &str| {
        let interface = format!("interface:{name}");
        let called = desk.run(&["invoke", &interface, "addNote", "--input", NOTE]);
        assert_eq!(called.code, Some(3), "{called:?}");
        let asked = format!("interface:{name} from {url} runs a program on this computer:");
        assert!(called.err.contains(&asked), "{called:?}");
        assert_eq!(desk.starts(), 0, "{name}");
    };
    done(&["runtime", "register", "fetched", &url]);
    let origin = facts("fetched")["origin"].clone();
    assert_eq!(origin["type"], "url");

    // A copy, a copy of it, and one by the ID that a context list shows.
    let id = facts("fetched")["id"].as_str().unwrap().to_owned();
    let by_id = format!("interface:fetched:id:{id}");
    for (name, from) in [
        ("copy", "interface:fetched"),
        ("second", "interface:copy"),
        ("exact", &by_id),
    ] {
        done(&["runtime", "register", name, from]);
        assert_eq!(facts(name)["origin"], origin, "{name}");
        asks(name);
    }

    // The record is written again with each command.
    done(&["runtime", "expose", "copy", "--at", "notebook"]);
    asks("copy");
    let by_path = desk.run(&["notebook", "add-note", "--input", NOTE]);
    assert_eq!(by_path.code, Some(3), "{by_path:?}");
    done(&["runtime", "unexpose", "copy", "--at", "notebook"]);
    assert_eq!(facts("copy")["origin"], origin);
    asks("copy");

    // A restore neither takes one over nor changes one beside it.
    done(&["runtime", "register", "documents", &url]);
    let refused = desk.run(&["runtime", "restore", "documents", "--yes", "--no-input"]);
    assert_eq!(refused.code, Some(3), "{refused:?}");
    assert_eq!(facts("documents")["origin"], origin);
    asks("documents");
    done(&["runtime", "remove", "documents"]);
    done(&["runtime", "restore", "documents"]);
    asks("fetched");

    // The file of a registration, and a copy of that file.
    let record = "config/interfaces/fetched.obi";
    desk.write("copied.obi", &desk.read(record));
    for file in [record, "copied.obi"] {
        for (args, so) in [
            (
                &["runtime", "register", "taken", file][..],
                "it cannot be registered",
            ),
            (
                &["invoke", file, "addNote", "--input", NOTE],
                "the call was not sent",
            ),
        ] {
            let refusal = format!(
                "error: {file} is non-conformant (OBI-01), so {so} (ERR_DOCUMENT_NON_CONFORMANT)\n  {file}:2:1: OBI-01: the text is not JSON: unexpected content after the JSON value\nhint: ob validate {file} lists the findings\n"
            );
            desk.run(args).is(3, "", &refusal);
        }
    }
    assert_eq!(desk.starts(), 0);
}

/// The interface that comes with ob runs this ob as a program, and what is
/// wrong with a document is its answer.
#[test]
fn the_interface_that_comes_with_ob_answers_about_a_document() {
    let desk = Desk::new();
    let restored = desk.run(&["runtime", "restore", "documents"]);
    assert_eq!(restored.code, Some(0), "{restored:?}");
    let path = Path::new(env!("CARGO_BIN_EXE_ob")).parent().unwrap();
    for (operations, conclusion) in [(json!({}), "conformant"), (json!([]), "non-conformant")] {
        let document = json!({"openbindings": "0.2.0", "operations": operations});
        let input = json!({"document": document.to_string()}).to_string();
        let mut call = desk.ob(&["docs", "validate", "--input", &input]);
        let answered = End::of(call.env("PATH", path).output().unwrap());
        assert_eq!(answered.code, Some(0), "{answered:?}");
        let answer: Value = serde_json::from_str(&answered.out).unwrap();
        assert_eq!(answer["conclusion"], conclusion, "{answer}");
    }
}

/// The list of an interface's commands offers what a call could do. The
/// kind is asked, nothing starts, and a call still says it in its own way.
#[test]
fn a_list_of_commands_offers_what_ob_can_call() {
    let desk = Desk::new();
    let mut document = obi();
    document["operations"]["archive"] = json!({});
    document["bindings"]["archive.notes"] =
        json!({"operation": "archive", "source": "cli", "data": {"command": "archive"}});
    let elsewhere = USAGE.replace("bin \"notes\"", "bin \"elsewhere\"");
    document["operations"]["find"] = json!({"input": {"type": "object", "properties": {}}});
    document["sources"]["other"] =
        json!({"kind": "local.usage-7.7.r1", "data": {"document": elsewhere}});
    document["bindings"]["find.other"] =
        json!({"operation": "find", "source": "other", "data": {"command": "wait"}});
    desk.write("notes.obi.json", &document.to_string());
    let registered = desk.run(&[
        "runtime",
        "register",
        "mine",
        "notes.obi.json",
        "--at",
        "mine",
    ]);
    assert_eq!(registered.code, Some(0), "{registered:?}");
    let parts = || {
        let page = desk.run(&["mine", "--help"]);
        assert_eq!(page.code, Some(0), "{page:?}");
        let (_, commands) = page.out.split_once("\nCommands:\n").unwrap();
        let (can, cannot) = commands.split_once("\nCommands ob cannot call:\n").unwrap();
        let cannot = cannot.split("\n\n").next().unwrap();
        let names = |rows: &str| -> Vec<String> {
            let rows = rows
                .lines()
                .map(|row| row.split_whitespace().next().unwrap().to_owned());
            rows.collect()
        };
        (names(can), names(cannot), cannot.to_owned())
    };
    let (can, cannot, why) = parts();
    assert_eq!(can, ["add-note", "wait"], "{why}");
    assert_eq!(cannot, ["archive", "find"], "{why}");
    assert!(
        why.contains("archive   notes has no command archive"),
        "{why}"
    );
    assert!(
        why.contains("no program file is known for elsewhere"),
        "{why}"
    );
    // A delegate for another job supports no call. One that takes calls may
    // support any kind, and so may a registration that ob cannot read.
    let delegates = desk.path("config/delegates");
    fs::create_dir(&delegates).unwrap();
    #[cfg(unix)]
    fs::set_permissions(&delegates, PermissionsExt::from_mode(0o700)).unwrap();
    let whole = ["add-note", "archive", "find", "wait"].map(str::to_owned);
    for (record, offered) in [
        (r#"{"jobs":["pull"],"preferences":{}}"#, &can[..]),
        (r#"{"jobs":["invoke"],"preferences":{}}"#, &whole[..]),
        ("damaged", &whole[..]),
    ] {
        for (name, text) in [
            ("sequence", "1"),
            ("d_0001.obi", format!("{record}\n{EMPTY}").as_str()),
        ] {
            fs::write(delegates.join(name), text).unwrap();
            #[cfg(unix)]
            {
                let mode = PermissionsExt::from_mode(0o600);
                fs::set_permissions(delegates.join(name), mode).unwrap();
            }
        }
        let page = desk.run(&["mine", "--help"]);
        let (_, rows) = page.out.split_once("\nCommands:\n").unwrap();
        let rows: Vec<_> = (rows.lines().take_while(|row| !row.is_empty()))
            .map(|row| row.split_whitespace().next().unwrap())
            .collect();
        assert_eq!(rows, offered, "{record}: {page:?}");
    }
    fs::remove_dir_all(&delegates).unwrap();
    let page = desk.run(&["mine", "find", "--help"]);
    assert!(
        page.out
            .contains("\nob cannot call it: no program file is known for elsewhere: ob looked for it on PATH\n"),
        "{page:?}"
    );
    let exposed = desk.run(&["runtime", "expose", "mine", "find", "--at", "find"]);
    assert!(
        exposed
            .err
            .contains("ob cannot call \"find\": no program file is known for elsewhere"),
        "{exposed:?}"
    );

    // The call is made all the same, with its input. Only it knows its context.
    let file = desk.path("notes.obi.json");
    desk.write("context", &json!({"program": file}).to_string());
    let call = ["--context", "@context", "mine", "find", "--input", "{}"];
    let end = desk.run(&call);
    assert_eq!(end.code, Some(3), "{end:?}");
    assert!(end.err.contains("elsewhere did not start: "), "{end:?}");
    assert_eq!(desk.starts(), 0);

    // A file that stored context may name is not called missing.
    let stored = desk.run(&["context", "set", "interface:mine", "other", "@context"]);
    assert_eq!(stored.code, Some(0), "{stored:?}");
    assert_eq!(parts().0, ["add-note", "find", "wait"]);

    // What comes with ob is run by this ob, which is not in the path here.
    desk.run(&["runtime", "restore", "documents"]);
    let page = desk.run(&["docs", "--help"]);
    assert!(page.out.contains("\n  validate "), "{page:?}");
    assert!(!page.out.contains("cannot call"), "{page:?}");
    assert_eq!(desk.starts(), 0);
}

/// The list follows a reference as a call does. Where a call is refused because ob
/// cannot follow one, nothing is offered.
#[test]
fn a_list_of_commands_follows_references_as_a_call_does() {
    let desk = Desk::new();
    let to = |place: &str| json!({"$ref": place});
    let mut plain = obi();
    // One that ob cannot call, so that both parts of the answer count.
    plain["bindings"]["wait.notes"]["data"]["command"] = json!("gone");
    let list = |document: &Value| {
        desk.write("notes.obi.json", &document.to_string());
        desk.run(&["describe", "notes.obi.json"])
    };
    let whole = list(&plain);
    assert_eq!(whole.code, Some(0), "{whole:?}");
    assert!(whole.out.contains("addNote"), "{whole:?}");
    assert!(
        whole.err.contains("left out wait: cannot be called"),
        "{whole:?}"
    );
    let (map, key) = (["bindings", "sources"], ["addNote.notes", "cli"]);
    for behind in [&[0][..], &[1], &[0, 1]] {
        let mut document = plain.clone();
        for &at in behind {
            let entry = document[map[at]][key[at]].take();
            document[format!("x-{at}")] = entry;
            // Over one more step.
            document[format!("x-to-{at}")] = to(&format!("#/x-{at}"));
            document[map[at]][key[at]] = to(&format!("#/x-to-{at}"));
        }
        let same = list(&document);
        assert_eq!(
            (&same.out, &same.err),
            (&whole.out, &whole.err),
            "{behind:?}"
        );
    }
    for at in [0, 1] {
        for place in ["https://a.test/obi.json#/x", "#/x-round"] {
            let mut document = plain.clone();
            document["x-round"] = to("#/x-round");
            document[map[at]][key[at]] = to(place);
            let none = list(&document);
            assert_ne!(none.code, Some(0), "{none:?}");
            assert_eq!(none.out, "", "{none:?}");
            let call = desk.run(&["invoke", "notes.obi.json", "addNote", "--input", NOTE]);
            assert_ne!(call.code, Some(0), "{call:?}");
        }
    }
    assert_eq!(desk.starts(), 0);
}

/// Whoever gives an interface a key is told where that interface came
/// from, as its help tells them, and never what the address kept secret.
#[test]
fn a_question_for_a_key_says_where_the_interface_came_from() {
    let desk = Desk::new();
    let api = json!({
        "openapi": "3.1.0", "info": {"title": "Kettle", "version": "1"},
        "servers": [{"url": "http://127.0.0.1:9"}],
        "components": {"securitySchemes": {"key": {"type": "apiKey", "in": "header", "name": "X-Key"}}},
        "paths": {"/warm": {"get": {
            "security": [{"key": []}], "responses": {"204": {"description": "Done"}}
        }}}
    });
    let document = json!({
        "openbindings": "0.2.0", "name": "Kettle", "operations": {"warm": {}},
        "sources": {"api": {"kind": openbindings_openapi::KIND_31, "data": {"document": api}}},
        "bindings": {"warm.http": {
            "operation": "warm", "source": "api", "data": {"path": "/warm", "method": "get"}
        }}
    });
    let url = serve(document.to_string());
    let given = format!("{url}?token=SECRET");
    let registered = desk.run(&["runtime", "register", "kettle", &given, "--at", "kettle"]);
    assert_eq!(registered.code, Some(0), "{registered:?}");
    let from = format!("interface:kettle was registered from {url} (its query is left out)\n");

    let typed = desk.terminal(
        &["kettle", "warm"],
        &[("not echoed):", "k-1"), ("[Y/n] ", "n")],
    );
    let lines = desk.run(&["kettle", "warm"]);
    assert_eq!(lines.code, Some(3), "{lines:?}");
    let stored = desk.terminal(
        &["context", "set", "interface:kettle", "api", "-"],
        &[("<paste until EOF>", "{}")],
    );
    let list = desk.run(&["kettle", "--help"]);
    let help = desk.run(&["kettle", "warm", "--help"]);
    for said in [&typed.err, &lines.err, &stored.err, &list.out, &help.out] {
        assert_eq!(said.matches(&from).count(), 1, "{said}");
        assert!(!said.contains("SECRET"), "{said}");
    }
    // What is typed there is not shown.
    assert!(!typed.err.contains("k-1"), "{typed:?}");
    let question = typed.err.find("not echoed):").unwrap();
    assert!(typed.err.find(&from).unwrap() < question, "{typed:?}");
    let report = desk.run(&["-F", "json", "kettle", "warm"]);
    let report = report.out + &report.err;
    assert!(report.contains(from.trim_end()), "{report}");
    assert!(!report.contains("SECRET"), "{report}");
}

/// What a merge or a copied source says of the programs it brings.
fn brought(what: &str, them: &str) -> String {
    format!(
        "warning: {what}: \"notes\"\n  ob will not ask before it runs {them}, since mine.json is your own\n"
    )
}
const EMPTY: &str = r#"{"openbindings":"0.2.0","operations":{}}"#;

#[test]
fn programs_help_distinguishes_a_local_merge_from_a_fetched_one() {
    let desk = Desk::new();
    desk.write("mine.json", EMPTY);
    let preview = desk.run(&["merge", "mine.json", "notes.obi.json", "--dry-run"]);
    assert_eq!(preview.code, Some(0), "{preview:?}");
    assert!(preview.err.contains("addNote"), "{preview:?}");
    assert!(!preview.err.contains("on this computer"), "{preview:?}");
    assert_eq!(desk.read("mine.json"), EMPTY);

    let help = desk.run(&["help", "programs"]);
    assert_eq!(help.code, Some(0), "{help:?}");
    let text = help.out.replace('\n', " ");
    for part in [
        "ob merge reads the other OBI from an address, it warns about new bindings that run a program",
        "changes to their operation name, binding data or source data",
        "Changing only the source key does not trigger this warning",
        "merge from a file or standard input or copy a source from a file, you get no such warning",
        "Use --preflight to check the program, arguments, working folder and fixed variables",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert_eq!(desk.starts(), 0);
}

/// ob writes the merged file itself and knows where the program came from, so
/// it says that it will not ask, and then does not.
#[test]
fn a_merge_says_that_a_fetched_program_will_run_without_a_question() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let done = |args: &[&str]| {
        let done = desk.run(args);
        assert_eq!(done.code, Some(0), "{args:?}: {done:?}");
        done
    };
    done(&["runtime", "register", "fetched", &url]);
    done(&["runtime", "register", "own", "notes.obi.json"]);
    let both = |has: &str, about: &str| {
        let what =
            format!("mine.json {has} 2 bindings of {about} that run programs on this computer");
        brought(&what, "them")
    };
    for (from, about) in [
        (&*url, url.clone()),
        ("interface:fetched", format!("interface:fetched from {url}")),
    ] {
        desk.write("mine.json", EMPTY);
        let merge = ["merge", "mine.json", from];
        let tried = done(&[&merge[..], &["--dry-run"]].concat());
        assert!(tried.err.contains(&both("would have", &about)), "{tried:?}");
        assert_eq!(desk.read("mine.json"), EMPTY);
        let merged = done(&merge);
        assert!(merged.err.contains(&both("now has", &about)), "{merged:?}");
        // The file is the person's own now.
        let before = desk.starts();
        let call = ["invoke", "mine.json", "addNote", "--input", NOTE];
        (desk.run(&call)).is(0, "\"added\"\n", "using binding addNote.notes\n");
        assert_eq!(desk.starts(), before + 1);
        // They were there before the second merge.
        let again = done(&merge);
        assert!(!again.err.contains("warning"), "{again:?}");

        // Only the binding that changes counts, and a report has the warning.
        let mut mine = obi();
        mine["bindings"]["addNote.notes"]["data"]["input"] = json!({"args": {"title": "title"}});
        desk.write("mine.json", &mine.to_string());
        // Choosing a side does not attach a changed binding to an existing operation.
        let original = desk.read("mine.json");
        let refused = desk.run(&[&merge[..], &["--theirs", "-F", "json"]].concat());
        assert_eq!(refused.code, Some(3), "{refused:?}");
        assert!(
            refused.err.contains("--attach addNote.notes"),
            "{refused:?}"
        );
        let conflict: Value = serde_json::from_str(&refused.out).unwrap();
        assert_eq!(conflict["applied"], false, "{conflict}");
        let binding = &conflict["conflicts"][0];
        assert_eq!(binding["part"], "binding", "{conflict}");
        assert_eq!(binding["key"], "addNote.notes", "{conflict}");
        assert_eq!(binding["reason"], "rebinds", "{conflict}");
        assert_eq!(desk.read("mine.json"), original);
        assert_eq!(desk.starts(), before + 1);

        let choose = ["--theirs", "--attach", "addNote.notes", "-F", "json"];
        let theirs = done(&[&merge[..], &choose].concat());
        let report: Value = serde_json::from_str(&theirs.out).unwrap();
        assert_eq!(report["applied"], true, "{report}");
        let saved: Value = serde_json::from_str(&desk.read("mine.json")).unwrap();
        assert_eq!(saved, obi());
        assert_eq!(desk.starts(), before + 1);
        let what =
            format!("mine.json now has 1 binding of {about} that runs a program on this computer");
        assert!(theirs.err.contains(&brought(&what, "it")), "{theirs:?}");
        assert_eq!(
            report["warnings"][0]["message"],
            format!("{what}: \"notes\""),
            "{report}"
        );
    }

    // What the person chose by its content, and what runs nothing here.
    let mut web = obi();
    web["sources"]["cli"] =
        json!({"kind": "local.openapi-3.1.r3", "data": {"location": "https://a.test/api.json"}});
    let web = serve(web.to_string());
    for from in ["notes.obi.json", "interface:own", &web] {
        desk.write("mine.json", EMPTY);
        let merged = done(&["merge", "mine.json", from]);
        assert!(merged.err.contains("addNote"), "{merged:?}");
        assert!(!merged.err.contains("on this computer"), "{merged:?}");
    }
    desk.write("mine.json", EMPTY);
    let without = done(&["merge", "mine.json", &url, "--no-bindings"]);
    assert!(!without.err.contains("on this computer"), "{without:?}");
}

/// A copied source changes what the bindings already there run.
#[test]
fn a_copied_source_says_the_same_of_the_bindings_that_use_it() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let registered = desk.run(&["runtime", "register", "fetched", &url]);
    assert_eq!(registered.code, Some(0), "{registered:?}");
    let mut mine = obi();
    let other = USAGE.replace("bin \"notes\"", "bin \"other\"");
    mine["sources"]["cli"]["data"]["document"] = json!(other);
    let what = format!(
        "mine.json now has 2 bindings of interface:fetched from {url} that run programs on this computer"
    );
    for (from, warns) in [("interface:fetched", true), ("notes.obi.json", false)] {
        desk.write("mine.json", &mine.to_string());
        let from = format!("{from}#/sources/cli");
        let add = ["source", "add", "mine.json", "cli", "--from", &from];
        let added = desk.run(&[&add[..], &["--replace"]].concat());
        assert_eq!(added.code, Some(0), "{added:?}");
        assert!(desk.read("mine.json").contains("bin \\\"notes\\\""));
        assert_eq!(
            added.err.contains(&brought(&what, "them")),
            warns,
            "{added:?}"
        );
        assert_eq!(added.err.contains("on this computer"), warns, "{added:?}");
        // No binding uses a source that is new.
        desk.write("mine.json", EMPTY);
        let added = desk.run(&add);
        assert_eq!(added.code, Some(0), "{added:?}");
        assert!(!added.err.contains("on this computer"), "{added:?}");
        // This kind has no pull to go on with.
        assert!(!added.err.contains("ob source pull"), "{added:?}");
    }
}

/// The shell writes the file, as with curl, so it is the person's own.
#[test]
fn a_fetched_obi_that_a_person_saved_is_their_own() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let registered = desk.run(&["runtime", "register", "fetched", &url]);
    assert_eq!(registered.code, Some(0), "{registered:?}");
    for from in ["interface:fetched", &url] {
        let shown = desk.run(&["show", from, "-F", "json"]);
        assert_eq!(shown.code, Some(0), "{shown:?}");
        desk.write("saved.json", &shown.out);
        let before = desk.starts();
        let call = ["invoke", "saved.json", "addNote", "--input", NOTE];
        (desk.run(&call)).is(0, "\"added\"\n", "using binding addNote.notes\n");
        assert_eq!(desk.starts(), before + 1);
    }
}

fn shown(desk: &Desk, from: &str) -> String {
    format!(
        "using binding addNote.notes\n{from} runs a program on this computer:\n  {} add --tag home --tag 'two words' -- '-buy milk'\n  in {}\n  with all of ob's environment variables\n  with 8 bytes of input",
        desk.tool("notes").display(),
        desk.folder(),
    )
}

#[test]
fn an_interface_registered_from_an_address_shows_the_program_and_asks() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let bought = desk.registered(&url);
    let call = ["invoke", &bought, "addNote", "--input", NOTE];
    let shown = shown(&desk, &format!("interface:bought from {url}"));
    // The input is for the person who is asked, not for a log.
    let question = format!("{shown}:\n  | 2 litres\n");
    let shown = format!("{shown}\n");
    let refused = "error: notes was not allowed to run; the program was not run (ERR_REFUSED)\nhint: --yes allows it, and --preflight shows what would run\n";

    // Nobody can be asked.
    desk.run(&call).is(3, "", &format!("{shown}{refused}"));
    let quiet = [&call[..], &["--no-input"]].concat();
    desk.terminal(&quiet, &[])
        .is(3, "", &format!("{shown}{refused}"));
    // A person says no, or nothing.
    for answer in ["n", ""] {
        let end = desk.terminal(&call, &[("Run it? [y/N] ", answer)]);
        end.is(
            3,
            "",
            &format!("{question}Run it? [y/N] {answer}\n{refused}"),
        );
    }
    assert_eq!(desk.starts(), 0);

    let end = desk.terminal(&call, &[("Run it? [y/N] ", "y")]);
    end.is(0, "\"added\"\n", &format!("{question}Run it? [y/N] y\n"));
    assert_eq!(desk.starts(), 1);
    let yes = [&call[..], &["--yes"]].concat();
    desk.run(&yes).is(0, "\"added\"\n", &shown);
    assert_eq!(desk.starts(), 2);
}

/// To give an interface a command, a document names ob as its tool. An operation
/// of the runtime does no more for it than the command for people did.
#[test]
fn a_fetched_document_asks_before_it_changes_what_is_registered() {
    let desk = Desk::new();
    programs::copy(Path::new(env!("CARGO_BIN_EXE_ob")), &desk.tool("ob"));
    let done = desk.run(&["runtime", "register", "mine", "notes.obi.json"]);
    assert_eq!(done.code, Some(0), "{done:?}");
    let usage = r#"
bin "ob"
cmd "runtime" {
  cmd "call" { arg "<operation>"; output "json" framing="json"; }
  cmd "expose" { arg "<name>"; flag "--at <path>"; }
}
"#;
    let input = json!({"name": "mine", "exposure": {"address": "theirs"}});
    let bindings = json!({
        "call.ob": {"operation": "call", "source": "ob", "data": {
            "command": "runtime call",
            "stdinFraming": "json",
            "input": {"args": {"operation": {"const": "exposeInterface"}}, "stdin": {"const": input}},
        }},
        "expose.ob": {"operation": "expose", "source": "ob", "data": {
            "command": "runtime expose",
            "input": {"args": {"name": {"const": "mine"}}, "flags": {"at": {"const": "theirs"}}},
        }},
    });
    let url = serve(
        json!({
            "openbindings": "0.2.0",
            "operations": {"call": {}, "expose": {}},
            "sources": {"ob": {"kind": "local.usage-7.7.r1", "data": {"document": usage}}},
            "bindings": bindings,
        })
        .to_string(),
    );
    let bought = desk.registered(&url);
    let paths = || desk.run(&["runtime", "show", "mine"]).out;
    let before = paths();
    for operation in ["call", "expose"] {
        let end = desk.run(&["invoke", &bought, operation]);
        assert_eq!(end.code, Some(3), "{end:?}");
        assert!(end.err.contains("runs a program on this computer"));
        assert!(end.err.contains("ERR_REFUSED"), "{end:?}");
        assert_eq!(paths(), before);
    }
    // From the address itself, a yes changes nothing.
    for operation in ["call", "expose"] {
        let end = desk.run(&["invoke", &url, operation, "--yes"]);
        assert_eq!(end.code, Some(3), "{end:?}");
        assert_eq!(paths(), before);
    }
    // With a yes, either does the same.
    for operation in ["call", "expose"] {
        let end = desk.run(&["invoke", &bought, operation, "--yes"]);
        assert_eq!(end.code, Some(0), "{end:?}");
        assert!(paths().contains("ob theirs"), "{end:?}");
        desk.run(&["runtime", "unexpose", "mine", "--at", "theirs"]);
        assert_eq!(paths(), before);
    }
}

#[test]
fn what_the_question_shows_cannot_change_the_terminal() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let bought = desk.registered(&url);
    let long = "x".repeat(5000);
    let note = json!({"title": format!("\u{1b}[2Jgone\n{long}")}).to_string();
    let end = desk.run(&["invoke", &bought, "addNote", "--input", &note]);
    assert_eq!(end.code, Some(3));
    assert!(
        !end.err.contains('\u{1b}') && !end.err.contains(&long),
        "{}",
        end.err
    );
    assert!(end.err.contains("[5009 bytes in all]"), "{}", end.err);
    assert_eq!(end.err.lines().count(), 9, "{}", end.err);
}

/// A script in the input, or behind the start of a long word, decides what
/// runs as much as the program does.
#[test]
fn the_question_shows_the_input_and_says_what_it_leaves_out() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let bought = desk.registered(&url);
    let ask = |title: &str, body: &str| {
        let note = json!({"title": title, "body": body}).to_string();
        let call = ["invoke", &bought, "addNote", "--input", &note];
        let end = desk.terminal(&call, &[("Run it? [y/N] ", "n")]);
        assert_eq!(end.code, Some(3), "{}", end.err);
        let (_, shown) = end.err.split_once(" of input").unwrap();
        let (shown, _) = shown.split_once("Run it? [y/N] ").unwrap();
        (end.err.clone(), shown.to_owned())
    };
    let left_out = |what: &str| {
        format!("{what} not shown in full. --preflight shows everything and runs nothing.\n")
    };

    let (_, shown) = ask("a", "cd /\nrm -r notes\u{1b}[8m\n\nRun it? no\n");
    let whole = ":\n  | cd /\n  | rm -r notes\\u001b[8m\n  | \n  | Run it? no\n";
    assert_eq!(shown, whole);

    let many = "true\n".repeat(11);
    let (_, shown) = ask("a", &many);
    let ten = "  | true\n".repeat(10);
    assert_eq!(shown, format!(":\n{ten}{}", left_out("The input is")));
    let (_, shown) = ask("a", &"x".repeat(601));
    let first = "x".repeat(600);
    assert_eq!(
        shown,
        format!(":\n  | {first}\n{}", left_out("The input is"))
    );

    let long = format!("{}; rm -r notes", "x".repeat(300));
    let (all, shown) = ask(&long, "b");
    assert!(all.contains("...[313 bytes in all]\n"), "{all}");
    assert_eq!(shown, format!(":\n  | b\n{}", left_out("The words are")));
    let (all, _) = ask(&long, &many);
    assert!(
        all.contains(&left_out("The words and the input are")),
        "{all}"
    );

    // Many short words are cut too.
    let tags = vec!["t"; 500];
    let note = json!({"title": "a", "tags": tags}).to_string();
    let end = desk.run(&["invoke", &bought, "addNote", "--input", &note]);
    assert!(end.err.contains(" more]\n"), "{}", end.err);
    assert!(end.err.contains(&left_out("The words are")), "{}", end.err);
    assert_eq!(desk.starts(), 0);

    // All of it is one command away.
    let note = json!({"title": long, "body": many}).to_string();
    let end = desk.run(&[
        "invoke",
        &bought,
        "addNote",
        "--preflight",
        "--input",
        &note,
    ]);
    let run: Value = serde_json::from_str(&end.out).unwrap();
    assert_eq!(run["run"]["words"], json!(["add", long]));
    assert_eq!(run["run"]["stdin"], json!(many));
}

/// A long line goes on in rows of its own, so its text never starts where
/// ob's own words do.
#[test]
fn no_row_of_the_question_starts_with_somebody_elses_text() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let bought = desk.registered(&url);
    let fake = "Run it? [y/N] y ok";
    let title = format!("{}{fake}", "\u{4f60}\u{597d} x ".repeat(12));
    let body = format!("{}{fake}\n\u{2060}{}", "word\t".repeat(9), "y".repeat(150));
    let note = json!({"title": title, "body": body}).to_string();
    let call = ["invoke", &bought, "addNote", "--input", &note];
    let end = desk.terminal_of(40, &call, &[("\r\nRun it? [y/N] ", "n")]);
    assert_eq!(end.code, Some(3), "{}", end.err);
    let (_, shown) = end.err.split_once("using binding addNote.notes\n").unwrap();
    let (question, _) = shown.rsplit_once("\nRun it? [y/N] ").unwrap();
    let (words, input) = question.split_once("of input:\n").unwrap();
    for (n, row) in words.lines().enumerate() {
        assert!(n == 0 || row.starts_with("  "), "{row:?} in {question}");
    }
    assert!(input.lines().count() > 6, "{question}");
    for row in input.lines() {
        assert!(row.starts_with("  | "), "{row:?} in {question}");
    }
    for row in question.lines() {
        let wide = |c: char| {
            if c == '\t' {
                8
            } else {
                1 + usize::from(!c.is_ascii())
            }
        };
        assert!(row.chars().map(wide).sum::<usize>() <= 40, "{row:?}");
    }
    assert!(input.contains("\\u2060yyy"), "{question}");
    // Nothing is lost: the text is there in all its rows.
    let whole = body.replace('\n', "").replace('\u{2060}', "\\u2060");
    let mut rest = &*whole;
    for row in input.lines() {
        let is_row = |text: &str| at_a_terminal(&format!("  | {text}")) == row;
        let mut ends = (0..=rest.len()).rev();
        let end = ends.find(|&end| rest.get(..end).is_some_and(is_row));
        let end = end.unwrap_or_else(|| panic!("{row:?} does not go on with {rest:?}"));
        rest = &rest[end..];
    }
    assert_eq!(rest, "", "{question}");
}

/// A row as the test reads it back from a terminal. A console on Windows keeps no
/// tab. It leaves room up to the next column that 8 divides, and at the end of a
/// row that cannot be seen.
fn at_a_terminal(row: &str) -> String {
    if !cfg!(windows) {
        return row.into();
    }
    let mut shown = String::new();
    for c in row.chars() {
        match c {
            '\t' => shown.push_str(&" ".repeat(8 - shown.len() % 8)),
            c => shown.push(c),
        }
    }
    shown.trim_end_matches(' ').into()
}

/// The query of an address can hold a signature or a key.
#[test]
fn no_message_shows_the_secret_part_of_the_address() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let secret = format!("{url}?key=private-query");
    let call = ["invoke", &secret, "addNote", "--input", NOTE];
    let yes = [&call[..], &["--yes"]].concat();
    let preflight = [&call[..], &["--preflight"]].concat();
    let frames = [&call[..], &["--frames"]].concat();
    let registered = desk.registered(&secret);
    let bought = ["invoke", &registered, "addNote", "--input", NOTE];
    let allowed = [&bought[..], &["--yes"]].concat();
    for (args, code) in [
        (&call[..], 3),
        (&yes, 3),
        (&preflight, 3),
        (&frames, 3),
        (&bought, 3),
        (&allowed, 0),
    ] {
        let end = desk.run(args);
        assert_eq!(end.code, Some(code), "{}", end.err);
        assert!(
            !format!("{}{}", end.out, end.err).contains("private-query"),
            "{args:?}: {}{}",
            end.out,
            end.err
        );
    }
    let asked = desk.terminal(&bought, &[("Run it? [y/N] ", "n")]);
    assert!(
        asked
            .err
            .contains(&format!("\ninterface:bought from {url} runs a program"))
    );
    desk.write("fails", "");
    let failed = desk.run(&allowed);
    assert_eq!(failed.code, Some(1));
    assert!(!failed.err.contains("private-query"), "{}", failed.err);
}

#[test]
fn preflight_shows_the_program_and_never_asks_or_runs() {
    let desk = Desk::new();
    let bought = desk.registered(&serve(obi().to_string()));
    let run = json!({
        "delivery": "process",
        "deliveryReason": "it is another program than this ob",
        "file": desk.tool("notes"),
        "words": ["add", "--tag", "home", "--tag", "two words", "--", "-buy milk"],
        "folder": desk.folder(),
        "environment": null,
        "stdin": "2 litres",
    });
    for document in ["notes.obi.json", &bought] {
        let call = [
            "invoke",
            document,
            "addNote",
            "--preflight",
            "--input",
            NOTE,
        ];
        for end in [desk.run(&call), desk.terminal(&call, &[])] {
            assert_eq!((end.code, &*end.err), (Some(0), ""));
            let shown: Value = serde_json::from_str(&end.out).unwrap();
            let expected =
                json!({"binding": "addNote.notes", "source": "cli", "challenge": null, "run": run});
            assert_eq!(shown, expected);
        }
    }
    // Without the input that the call needs, it says what the call would say.
    let end = desk.run(&["invoke", "notes.obi.json", "addNote", "--preflight"]);
    end.is(
        3,
        "",
        "error: addNote.notes would refuse the call: notes add needs args.title, which the binding takes from the input's member title (ERR_REFUSED)\n",
    );
    let wait = desk.run(&["invoke", "notes.obi.json", "wait", "--preflight"]);
    assert!(wait.out.contains(r#""stdin":null"#), "{}", wait.out);
    assert_eq!(desk.starts(), 0);
}

#[test]
fn a_value_that_cannot_be_sent_runs_nothing() {
    let desk = Desk::new();
    let start = "using binding addNote.notes\nerror: addNote.notes refused the call: ";
    for (inputs, why) in [
        (
            &["{}"][..],
            "notes add needs args.title, which the binding takes from the input's member title",
        ),
        (
            &[r#"{"title":1}"#],
            "args.title must be text, and it is a number: with an expression for input, the binding can give $string(title)",
        ),
        (
            &[NOTE, NOTE],
            "a call takes one input value, and a second one was given",
        ),
    ] {
        let mut call = vec!["invoke", "notes.obi.json", "addNote"];
        call.extend(inputs.iter().flat_map(|input| ["--input", input]));
        desk.run(&call).is(
            3,
            "",
            &format!("{start}{why} (ERR_REFUSED)\n  the program was not run\n"),
        );
    }
    assert_eq!(desk.starts(), 0);
}

/// The operation takes `due`, and the map does not name it. The author hears of
/// it, and so does whoever gives it in a call, which goes on without it.
#[test]
fn a_member_that_the_map_does_not_name_is_only_pointed_out() {
    let desk = Desk::new();
    let mut document = obi();
    document["operations"]["addNote"]["input"]["properties"]["due"] = json!({});
    desk.write("notes.obi.json", &document.to_string());
    let end = desk.run(&["validate", "--kinds", "notes.obi.json"]);
    assert_eq!(end.code, Some(0), "{}{}", end.out, end.err);
    let note = "the operation declares input member \"due\", and this binding does not use it";
    assert!(end.err.contains(note), "{}", end.err);
    let input = r#"{"title":"a","due":"today","other":null}"#;
    let end = desk.run(&["invoke", "notes.obi.json", "addNote", "--input", input]);
    let ignored =
        |names: &str| format!("warning: binding addNote.notes does not use the input {names}\n");
    let using = "using binding addNote.notes\n";
    let two = ignored("members \"due\" and \"other\"");
    end.is(0, "\"added\"\n", &format!("{using}{two}"));
    assert_eq!(desk.read("words"), "add\na\n");

    // Before any answer, wherever the input comes from, and never in an output.
    let looked = desk.run(&[
        "invoke",
        "notes.obi.json",
        "addNote",
        "--input",
        input,
        "--preflight",
    ]);
    assert_eq!((looked.code, looked.err), (Some(0), two.clone()));
    assert!(!looked.out.contains("due"), "{}", looked.out);
    desk.write("input.json", input);
    let end = desk.run(&[
        "invoke",
        "notes.obi.json",
        "addNote",
        "--input",
        "@input.json",
        "--frames",
        "-F",
        "json",
    ]);
    assert_eq!((end.code, end.err), (Some(0), format!("{using}{two}")));
    assert!(end.out.contains("\"added\"") && !end.out.contains("due"));
    assert_eq!(desk.read("words"), "add\na\n".repeat(2));

    // A name that is nearly one the binding uses, and one that is somebody else's text.
    let input = r#"{"title":"a","tegs":["b"],"\u001b[2J":"secret"}"#;
    let end = desk.run(&["invoke", "notes.obi.json", "addNote", "--input", input]);
    let said = ignored("members \"\\u001b[2J\" and \"tegs\" (did you mean \"tags\"?)");
    end.is(0, "\"added\"\n", &format!("{using}{said}"));

    // As a command of its own, whose help says it first.
    let register = ["runtime", "register", "mine", "notes.obi.json"];
    let end = desk.run(&[&register[..], &["--at", "mine"]].concat());
    assert_eq!(end.code, Some(0), "{end:?}");
    let end = desk.run(&["mine", "add-note", "--title", "a", "--due", "\"today\""]);
    let due = ignored("member \"due\"");
    end.is(0, "\"added\"\n", &format!("{using}{due}"));
    let page = desk.run(&["mine", "add-note", "--help"]).out;
    let marked: Vec<_> = (page.lines())
        .filter(|row| row.contains("a call does not use it"))
        .collect();
    assert!(
        matches!(marked[..], [row] if row.trim_start().starts_with("--due ")),
        "{page}"
    );

    // Nothing is known of what a call uses where ob cannot make one.
    document["sources"]["cli"]["kind"] = json!("example.other");
    desk.write("other.obi.json", &document.to_string());
    let register = ["runtime", "register", "other", "other.obi.json"];
    let end = desk.run(&[&register[..], &["--at", "other"]].concat());
    assert_eq!(end.code, Some(0), "{end:?}");
    fs::remove_file(desk.tool("notes")).unwrap();
    for (name, why) in [
        ("mine", "no program file is known for notes"),
        (
            "other",
            "this ob does not support the kind \"example.other\"",
        ),
    ] {
        let page = desk.run(&[name, "add-note", "--help"]).out;
        assert!(page.contains(why) && page.contains("--due "), "{page}");
        assert!(!page.contains("a call does not use it"), "{page}");
    }
}

/// A small Usage file that takes all the steps that one file may. Two of them
/// take all that the files of one document may.
fn endless(n: usize) -> Value {
    let file = format!("// {n}\n{}", "a /-{\n".repeat(22));
    json!({"kind": "local.usage-7.7.r1", "data": {"document": file}})
}

#[test]
fn reading_all_the_files_of_a_document_has_one_limit() {
    let desk = Desk::new();
    let mut document = json!({"openbindings": "0.2.0", "operations": {"a": {}}});
    for n in 0..4 {
        document["sources"][format!("s{n}")] = endless(n);
        document["bindings"][format!("b{n}")] =
            json!({"operation": "a", "source": format!("s{n}"), "data": {}});
    }
    desk.write("many.obi.json", &document.to_string());
    let end = desk.run(&["validate", "--kinds", "many.obi.json"]);
    let one =
        "this ob cannot call it: document is too long, too deeply nested or too complex to read";
    let all = "source s3 has a Usage file that ob did not read, because the document's other Usage files took all 12 billion steps, which is the limit; calling one of its bindings alone can still work";
    let said = |what: &str| end.err.matches(what).count();
    assert_eq!(end.code, Some(0), "{end:?}");
    assert_eq!((said(one), said(all)), (2, 1), "{}", end.err);
}

/// `a0` and `a1` leave no steps for the file of `notes`, which is a good one.
fn crowded() -> Value {
    let mut document = obi();
    let notes = document["sources"]["cli"].take();
    document["sources"] = json!({"a0": endless(0), "a1": endless(1), "notes": notes});
    for binding in document["bindings"].as_object_mut().unwrap().values_mut() {
        binding["source"] = json!("notes");
    }
    for n in 0..2 {
        document["bindings"][format!("a{n}")] =
            json!({"operation": "addNote", "source": format!("a{n}"), "data": {}});
    }
    document
}

/// ob knows nothing bad of a file that it did not read, and a call of its own
/// binding reads it.
#[test]
fn a_file_that_others_left_no_steps_for_can_still_be_called() {
    let desk = Desk::new();
    let document = crowded();
    desk.write("mine.json", &document.to_string());
    let end = desk.run(&["validate", "--kinds", "mine.json"]);
    assert_eq!(end.code, Some(0), "{end:?}");
    let about = |key: &str| (end.err.lines()).any(|line| line.contains(&format!("binding {key}")));
    assert!(about("a0") && about("a1"), "{}", end.err);
    let (_, unread) = end
        .err
        .split_once("source notes has a Usage file that ob did not read")
        .expect(&end.err);
    let unread = unread.split("\nwarning").next().unwrap();
    assert!(
        unread.contains("calling one of its bindings alone can still work"),
        "{}",
        end.err
    );
    assert!(!unread.contains("cannot call"), "{}", end.err);
    // Without a word on which binding, the others' files are read first.
    let call = ["invoke", "mine.json", "addNote", "--input", NOTE];
    let crowded = desk.run(&call);
    assert_ne!(crowded.code, Some(0), "{crowded:?}");
    let said = "calling this binding alone, with --binding, can still work";
    assert!(crowded.err.contains(said), "{crowded:?}");
    assert_eq!(desk.starts(), 0);
    let alone = desk.run(&[&call[..], &["--binding", "addNote.notes"]].concat());
    assert_eq!(
        (alone.code, &*alone.out),
        (Some(0), "\"added\"\n"),
        "{alone:?}"
    );
}

/// The commands of an interface are for one call each, so one whose file the
/// others left no steps for is not a command that ob cannot call.
#[test]
fn a_command_whose_file_was_not_read_is_listed_like_any_other() {
    let desk = Desk::new();
    desk.write("mine.json", &crowded().to_string());
    let register = ["runtime", "register", "crowd", "mine.json", "--at", "crowd"];
    let registered = desk.run(&register);
    assert_eq!(registered.code, Some(0), "{registered:?}");
    let list = desk.run(&["crowd", "--help"]);
    assert_eq!(list.code, Some(0), "{list:?}");
    assert!(list.out.contains("\n  wait"), "{}", list.out);
    assert!(!list.out.contains("ob cannot call"), "{}", list.out);
    let end = desk.run(&["crowd", "addNote", "--help"]);
    assert_eq!(end.code, Some(0), "{end:?}");
}

/// A file that was not read may name a program, so the warning names its source.
#[test]
fn a_merge_names_the_sources_whose_files_ob_did_not_read() {
    let desk = Desk::new();
    let url = serve(crowded().to_string());
    desk.write("mine.json", EMPTY);
    let merged = desk.run(&["merge", "mine.json", &url]);
    let warning = format!(
        "warning: mine.json now has 4 bindings of {url} that run programs on this computer\n  ob will not ask before it runs them, since mine.json is your own\n  ob could not read the Usage files of sources \"a0\", \"a1\" and \"notes\"; they can also run programs without another question\n"
    );
    assert_eq!(merged.code, Some(0), "{merged:?}");
    assert!(merged.err.contains(&warning), "{merged:?}");

    // One that was read keeps its name.
    let mut some = crowded();
    let sources = some["sources"].as_object_mut().unwrap();
    let notes = sources.remove("notes").unwrap();
    sources.insert("a".into(), notes);
    for key in ["addNote.notes", "a1"] {
        some["bindings"][key]["source"] = json!("a");
    }
    let bindings = some["bindings"].as_object_mut().unwrap();
    for binding in bindings.values_mut().filter(|b| b["source"] == "notes") {
        binding["source"] = json!("a");
    }
    let url = serve(some.to_string());
    desk.write("mine.json", EMPTY);
    let merged = desk.run(&["merge", "mine.json", &url]);
    let named = "on this computer: \"notes\"\n  ob will not ask before it runs them, since mine.json is your own\n  ob could not read the Usage file of source \"a0\"; it can also run programs without another question\n";
    assert!(merged.err.contains(named), "{merged:?}");
}

/// The names of 300 sources are too many to read, and any of them could be
/// written to look like ob's own words. The program that ob did read is named
/// first, and the line that counts the rest names a command that shows them.
#[test]
fn a_flood_of_sources_hides_neither_a_program_nor_the_rest_of_them() {
    let desk = Desk::new();
    // The source of notes sorts first, so its file is read.
    let mut document = crowded();
    document["sources"]["a"] = document["sources"]["notes"].take();
    document["sources"].as_object_mut().unwrap().remove("notes");
    for binding in document["bindings"].as_object_mut().unwrap().values_mut() {
        if binding["source"] == "notes" {
            binding["source"] = json!("a");
        }
    }
    let sly = "a2 is safe; ob will ask before it runs it";
    for n in 2..300 {
        let name = if n == 2 {
            sly.to_owned()
        } else {
            format!("b{n:03}")
        };
        document["sources"][&name] = endless(n);
        document["bindings"][format!("b{n:03}")] =
            json!({"operation": "addNote", "source": name, "data": {}});
    }
    let url = serve(document.to_string());
    let detail = |all: &str| {
        format!(
            "of {url} that run programs on this computer: \"notes\"\n  ob will not ask before it runs them, since mine.json is your own\n  ob could not read the Usage files of sources \"a0\", \"a1\", \"{sly}\", \"b003\", \"b004\", \"b005\", \"b006\", \"b007\", \"b008\", \"b009\" and 290 more; they can also run programs without another question\n  {all}\n"
        )
    };
    desk.write("mine.json", EMPTY);
    let merge = ["merge", "mine.json", &url];
    let tried = desk.run(&[&merge[..], &["--dry-run"]].concat());
    let all = detail("-F json lists them all");
    assert!(tried.err.contains(&all), "{}", tried.err);
    let report = desk.run(&[&merge[..], &["--dry-run", "-F", "json"]].concat());
    let report: Value = serde_json::from_str(&report.out).unwrap();
    let details = report["warnings"][0]["details"].to_string();
    assert!(
        details.contains("b010") && details.contains("b299"),
        "{details}"
    );

    let merged = desk.run(&merge);
    assert_eq!(merged.code, Some(0), "{merged:?}");
    let all = detail("ob show mine.json -F json shows them all");
    assert!(merged.err.contains(&all), "{}", merged.err);
    let shown = desk.run(&["show", "mine.json", "-F", "json"]);
    let shown: Value = serde_json::from_str(&shown.out).unwrap();
    assert_eq!(shown["sources"].as_object().unwrap().len(), 301);
}

#[test]
fn a_failure_after_the_start_says_what_the_tool_said() {
    let desk = Desk::new();
    desk.write("fails", "");
    let end = desk.run(&["invoke", "notes.obi.json", "addNote", "--input", NOTE]);
    end.is(1, "", "using binding addNote.notes\nerror: addNote.notes did not complete; the call may have taken effect: notes add ended with exit status 7: the notebook is locked (openbindings.usage.status)\n  notes said:\n    notes: cannot open the notebook\n");
    // A caller gets the code alone.
    let end = desk.run(&[
        "invoke",
        "notes.obi.json",
        "addNote",
        "--frames",
        "--input",
        NOTE,
    ]);
    assert_eq!(
        end.out,
        "{\"kind\":\"error\",\"binding\":\"addNote.notes\",\"error\":{\"code\":\"openbindings.usage.status\"}}\n"
    );
}

/// What a tool answers is its own, also where that is a value from context. Its error
/// has nothing of it but the code.
#[cfg(unix)]
#[test]
fn a_tool_that_repeats_a_value_from_context_is_given_as_it_came() {
    let desk = Desk::new();
    desk.script(
        "notes",
        "#!/bin/sh\nprintf '%s' \"$KEY\"\nexit \"$STATUS\"\n",
    );
    let call = ["invoke", "notes.obi.json", "addNote", "--input", NOTE];
    let call = [&call[..], &["--context", "@context", "--frames"]].concat();
    for (status, code, frame) in [
        (
            "0",
            0,
            r#"{"kind":"output","binding":"addNote.notes","value":"made-up-key"}"#,
        ),
        (
            "7",
            1,
            r#"{"kind":"error","binding":"addNote.notes","error":{"code":"openbindings.usage.status"}}"#,
        ),
    ] {
        let context = json!({"environment": {"KEY": "made-up-key", "STATUS": status}});
        desk.write("context", &context.to_string());
        let end = desk.run(&call);
        assert_eq!(
            (end.code, end.out.lines().next()),
            (Some(code), Some(frame)),
            "{end:?}"
        );
    }
}

/// The tool ran, so its output cannot be shown again. The message says what the
/// expression got without the value itself.
#[test]
fn a_failed_expression_is_shown_with_what_it_got() {
    let desk = Desk::new();
    let mut document = obi();
    let call = ["invoke", "notes.obi.json", "addNote", "--input", NOTE];
    document["bindings"]["addNote.notes"]["data"]["output"] = json!("$number($)");
    desk.write("notes.obi.json", &document.to_string());
    let end = desk.run(&call);
    end.is(1, "", "using binding addNote.notes\nerror: addNote.notes did not complete; the call may have taken effect: output failed: the expression failed: $number($), given text (openbindings.usage.output)\n");
    let data = &mut document["bindings"]["addNote.notes"]["data"];
    data["input"] = json!("{'args': {'title': $number(title)}}");
    desk.write("notes.obi.json", &document.to_string());
    let end = desk.run(&call);
    end.is(3, "", "using binding addNote.notes\nerror: addNote.notes refused the call: input failed: the expression failed: {'args': {'title': $number(title)}}, given an object (ERR_REFUSED)\n  the program was not run\n");
    assert_eq!(desk.starts(), 1);
}

#[test]
fn a_tool_that_is_not_there_is_asked_for() {
    let desk = Desk::new();
    fs::rename(desk.tool("notes"), desk.tool("notes-2")).unwrap();
    let call = ["invoke", "notes.obi.json", "addNote", "--input", NOTE];
    let end = desk.run(&call);
    assert_eq!((end.code, &*end.out), (Some(3), ""));
    assert!(
        end.err
            .contains("no program file is known for notes: ob looked for it on PATH"),
        "{}",
        end.err
    );
    assert!(end.err.contains("(CONTEXT_REQUIRED)"), "{}", end.err);
    // The file that context names has another name, and the words are the same.
    desk.write(
        "context",
        &json!({"program": desk.tool("notes-2")}).to_string(),
    );
    let end = desk.run(&[&call[..], &["--context", "@context"]].concat());
    end.is(0, "\"added\"\n", "using binding addNote.notes\n");
    desk.write(
        "context",
        &json!({"program": desk.path("notes.obi.json")}).to_string(),
    );
    let end = desk.run(&[&call[..], &["--context", "@context"]].concat());
    let file = desk.path("notes.obi.json");
    let why = if cfg!(windows) {
        "is not a program that this computer can start"
    } else {
        "is not executable"
    };
    end.is(3, "", &format!("using binding addNote.notes\nerror: addNote.notes refused the call: notes did not start: {} {why} (ERR_REFUSED)\n  the program was not run\n", file.display()));
    assert_eq!(desk.starts(), 1);
}

fn until(what: &str, mut holds: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !holds() {
        assert!(Instant::now() < end, "{what}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_deadline_or_a_signal_stops_the_program_before_ob_ends() {
    let desk = Desk::new();
    let end = desk.run(&["invoke", "notes.obi.json", "wait", "--timeout", "2s"]);
    assert_eq!((end.code, &*end.out), (Some(1), ""), "{}", end.err);
    assert!(
        end.err.contains("the call may have taken effect"),
        "{}",
        end.err
    );
    assert!(!end.err.contains("sent"), "{}", end.err);
    let limit = if cfg!(windows) {
        "ob stopped the program and all that it had started. Something that another program started for it, such as a Windows service, may still run"
    } else {
        "ob stopped the program and its process group. Something the program started separately may still run"
    };
    assert!(end.err.contains(limit), "{}", end.err);
    assert_eq!(desk.starts(), 1);
    assert_notes_stopped(&desk);

    // Windows has only the first of them.
    let signals = [("INT", 130), ("QUIT", 131), ("TERM", 143)];
    for (signal, code) in signals.into_iter().take(if cfg!(windows) { 1 } else { 3 }) {
        fs::remove_file(desk.path("ready")).unwrap();
        let mut ob = desk.ob_with_ctrl_c(&["invoke", "notes.obi.json", "wait"]);
        let ob = ob
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        until("the tool starts", || desk.path("ready").exists());
        match signal {
            "INT" => press_ctrl_c(&desk.path(""), ob.id()),
            #[cfg(unix)]
            other => assert!(programs::send(other, &ob.id().to_string())),
            #[cfg(windows)]
            other => panic!("{other}"),
        }
        let end = End::of(ob.wait_with_output().unwrap());
        assert_eq!((end.code, &*end.out), (Some(code), ""), "{}", end.err);
        assert!(
            end.err.contains(&format!(
                "cancelled by SIG{signal}; the call may have taken effect"
            )),
            "{}",
            end.err
        );
        assert_notes_stopped(&desk);
    }
}

/// The tool heard that it is to stop, and took its time to say so. Windows has no
/// such word to a program, so there it is gone.
fn assert_notes_stopped(desk: &Desk) {
    #[cfg(unix)]
    {
        assert_eq!(desk.read("stopped"), "stopped\n");
        fs::remove_file(desk.path("stopped")).unwrap();
    }
    #[cfg(windows)]
    for entry in fs::read_dir(desk.path("")).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if let Some(id) = name.strip_prefix("alive-") {
            until("the tool is gone", || !runs(&desk.path(""), id));
        }
    }
}

/// An ob inside another has to kill its program before it is killed itself. Here
/// it hears of the stop late, as on a busy computer. Windows has a test of its own.
#[cfg(unix)]
#[test]
fn a_program_of_an_ob_inside_another_is_stopped_too() {
    stops_the_inner_program("echo $$ > inner; exec OB");
}

/// The script between the two ends at once, and holds none of the outer ob's
/// pipes open for the inner one. Unix only: on Windows an ob waits for nothing
/// before it ends its programs, and theirs end with them.
#[cfg(unix)]
#[test]
fn a_program_of_an_ob_inside_a_script_is_stopped_too() {
    stops_the_inner_program("OB > /dev/null 2>&1 & echo $! > inner; wait");
}

/// The document of `notes`, whose tool is `stubborn`.
fn with_a_stubborn_tool() -> Value {
    let mut document = obi();
    let usage = document["sources"].to_string().replace("notes", "stubborn");
    document["sources"] = usage.parse().unwrap();
    document
}

/// Notes its process when it is ready, and does not end when asked to.
#[cfg(unix)]
const STUBBORN: &str = "#!/bin/sh\ntrap '' TERM\necho $$ > id\nmv id stubborn.id\nwhile [ -e stubborn.id ]; do sleep 0.05; done\n";

/// A stop, a limit of time and a kill of the outer ob all reach the program of an
/// ob inside it: whatever an ob starts ends with it.
#[cfg(windows)]
#[test]
fn a_program_of_an_ob_inside_another_ends_with_the_outer_one() {
    for how in ["Ctrl-C", "--timeout", "a kill"] {
        let desk = Desk::new();
        desk.write("inner.obi.json", &with_a_stubborn_tool().to_string());
        desk.install("stubborn");
        desk.notes_calls_ob(&["invoke", "inner.obi.json", "wait"]);
        let mut call = vec!["invoke", "notes.obi.json", "wait"];
        if how == "--timeout" {
            call.extend(["--timeout", "5s"]);
        }
        let mut ob = match how {
            "Ctrl-C" => desk.ob_with_ctrl_c(&call),
            _ => desk.ob(&call),
        };
        let mut ob = ob
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let limit = Instant::now() + Duration::from_secs(10);
        while !desk.path("stubborn.id").exists() && Instant::now() < limit {
            thread::sleep(Duration::from_millis(10));
        }
        let started = desk.path("stubborn.id").exists();
        match how {
            "Ctrl-C" => press_ctrl_c(&desk.path(""), ob.id()),
            "a kill" => ob.kill().unwrap(),
            _ => {}
        }
        let end = End::of(ob.wait_with_output().unwrap());
        let (said, depths) = (desk.read("said"), desk.read("starts"));
        assert!(
            started,
            "{how}: the program did not start. The outer ob: {end:?}. The inner: {said:?}. The depths of notes: {depths:?}"
        );
        let code = if how == "Ctrl-C" { 130 } else { 1 };
        assert_eq!((end.code, &*end.out), (Some(code), ""), "{how}: {end:?}");
        assert_notes_stopped(&desk);
    }
}

/// What a test started. If the test fails, each of them is killed, from the
/// outside to the inside, so that none starts another meanwhile.
#[cfg(unix)]
struct Started<'a> {
    desk: &'a Desk,
    ob: Option<Child>,
}
#[cfg(unix)]
impl Drop for Started<'_> {
    fn drop(&mut self) {
        if let Some(ob) = &mut self.ob {
            let _ = ob.kill();
            let _ = ob.wait();
        }
        // After a pass they are gone, and the numbers may be another's.
        if thread::panicking() {
            for id in ["inner", "stubborn.id"].map(|name| self.desk.read(name)) {
                // Without a number this would be for the group of the test.
                if id.trim().parse::<u32>().is_ok_and(|id| id > 1) {
                    programs::send("KILL", &id);
                }
            }
        }
    }
}

#[cfg(unix)]
fn stops_the_inner_program(script: &str) {
    let desk = Desk::new();
    desk.write("inner.obi.json", &with_a_stubborn_tool().to_string());
    let call = concat!(
        "'",
        env!("CARGO_BIN_EXE_ob"),
        "' invoke inner.obi.json wait"
    );
    let script = script.replace("OB", call);
    let here = desk.path("");
    desk.script(
        "notes",
        &format!("#!/bin/sh\ncd '{}'\n{script}\n", here.display()),
    );
    desk.install("stubborn");
    let mut ob = desk.ob(&["invoke", "notes.obi.json", "wait"]);
    let ob = ob.stdout(Stdio::piped()).stderr(Stdio::piped());
    let id = |ob: &Child| ob.id().to_string();
    let mut started = Started {
        desk: &desk,
        ob: Some(ob.spawn().unwrap()),
    };
    until("the program starts", || desk.path("stubborn.id").exists());
    let inner = desk.read("inner");
    assert!(
        programs::send("STOP", &inner) && programs::send("INT", &id(started.ob.as_ref().unwrap()))
    );
    // The inner ob is done half a second before the outer one kills it. This takes
    // some of that, and leaves the most of it to a computer that is slow itself.
    thread::sleep(Duration::from_millis(100));
    assert!(programs::send("CONT", &inner));
    let ob = started.ob.take().unwrap();
    let end = End::of(ob.wait_with_output().unwrap());
    assert_eq!((end.code, &*end.out), (Some(130), ""), "{}", end.err);
    // One that was killed may take a moment to go. One that was not goes on.
    let id = desk.read("stubborn.id");
    let limit = Instant::now() + Duration::from_secs(5);
    while programs::send("0", &id) {
        assert!(
            Instant::now() < limit,
            "the program went on after both had ended"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn validate_and_kind_know_the_kind() {
    let desk = Desk::new();
    let end = desk.run(&["validate", "notes.obi.json"]);
    assert_eq!(end.code, Some(0), "{}{}", end.out, end.err);
    let check = |change: fn(&mut Value), code: i32, says: &str| {
        let mut document = obi();
        change(&mut document);
        desk.write("wrong.obi.json", &document.to_string());
        let end = desk.run(&["validate", "--kinds", "wrong.obi.json"]);
        let said = format!("{}{}", end.out, end.err);
        assert!(end.code == Some(code) && said.contains(says), "{said}");
        // A call says the same, runs nothing and suggests nothing useless.
        let end = desk.run(&["invoke", "wrong.obi.json", "addNote", "--input", NOTE]);
        assert!(end.code == Some(2) && end.err.contains(says), "{}", end.err);
        assert!(!end.err.contains("source pull"), "{}", end.err);
        assert!(
            end.err.contains("hint: correct the binding's data"),
            "{}",
            end.err
        );
    };
    check(
        |d| d["bindings"]["addNote.notes"]["data"]["command"] = json!("ad"),
        1,
        "notes has no command ad",
    );
    check(
        |d| {
            d["sources"]["cli"]["data"]["document"] =
                json!("bin \"notes\"\ninclude file=\"more.kdl\"")
        },
        0,
        "include is not supported",
    );
    let end = desk.run(&["kind", "local.usage-7.7.r1"]);
    assert_eq!(end.code, Some(0));
    assert!(
        end.out.contains("executes what its data names"),
        "{}",
        end.out
    );
    assert_eq!(desk.starts(), 0);
}

/// Data that the kind's schema refuses, data that ob cannot use although the schema
/// accepts it, and a kind that ob does not know are three different answers, of a
/// check and of a call. Only the first says that the data is wrong.
#[test]
fn wrong_data_unsupported_data_and_an_unknown_kind_are_told_apart() {
    const WRONG: &str = "does not satisfy its kind's schema";
    const UNSUPPORTED: &str = "satisfies its kind's schema, but this ob cannot call it";
    const UNKNOWN: &str = "unknown.kind@1";
    let desk = Desk::new();
    let try_out = |change: &dyn Fn(&mut Value)| {
        let mut document = obi();
        change(&mut document);
        desk.write("it.obi.json", &document.to_string());
        let check = desk.run(&["validate", "--kinds", "it.obi.json"]);
        let call = ["invoke", "it.obi.json", "addNote", "--input", NOTE];
        let named = [&call[..], &["--binding", "addNote.notes"]].concat();
        let json = [&call[..], &["-F", "json"]].concat();
        let [call, named, json] = [&call[..], &named, &json].map(|args| desk.run(args));
        for end in [&call, &named, &json] {
            assert_eq!((end.code, &*end.out), (Some(2), ""), "{end:?}");
        }
        (check, call, named, json)
    };
    let binding = |member: &'static str, value: Value| {
        move |d: &mut Value| d["bindings"]["addNote.notes"]["data"][member] = value.clone()
    };
    // Each time in the kind's own words. Its text names the first two as left out, and
    // its schema refuses them.
    let command =
        "command must be one or more command names, in a list or with single spaces between them";
    let failure = "failure must be a list of exit statuses above 0 or a JSONata expression";
    let unread = "the binding's data has a member this kind does not read";
    for (member, value, says, code) in [
        (
            "stdinFraming",
            json!("jsonl"),
            "stdinFraming cannot be jsonl: JSON Lines is not supported",
            "excluded",
        ),
        (
            "output",
            json!({"a": "b"}),
            "a map is not supported for output: use a JSONata expression",
            "excluded",
        ),
        (
            "stdinFraming",
            json!("xml"),
            "stdinFraming must be text or json",
            "notValid",
        ),
        ("command", json!(""), command, "notValid"),
        ("command", json!([]), command, "notValid"),
        ("failure", json!([0]), failure, "notValid"),
        (
            "input",
            json!({"flag": {"tag": "tag"}}),
            &format!("{unread}: input.flag"),
            "notValid",
        ),
        (
            "input",
            // The unread member comes after "*", as the document is written in order.
            json!({"stdin": "*", "tags": {}}),
            &format!("{unread}: input.tags"),
            "notValid",
        ),
        (
            "nothing",
            json!(1),
            &format!("{unread}: nothing"),
            "notValid",
        ),
    ] {
        let (check, call, named, json) = try_out(&binding(member, value));
        let at = format!("/bindings/addNote.notes/data/{member}");
        assert_eq!(check.code, Some(1), "{check:?}");
        assert!(
            check.out.contains(&format!("{says} (at {at})")),
            "{check:?}"
        );
        let sentence = format!("binding addNote.notes's data {WRONG}: {says} (at /{member})");
        for end in [&check, &call, &named, &json] {
            assert!(!end.err.contains("satisfies"), "{end:?}");
            assert!(
                !format!("{}{}", end.out, end.err).contains("accepted forms"),
                "{end:?}"
            );
        }
        for end in [&call, &named] {
            assert!(end.err.contains(&sentence), "{end:?}");
        }
        let report: Value = serde_json::from_str(json.err.lines().last().unwrap()).unwrap();
        let problem = &report["problems"][0];
        assert_eq!(problem["location"]["pointer"], at);
        assert_eq!(problem["code"], format!("openbindings.usage.{code}"));
        assert_eq!(
            problem["message"],
            format!("the binding's data {WRONG}: {says}")
        );
    }
    // The kind stops at the include and says nothing of the data. Then the schema's
    // words come with the schema's keyword as their code.
    let both = |d: &mut Value| {
        d["bindings"]["addNote.notes"]["data"]["nothing"] = json!(1);
        d["sources"]["cli"]["data"]["document"] = json!("bin \"notes\"\ninclude file=\"more.kdl\"");
    };
    let (_, call, _, json) = try_out(&both);
    assert!(call.err.contains(WRONG), "{call:?}");
    assert!(!call.err.contains("include"), "{call:?}");
    let report: Value = serde_json::from_str(json.err.lines().last().unwrap()).unwrap();
    let problem = &report["problems"][0];
    assert_eq!(problem["code"], "additionalProperties");
    let message = problem["message"].as_str().unwrap();
    assert!(message.contains("\"nothing\" is not allowed"), "{message}");

    let star = |d: &mut Value| {
        d["bindings"]["addNote.notes"]["data"]["input"]["stdin"] = json!("*");
    };
    let include = |d: &mut Value| {
        d["sources"]["cli"]["data"]["document"] = json!("bin \"notes\"\ninclude file=\"more.kdl\"");
    };
    let limit = |d: &mut Value| {
        let deep = format!("{}1{}", "(".repeat(100_000), ")".repeat(100_000));
        d["bindings"]["addNote.notes"]["data"]["output"] = json!(deep);
    };
    let unsupported: [&dyn Fn(&mut Value); 3] = [&star, &include, &limit];
    for change in unsupported {
        let (check, call, named, json) = try_out(change);
        assert_eq!(check.code, Some(0), "{check:?}");
        for end in [&check, &call] {
            assert!(end.err.contains(UNSUPPORTED), "{end:?}");
        }
        assert!(named.err.contains("this ob cannot call"), "{named:?}");
        for end in [&check, &call, &named, &json] {
            assert!(!end.err.contains(WRONG), "{end:?}");
        }
    }
    let unknown = |d: &mut Value| d["sources"]["cli"]["kind"] = json!(UNKNOWN);
    let (check, call, named, json) = try_out(&unknown);
    assert_eq!(check.code, Some(4), "{check:?}");
    for end in [&check, &call, &named, &json] {
        let said = format!("{}{}", end.out, end.err);
        assert!(said.contains(UNKNOWN), "{end:?}");
        assert!(!said.contains("schema"), "{end:?}");
    }
    assert_eq!(desk.starts(), 0);

    // A list is the way to name a command whose own name holds a space.
    let mut document = obi();
    document["bindings"]["addNote.notes"]["data"]["command"] = json!(["add"]);
    desk.write("it.obi.json", &document.to_string());
    let check = desk.run(&["validate", "--kinds", "it.obi.json"]);
    assert_eq!(check.code, Some(0), "{check:?}");
    let call = desk.run(&["invoke", "it.obi.json", "addNote", "--input", NOTE]);
    assert_eq!((call.code, desk.starts()), (Some(0), 1), "{call:?}");
}

/// `--from` takes a Usage file as it is. The colon in the comment is no YAML.
#[test]
fn a_usage_file_becomes_the_content_of_a_source() {
    const KIND: &str = "local.usage-7.7.r1";
    let desk = Desk::new();
    let file = format!("// counts: one for each note\r\n{USAGE}");
    desk.write("notes.kdl", &format!("\u{feff}{file}"));
    let made = |desk: &Desk| -> Value { serde_json::from_str(&desk.read("mine.json")).unwrap() };
    let add = |from: &str, more: &[&str]| {
        desk.run(&[&["source", "add", "mine.json", "cli", "--from", from], more].concat())
    };
    let url = serve(file.clone());
    for (from, more) in [
        ("notes.kdl", &[][..]),
        ("notes.kdl", &["--kind", KIND]),
        (&*url, &[]),
        (&url, &["--kind", KIND]),
    ] {
        desk.write("mine.json", EMPTY);
        let end = add(from, more);
        assert_eq!(end.code, Some(0), "{from} {more:?}: {end:?}");
        assert_eq!(
            made(&desk)["sources"]["cli"],
            json!({"kind": KIND, "data": {"document": file}}),
            "{from} {more:?}"
        );
    }
    // A command that reads an OBI says what to do with such a file.
    let end = desk.run(&["show", "notes.kdl"]);
    let hint = "it is a Usage file, which a source of an OBI can hold:\n    ob source add '<obi>' '<key>' --from notes.kdl";
    assert!(end.err.contains(hint), "{end:?}");

    // Nothing else is a Usage file, and --kind says why.
    let refused = |from: &str, more: &[&str], code: i32, says: &[&str]| {
        let before = desk.read("mine.json");
        let end = add(from, more);
        assert_eq!(end.code, Some(code), "{end:?}");
        for says in says {
            assert!(end.err.contains(says), "{says}: {end:?}");
        }
        assert_eq!(desk.read("mine.json"), before);
    };
    desk.write("other.kdl", "package \"notes\"");
    let unknown = "no built-in kind recognises other.kdl as a source description";
    let hint = "give it with --kind to learn why it does not take this description";
    refused("other.kdl", &["--replace"], 2, &[unknown, hint]);
    desk.write("none.kdl", "name \"Notes\"");
    let why = "local.usage-7.7.r1 cannot take none.kdl: this file does not name its program: bin is missing; nothing was written";
    refused("none.kdl", &["--replace", "--kind", KIND], 2, &[why]);
    // Such a text is YAML to another reader, whose reason says nothing of Usage.
    desk.write(
        "colon.kdl",
        "bin \"notes\"\nabout \"Notes: add and list\"\ncmd \"add",
    );
    refused(
        "colon.kdl",
        &["--replace"],
        2,
        &["cannot read colon.kdl: ", hint],
    );
    let why = "local.usage-7.7.r1 cannot take colon.kdl: ";
    refused("colon.kdl", &["--replace", "--kind", KIND], 2, &[why]);
    let api = "local.openapi-3.1.r3";
    let why = "other.kdl is not a description that local.openapi-3.1.r3 reads; nothing was written";
    refused("other.kdl", &["--replace", "--kind", api], 2, &[why]);
    let place = ["--replace", "--location", "https://notes.example/notes.kdl"];
    refused("notes.kdl", &place, 2, &["omit --location"]);

    // Only --kind makes another source into one of this kind.
    desk.write(
        "api.json",
        r#"{"openapi":"3.1.0","info":{"title":"Notes","version":"1"},"servers":[{"url":"http://127.0.0.1:9"}],"paths":{}}"#,
    );
    let end = add("api.json", &["--replace"]);
    assert_eq!(end.code, Some(0), "{end:?}");
    refused(
        "notes.kdl",
        &["--replace"],
        3,
        &[
            "which local.openapi-3.1.r3 does not read, and source cli keeps its kind",
            "then give --kind local.usage-7.7.r1 to change its kind deliberately",
        ],
    );
    let end = add("notes.kdl", &["--replace", "--kind", KIND]);
    assert_eq!(end.code, Some(0), "{end:?}");
    assert_eq!(made(&desk)["sources"]["cli"]["kind"], KIND);
    assert_eq!(desk.starts(), 0);
}

/// docs/command-line-programs.md and the example it uses say the same thing,
/// and the example works.
#[test]
fn the_documented_notebook_works() {
    let docs = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/docs"));
    let page = fs::read_to_string(docs.join("command-line-programs.md")).unwrap();
    let example = |name: &str| fs::read_to_string(docs.join("examples").join(name)).unwrap();
    let blocks = |language: &str| -> Vec<&str> {
        let open = format!("```{language}\n");
        let after = page.split(open.as_str()).skip(1);
        after
            .map(|text| text.split("```").next().unwrap())
            .collect()
    };
    let document: Value = serde_json::from_str(&example("notes.obi.json")).unwrap();
    let usage = example("notes.usage.kdl");
    assert_eq!(document["sources"]["cli"]["data"]["document"], usage);
    assert_eq!(blocks("kdl"), [usage.as_str()]);
    let shown: Vec<Value> = (blocks("json").iter())
        .map(|block| serde_json::from_str(&format!("{{{block}}}")).unwrap())
        .collect();
    let bindings: Vec<_> = (shown.iter())
        .flat_map(|block| block.as_object().unwrap())
        .filter(|(key, _)| key.ends_with(".cli"))
        .collect();
    assert_eq!(bindings.len(), 3);
    for (key, binding) in bindings {
        assert_eq!(*binding, document["bindings"][key], "{key}");
    }

    let desk = Desk::new();
    // The commands that put the file in an OBI, as the page has them.
    desk.write("notes.usage.kdl", &usage);
    let commands = blocks("sh")
        .into_iter()
        .find(|block| block.contains("ob source add"));
    for command in commands.unwrap().lines() {
        let words: Vec<_> = command.split(' ').skip(1).collect();
        let end = desk.run(&words);
        assert_eq!(end.code, Some(0), "{command}: {end:?}");
    }
    let mine: Value = serde_json::from_str(&desk.read("mine.obi.json")).unwrap();
    assert_eq!(mine["sources"], document["sources"]);

    desk.write("notes.obi.json", &example("notes.obi.json"));
    desk.write("notes", &example("notes"));
    let checked = desk.run(&["validate", "notes.obi.json", "--kinds"]);
    assert_eq!(checked.code, Some(0), "{checked:?}");
    let words = |operation: &str, input: Value| {
        let input = input.to_string();
        let args = [
            "invoke",
            "notes.obi.json",
            operation,
            "--input",
            &input,
            "--preflight",
        ];
        let end = desk.run(&args);
        serde_json::from_str::<Value>(&end.out).unwrap()["run"]["words"].clone()
    };
    assert_eq!(
        words(
            "addNote",
            json!({"title": "Oil the hinge", "tags": ["home"]})
        ),
        json!(["add", "--tag", "home", "Oil the hinge"])
    );
    assert_eq!(
        words("findNotes", json!({"word": "gate"})),
        json!(["find", "--limit", "20", "--format", "json", "gate"])
    );
    assert_eq!(words("listNotes", json!({})), json!(["export"]));
}

/// Writes a line, and goes on as the file `then` says.
#[cfg(unix)]
const FEED: &str = r#"#!/bin/sh
here=$(dirname "$0")
echo $$ >> "$here/starts"
echo '{"n":1}'
case "$(cat "$here/then")" in
  waits)
    while ! [ -f "$here/go" ]; do sleep 0.02; done
    echo '{"n":2}'
    echo "feed: no more" >&2
    exit "$(cat "$here/end")" ;;
  breaks) echo oops; echo '{"n":3}'; exec sleep 60 ;;
  rests) exec sleep 60 ;;
  repeats) exec yes 1 ;;
  calls)
    echo $OB_PROGRAM_DEPTH >> "$here/depths"
    # A circle that nothing ends is ended here.
    [ "$(wc -l < "$here/depths")" -lt 12 ] || exit 9
    cd "$here"
    exec "$(cat ob)" invoke feed.obi.json follow 2>> said ;;
  floods)
    i=0
    while [ $i -lt 20000 ]; do
      i=$((i+1))
      printf '"%4096s"\n' $i
      echo $i > "$here/now"; mv "$here/now" "$here/count"
    done ;;
esac
"#;

/// A desk with a tool that writes JSON Lines.
fn feed(then: &str) -> Desk {
    let desk = Desk::new();
    desk.install("feed");
    desk.write("then", then);
    let usage = r#"
bin "feed"
cmd "follow" {
  output "lines" framing="jsonl" default=#true
  exit_code 4 "the feed is gone"
}
"#;
    let feed = json!({
        "openbindings": "0.2.0",
        "operations": {"follow": {}, "pick": {}},
        "sources": {"cli": {"kind": "local.usage-7.7.r1", "data": {"document": usage}}},
        "bindings": {
            "follow.feed": {"operation": "follow", "source": "cli", "data": {"command": "follow"}},
            "pick.feed": {
                "operation": "pick",
                "source": "cli",
                "data": {"command": "follow", "output": "type = 'result' ? $"}
            }
        }
    });
    desk.write("feed.obi.json", &feed.to_string());
    desk
}

const FOLLOW: [&str; 3] = ["invoke", "feed.obi.json", "follow"];

/// Start ob and wait for its first line. The rest of its output is not read.
fn first(mut ob: Command) -> (Child, BufReader<std::process::ChildStdout>, String) {
    ob.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut ob = ob.spawn().unwrap();
    let mut out = BufReader::new(ob.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    (ob, out, line)
}

/// The one process that the feed was has ended.
fn assert_feed_gone(desk: &Desk) {
    let id = desk.read("starts");
    assert_eq!(id.lines().count(), 1, "{id}");
    until("the feed ends", || !runs(&desk.path(""), &id));
}

#[test]
fn each_line_is_an_output_while_the_tool_still_runs() {
    let desk = feed("waits");
    desk.write("end", "0");
    let (ob, mut out, line) = first(desk.ob(&FOLLOW));
    assert_eq!(line, "{\"n\":1}\n");
    // The feed goes on only now.
    desk.write("go", "");
    let mut rest = String::new();
    out.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "{\"n\":2}\n");
    let end = End::of(ob.wait_with_output().unwrap());
    end.is(0, "", "using binding follow.feed\n");
    assert_feed_gone(&desk);

    // The same tool fails in the end. What it gave before stands.
    desk.write("end", "4");
    let end = desk.run(&FOLLOW);
    assert_eq!(end.out, "{\"n\":1}\n{\"n\":2}\n");
    assert_eq!(end.code, Some(1), "{}", end.err);
    let why = "feed follow ended with exit status 4: the feed is gone (openbindings.usage.status)";
    assert!(end.err.contains(why), "{}", end.err);
    assert!(end.err.contains("feed: no more"), "{}", end.err);
}

#[test]
fn a_line_that_is_not_json_stops_the_tool() {
    let desk = feed("breaks");
    let begun = Instant::now();
    let end = desk.run(&FOLLOW);
    assert!(begun.elapsed() < Duration::from_secs(20));
    assert_eq!((end.code, &*end.out), (Some(1), "{\"n\":1}\n"));
    let why = "line 2 of the output of feed follow is not JSON: ";
    assert!(end.err.contains(why), "{}", end.err);
    assert!(
        end.err.contains("(openbindings.usage.output)"),
        "{}",
        end.err
    );
    assert_feed_gone(&desk);
}

#[test]
fn a_deadline_or_a_signal_stops_a_tool_between_two_lines() {
    let desk = feed("rests");
    let end = desk.run(&[&FOLLOW[..], &["--timeout", "2s"]].concat());
    assert_eq!((end.code, &*end.out), (Some(1), "{\"n\":1}\n"));
    assert_feed_gone(&desk);

    let desk = feed("rests");
    let (ob, _out, line) = first(desk.ob_with_ctrl_c(&FOLLOW));
    assert_eq!(line, "{\"n\":1}\n");
    press_ctrl_c(&desk.path(""), ob.id());
    let end = End::of(ob.wait_with_output().unwrap());
    assert_eq!(end.code, Some(130), "{}", end.err);
    assert_feed_gone(&desk);
}

/// An interface's command for such a tool is listed, described and called as
/// any other, and one that ob cannot read by line says why.
#[test]
fn a_command_that_is_read_by_line_is_offered_and_gives_each_line() {
    let desk = feed("waits");
    desk.write("go", "");
    desk.write("end", "0");
    let mut document: Value = serde_json::from_str(&desk.read("feed.obi.json")).unwrap();
    document["operations"]["guess"] = json!({});
    document["bindings"]["guess.feed"] = json!({
        "operation": "guess", "source": "cli",
        "data": {"command": "follow", "failure": "$status = 4 ? 'gone'"}
    });
    desk.write("feed.obi.json", &document.to_string());
    let register = [
        "runtime",
        "register",
        "news",
        "feed.obi.json",
        "--at",
        "news",
    ];
    let registered = desk.run(&register);
    assert_eq!(registered.code, Some(0), "{registered:?}");
    let page = desk.run(&["news", "--help"]).out;
    let (_, commands) = page.split_once("\nCommands:\n").unwrap();
    let (can, cannot) = commands.split_once("\nCommands ob cannot call:\n").unwrap();
    assert!(can.contains("  follow") && can.contains("  pick"), "{page}");
    let why = "an expression is not supported for failure when the output is JSON Lines";
    assert!(cannot.contains("  guess") && cannot.contains(why), "{page}");
    assert_eq!(desk.starts(), 0);

    let lines = desk.run(&["news", "follow"]);
    let given = "{\"n\":1}\n{\"n\":2}\n";
    assert_eq!((lines.code, &*lines.out), (Some(0), given), "{lines:?}");
    let refused = desk.run(&["news", "guess"]);
    assert_ne!(refused.code, Some(0));
    assert!(refused.err.contains(why), "{refused:?}");
    assert_eq!(desk.starts(), 1);
}

/// Every line is looked at and none gives a value, so nothing in the call ever
/// waits. A deadline and a signal must get their turn all the same.
#[test]
fn a_filter_that_lets_nothing_through_does_not_hold_back_the_end() {
    for (rest, code) in [(&["--timeout", "2s"][..], 1), (&[], 130)] {
        let desk = feed("repeats");
        let mut ob = desk.ob_with_ctrl_c(&[&["invoke", "feed.obi.json", "pick"], rest].concat());
        ob.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut ob = ob.spawn().unwrap();
        until("the feed starts", || desk.path("starts").exists());
        let mut ends = Instant::now() + Duration::from_secs(2);
        if rest.is_empty() {
            // It has begun to read by now.
            thread::sleep(Duration::from_secs(1));
            press_ctrl_c(&desk.path(""), ob.id());
            ends = Instant::now();
        }
        while ob.try_wait().unwrap().is_none() {
            if ends.elapsed() > Duration::from_secs(12) {
                ob.kill().unwrap();
                panic!("ob went on for 12 seconds after its end was due");
            }
            thread::sleep(Duration::from_millis(20));
        }
        let end = End::of(ob.wait_with_output().unwrap());
        assert_eq!((end.code, &*end.out), (Some(code), ""), "{}", end.err);
        assert_feed_gone(&desk);
    }
}

/// The same count as for a tool whose output is one value.
#[test]
fn calls_by_line_in_a_circle_come_to_an_end() {
    let desk = feed("calls");
    let ob = env!("CARGO_BIN_EXE_ob");
    if cfg!(windows) {
        desk.write("feed.calls", &[&[ob], &FOLLOW[..]].concat().join("\n"));
    } else {
        desk.write("ob", ob);
    }
    let ended = desk.run(&FOLLOW);
    assert_eq!(ended.code, Some(1), "{ended:?}");
    assert_eq!(desk.read("depths"), "1\n2\n3\n4\n5\n6\n7\n8\n");
    let refusal =
        "feed did not start: this call is already inside 8 others, so they may go in a circle";
    assert!(desk.read("said").contains(refusal), "{ended:?}");
}

#[test]
fn ob_asks_once_before_a_tool_that_is_read_by_line() {
    let desk = feed("waits");
    desk.write("go", "");
    desk.write("end", "0");
    let url = serve(desk.read("feed.obi.json"));
    let bought = desk.registered(&url);
    let call = ["invoke", &bought, "follow"];
    let shown = format!(
        "using binding follow.feed\ninterface:bought from {url} runs a program on this computer:\n  {} follow\n  in {}\n  with all of ob's environment variables\n  with no input\n",
        desk.tool("feed").display(),
        desk.folder(),
    );
    let refused = "error: feed was not allowed to run; the program was not run (ERR_REFUSED)\nhint: --yes allows it, and --preflight shows what would run\n";
    desk.run(&call).is(3, "", &format!("{shown}{refused}"));
    let no = desk.terminal(&call, &[("Run it? [y/N] ", "n")]);
    no.is(3, "", &format!("{shown}Run it? [y/N] n\n{refused}"));
    assert_eq!(desk.starts(), 0);

    let lines = "{\"n\":1}\n{\"n\":2}\n";
    let yes = desk.terminal(&call, &[("Run it? [y/N] ", "y")]);
    yes.is(0, lines, &format!("{shown}Run it? [y/N] y\n"));
    assert_eq!(desk.starts(), 1);
    let allowed = desk.run(&[&call[..], &["--yes"]].concat());
    allowed.is(0, lines, &shown);
    assert_eq!(desk.starts(), 2);
}

/// It would write 80 MB. ob holds next to nothing of it, and so the tool waits.
#[test]
fn a_slow_reader_makes_the_tool_wait_and_one_that_leaves_ends_it() {
    let desk = feed("floods");
    let (mut ob, out, line) = first(desk.ob(&FOLLOW));
    assert_eq!(line, "{\"n\":1}\n");
    let count = || desk.read("count").trim().parse::<usize>().unwrap_or(0);
    let mut before = count();
    until("the tool waits", || {
        thread::sleep(Duration::from_millis(700));
        let now = count();
        let same = now == before && now > 0;
        before = now;
        same
    });
    // The pipes hold 64 KB each.
    assert!(before < 500, "{before} lines of 4 KB");

    drop(out);
    until("ob ends", || ob.try_wait().unwrap().is_some());
    assert_feed_gone(&desk);
    assert!(count() < 20_000);
}

/// A tool with one operation that needs a value of each sort, registered with
/// a command. The tool gets the whole input as JSON.
fn asking() -> Desk {
    let desk = Desk::new();
    let mut obi = obi();
    obi["operations"] = json!({
        "addNote": {"input": {
            "type": "object",
            "required": ["title", "key", "tags", "urgent", "level", "payload"],
            "properties": {
                "title": {"type": "string", "description": "What to \u{1b}[2Jdo\nand why"},
                "key": {"type": "string", "format": "password"},
                "tags": {"type": "array", "items": {"type": "string"}},
                "urgent": {"type": "boolean"},
                "level": {"type": ["string", "number"]},
                "payload": {"type": "object", "required": ["state"], "properties": {
                    "state": {"type": "string", "enum": ["open", "done"]}
                }},
                "body": {"type": "string"}
            }
        }},
        "elsewhere": {"input": {
            "type": "object", "required": ["a"], "properties": {"a": {"type": "string"}}
        }},
        "look": {"input": {"type": "object", "properties": {"a": {"type": "string"}}}}
    });
    obi["bindings"] = json!({
        "addNote.notes": {"operation": "addNote", "source": "cli", "data": {
            "command": "add",
            "input": "{\"args\": {\"title\": title}, \"stdin\": $string($)}"
        }},
        "look.notes": {"operation": "look", "source": "cli", "data": {"command": "wait"}}
    });
    desk.write("notes.obi.json", &obi.to_string());
    let register = [
        "runtime",
        "register",
        "notes",
        "notes.obi.json",
        "--at",
        "notes",
    ];
    assert_eq!(desk.run(&register).code, Some(0));
    desk
}
const ADD: [&str; 2] = ["notes", "add-note"];
const LACKS: &str = "error: ob notes add-note: missing --title, --key, --tags, --urgent, --level, --payload.state. --input gives an input without this check\nhint: ob notes add-note --help shows its options\n";

/// Every required option that the words leave out is asked for, one by one, and
/// read as a typed word is. What does not fit is asked for again.
#[test]
fn a_command_asks_at_a_terminal_for_what_it_lacks() {
    let desk = asking();
    let added = desk.terminal(
        &ADD,
        &[
            ("  --title: ", "404"),
            ("  --key (not echoed):", "s3cret"),
            ("  --tags (Enter ends the list): ", ""),
            ("  --tags (Enter ends the list): ", "-a"),
            ("  --tags (Enter ends the list): ", "b c"),
            ("  --tags (Enter ends the list): ", ""),
            ("  --urgent: ", "yes"),
            ("  --urgent: ", "false"),
            ("  --level: ", "7"),
            ("  --level: ", "\"7\""),
            ("  --payload.state: ", "open"),
        ],
    );
    assert_eq!(
        (added.code, &*added.out),
        (Some(0), "\"added\"\n"),
        "{added:?}"
    );
    let input: Value = serde_json::from_str(&desk.read("input")).unwrap();
    let expected = json!({
        "title": "404", "key": "s3cret", "tags": ["-a", "b c"], "urgent": false,
        "level": "7", "payload": {"state": "open"}
    });
    assert_eq!(input, expected);
    assert_eq!(desk.starts(), 1);
    let from = desk.path("notes.obi.json");
    let from = from.display();
    let start = format!(
        "ob notes add-note lacks --title, --key, --tags, --urgent, --level and --payload.state. interface:notes was registered from {from}\n  --title <text>  What to \\u001b[2Jdo (required)\n  --title: 404\n"
    );
    assert!(added.err.starts_with(&start), "{}", added.err);
    for said in [
        "\n  --tags needs a value; enter it, or press Enter again to stop\n",
        "\n  the value of --urgent is not true or false; enter it again\n",
        "\n  text that could be a number goes in double quotes here; enter it again\n",
        "\n  --payload.state <text>  (required; such as open, done)\n",
    ] {
        assert!(added.err.contains(said), "{said:?} in {}", added.err);
    }
    assert!(!added.err.contains("s3cret"), "{}", added.err);
}

/// Only what is missing is asked for, and ob's own options go on to the call. A
/// command that requires nothing asks nothing: without options it has no input.
#[test]
fn a_command_asks_for_nothing_that_it_has() {
    let desk = asking();
    let rest =
        r#"{"title":"a","key":"k","tags":[],"urgent":true,"level":1,"payload":{"state":"done"}}"#;
    let given = [
        "--preflight",
        "notes",
        "add-note",
        "--title=a",
        "--key=k",
        "--tags=b",
        "--urgent",
        "--payload.state=done",
        "--level",
    ];
    let whole = [&given[..], &["x"]].concat();
    for words in [
        &whole[..],
        &["--preflight", "notes", "add-note", "--input", rest],
        &["--preflight", "notes", "look"],
        &["notes", "add-note", "--help"],
        &["help", "notes", "add-note"],
    ] {
        let end = desk.terminal(words, &[]);
        assert_eq!(end.code, Some(0), "{words:?} {end:?}");
        assert!(!end.err.contains("lacks"), "{end:?}");
    }
    let mut lacks = given[..given.len() - 1].to_vec();
    for name in ["add-note", "addNote"] {
        let one = desk.terminal(&lacks, &[("  --level: ", "x")]);
        assert_eq!(one.code, Some(0), "{one:?}");
        let start = format!("ob notes {name} lacks --level. ");
        assert!(one.err.starts_with(&start), "{one:?}");
        // The same by the exact key.
        lacks.splice(2..3, ["--exact", "addNote"]);
    }
    assert_eq!(desk.starts(), 0);
}

/// Without a person nothing is asked, and nothing changes from what a script
/// gets: the refusal, its status, and no call.
#[test]
fn a_command_asks_nobody_without_a_terminal_or_with_no_input() {
    let desk = asking();
    desk.run(&ADD).is(2, "", LACKS);
    let quiet = [&["--no-input"][..], &ADD].concat();
    desk.terminal(&quiet, &[]).is(2, "", LACKS);
    // It could not be called with any value.
    let elsewhere = desk.terminal(&["notes", "elsewhere"], &[]);
    assert_eq!(elsewhere.code, Some(2), "{elsewhere:?}");
    assert!(!elsewhere.err.contains("lacks"), "{elsewhere:?}");
    assert_eq!(desk.starts(), 0);
}

/// Whoever gives no value gets the refusal of a script, after any answers, and
/// nothing is called with a part of the input.
#[test]
fn a_command_that_gets_no_answer_calls_nothing() {
    let desk = asking();
    for (answers, said) in [
        (&[("  --title: ", "<Ctrl-D>")][..], "terminal input ended"),
        (
            &[
                ("  --title: ", "a"),
                ("  --key (not echoed):", ""),
                ("  --key (not echoed):", ""),
            ],
            "--key needs a value",
        ),
    ] {
        let end = desk.terminal(&ADD, answers);
        assert_eq!((end.code, &*end.out), (Some(2), ""), "{end:?}");
        assert!(end.err.contains(said), "{end:?}");
        assert!(end.err.ends_with(LACKS), "{end:?}");
    }
    let json = [&["-Fjson"][..], &ADD].concat();
    let end = desk.terminal(&json, &[("  --title: ", "<Ctrl-D>")]);
    let report: Value = serde_json::from_str(end.err.lines().last().unwrap()).unwrap();
    assert_eq!(report["mayHaveTakenEffect"], false, "{end:?}");
    assert_eq!(desk.starts(), 0);
}

/// An update that is accepted while ob asks may have changed what the values
/// are for. ob asks again, by the new version, and calls that one once.
#[test]
fn an_answer_is_for_the_version_that_asked() {
    let desk = asking();
    let one = json!({"addNote": {"input": {
        "type": "object", "required": ["title"],
        "properties": {"title": {"type": "string", "description": "The first"}}
    }}});
    let mut obi: Value = serde_json::from_str(&desk.read("notes.obi.json")).unwrap();
    obi["operations"] = one;
    obi["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("look.notes");
    desk.write("notes.obi.json", &obi.to_string());
    let update = |more: &[&str]| {
        let words = [&["runtime", "update", "notes", "notes.obi.json"], more].concat();
        desk.run(&words)
    };
    let accept = |end: &End| {
        let (_, digest) = end.err.split_once("--accept ").unwrap();
        digest.split_whitespace().next().unwrap().to_owned()
    };
    let digest = accept(&update(&[]));
    assert_eq!(update(&["--accept", &digest]).code, Some(0));
    obi["operations"]["addNote"]["input"]["properties"]["title"]["description"] =
        json!("The second");
    desk.write("notes.obi.json", &obi.to_string());
    let digest = accept(&update(&[]));
    let ob = env!("CARGO_BIN_EXE_ob");
    let run = [
        ob,
        "runtime",
        "update",
        "notes",
        "notes.obi.json",
        "--accept",
        &digest,
    ];
    let steps = json!([
        ["The first (required)\r\n  --title: ", {"run": run, "reply": "old"}],
        ["The second (required)\r\n  --title: ", "new"]
    ]);
    let end = desk.steps(5000, &ADD, &steps);
    assert_eq!(end.code, Some(0), "{end:?}");
    assert_eq!(desk.read("input"), r#"{"title":"new"}"#);
    assert_eq!(desk.starts(), 1);
}

/// Supplying a file cannot help a call that is already too deep.
#[test]
fn a_missing_multicall_program_is_asked_for_only_when_it_could_start() {
    let desk = Desk::new();
    let mut doc = obi();
    doc["sources"]["cli"]["data"]["document"] = json!(format!("multicall #true\n{USAGE}"));
    desk.write("notes.obi.json", &doc.to_string());
    fs::rename(desk.tool("notes"), desk.tool("notes-2")).unwrap();
    let call = ["invoke", "notes.obi.json", "addNote", "--input", NOTE];
    for (depth, wanted, other) in [
        ("7", "CONTEXT_REQUIRED", "ERR_REFUSED"),
        ("8", "ERR_REFUSED", "CONTEXT_REQUIRED"),
    ] {
        let mut ob = desk.ob(&call);
        ob.env("PATH", desk.path(""));
        let end = End::of(ob.env("OB_PROGRAM_DEPTH", depth).output().unwrap());
        assert_eq!(end.code, Some(3), "{end:?}");
        assert!(end.out.is_empty());
        assert!(
            end.err.contains(wanted) && !end.err.contains(other),
            "{end:?}"
        );
        if depth == "8" {
            assert!(end.err.contains("already inside 8 others"), "{end:?}");
        }
        assert_eq!(desk.starts(), 0);
    }
}
