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
    fn saved(&self, url: &str) -> String {
        let end = self.run(&["get", url, "saved.json"]);
        assert_eq!(end.code, Some(0), "{end:?}");
        assert!(!format!("{end:?}").contains("private-query"));
        "saved.json".into()
    }
    /// Lets a word stand for a file.
    #[track_caller]
    fn shortcut(&self, word: &str, file: &str) {
        let end = self.run(&["shortcut", "add", word, file]);
        assert_eq!(end.code, Some(0), "{end:?}");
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
    #[cfg(windows)]
    fn notes_calls_ob(&self, words: &[&str]) {
        let ob = env!("CARGO_BIN_EXE_ob");
        self.write("notes.calls", &[&[ob], words].concat().join("\n"));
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
        "sources": {"cli": {"kind": "local.usage-7.7.r2", "data": {"document": USAGE}}},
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
    answer_at(TcpListener::bind("127.0.0.1:0").unwrap(), head, body)
}
fn answer_at(listener: TcpListener, head: String, body: String) -> String {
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

/// However often a flag is given, that is one run, or none when no run can have the words.
#[test]
fn a_flag_that_counts_is_given_that_often_in_one_run() {
    let desk = Desk::new();
    let mut counts = obi();
    let usage = USAGE.replace(
        "  arg \"<title>\"",
        "  flag \"-v --verbose\" count=#true\n  arg \"<title>\"",
    );
    counts["sources"]["cli"]["data"]["document"] = json!(usage);
    counts["operations"]["addNote"]["input"]["properties"]["loud"] = json!({"type": "number"});
    counts["bindings"]["addNote.notes"]["data"]["input"]["flags"]["verbose"] = json!("loud");
    desk.write("counts.obi.json", &counts.to_string());
    let call = |loud: &str| {
        let input = format!(r#"{{"title":"milk","loud":{loud}}}"#);
        desk.run(&["invoke", "counts.obi.json", "addNote", "--input", &input])
    };
    for (starts, loud, words) in [(1, "0", ""), (2, "2", "--verbose\n--verbose\n")] {
        desk.write("words", "");
        assert_eq!(call(loud).code, Some(0));
        assert_eq!(desk.starts(), starts);
        assert_eq!(desk.read("words"), format!("add\n{words}milk\n"));
    }
    for loud in ["1e1000000000", "1.5", "-1"] {
        let end = call(loud);
        assert!(
            end.code != Some(0) && end.err.contains("flags.verbose"),
            "{end:?}"
        );
        assert_eq!(desk.starts(), 2);
    }
}

/// Where two readers of the kind's text could send different words, the program writes down
/// the ones that Usage reads as the call meant, or it never starts.
#[test]
fn no_value_reaches_another_place_or_another_command() {
    let desk = Desk::new();
    let call = |body: &str, command: &str, input: Value| {
        let mut other = obi();
        let usage = format!("bin \"notes\"\n{body}\n");
        other["sources"]["cli"]["data"]["document"] = json!(usage);
        other["operations"]["addNote"]["input"] = json!({"type": "object"});
        other["bindings"]["addNote.notes"]["data"] = json!({"command": command});
        desk.write("other.obi.json", &other.to_string());
        desk.write("words", "");
        let before = desk.starts();
        let end = desk.run(&[
            "invoke",
            "other.obi.json",
            "addNote",
            "--input",
            &input.to_string(),
        ]);
        match (end.code, desk.starts() - before) {
            (Some(0), 1) => Ok(desk.read("words").trim_end().replace('\n', " ")),
            (Some(code), 0) if code != 0 => Err(end.err),
            _ => panic!("{end:?}"),
        }
    };
    let refused = |end: Result<String, String>, says: &str| {
        let why = end.unwrap_err();
        assert!(why.contains(says), "{why}");
    };

    // `--` leads to the first argument that is declared so, given or not (US77-060).
    let two = r#"cmd "two" { arg "[-- a]"; arg "[-- b]"; arg "[c]"; }"#;
    let without = call(two, "two", json!({"args": {"b": "x"}}));
    refused(without, "args.b cannot be given without args.a");
    let both = call(two, "two", json!({"args": {"a": "x", "b": "y"}}));
    assert_eq!(both.unwrap(), "two -- x y");

    // An alias inside a list would start another command (US77-061).
    let list = r#"cmd "clean" subcommand_precedence_over_arg=#true { arg "<files>..."; cmd "now" { alias "n"; }; }"#;
    for word in ["n", "now"] {
        let words = call(list, "clean", json!({"args": {"files": ["a", word]}}));
        assert_eq!(words.unwrap(), format!("clean -- a {word}"));
    }

    // A flag whose spelling an earlier set has is not there (US77-043).
    let sets = r#"flagset "a" { flag "-v --verbose"; }
flagset "b" { flag "-v --view"; }
cmd "run" { use "a" "b"; arg "[file]"; }"#;
    let dropped = call(sets, "run", json!({"flags": {"view": true}}));
    refused(dropped, "notes run has no flag view");
    let shared = r#"flagset "common" { flag "--verbose"; }
flagset "in" { use "common"; }
flagset "out" { use "common"; }
cmd "run" { use "out" "in"; }"#;
    for file in [sets, shared] {
        let kept = call(file, "run", json!({"flags": {"verbose": true}}));
        assert_eq!(kept.unwrap(), "run --verbose");
    }

    // A word that Usage has, with a value that it does not have (US77-011).
    for body in [
        r#"output "all" framing="ndjson" default=#true"#,
        r#"arg "[path]" double_dash="last""#,
        r#"flag "--all" count="yes""#,
        r#"flag "--all" action="restart""#,
    ] {
        let file = format!("cmd \"rm\" {{ {body}; }}");
        refused(call(&file, "rm", json!({})), "does not allow this value");
    }
    // Without a known scope for this flag, keep the reader's refusal.
    refused(
        call(
            r#"cmd "rm" { flag "--all" global="true"; }"#,
            "rm",
            json!({}),
        ),
        "Usage's own reader does not accept this file",
    );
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
    for via_child in [false, true] {
        if cfg!(windows) && via_child {
            continue;
        }
        for (context, mark) in [
            (false, None),
            (true, None),
            (true, Some("0")),
            (true, Some("8")),
            (true, Some("nonnumeric")),
        ] {
            let mut vars = all.clone();
            if let Some(value) = mark {
                vars["OB_PROGRAM_DEPTH"] = json!(value);
            }
            desk.write("all.json", &json!({"environment": vars}).to_string());
            let _ = fs::remove_file(desk.path("starts"));
            let again = ["invoke", "notes.obi.json", "addNote", "--input", NOTE];
            let more = if context {
                &["--context", "@all.json"][..]
            } else {
                &[]
            };
            #[cfg(windows)]
            desk.notes_calls_ob(&[&again[..], more].concat());
            #[cfg(unix)]
            {
                let ob = env!("CARGO_BIN_EXE_ob");
                let start = if via_child { "" } else { "exec" };
                desk.script(
                    "notes",
                    &format!(
                        r#"#!/bin/sh
cd '{}' || exit 90
printf '%s\n' "${{OB_PROGRAM_DEPTH-absent}}" >> starts
n=0
while IFS= read -r one; do n=$((n+1)); done < starts
[ "$n" -le 8 ] || exit 91
{start} '{ob}' '{}' 2>> said
result=$?
exit "$result"
"#,
                        desk.path("").display(),
                        [&again[..], more].concat().join("' '")
                    ),
                );
            }
            let ended = desk.run(&again);
            assert_ne!(ended.code, Some(0), "{ended:?}");
            let expected = if context {
                format!("1\n{}", format!("{}\n", mark.unwrap_or("absent")).repeat(7))
            } else {
                "1\n2\n3\n4\n5\n6\n7\n8\n".into()
            };
            assert_eq!(desk.read("starts"), expected, "{ended:?}");
            let refusal = "notes did not start: this call is already inside 8 others, so they may go in a circle";
            assert!(desk.read("said").contains(refusal), "{ended:?}");
            fs::remove_file(desk.path("said")).unwrap();
        }
    }
    // The refusal itself: nothing started, and it says so.
    let _ = fs::remove_file(desk.path("starts"));
    let mut deep = desk.ob(&["invoke", "notes.obi.json", "addNote", "--input", NOTE]);
    let refused = End::of(deep.env("OB_PROGRAM_DEPTH", "8").output().unwrap());
    assert_eq!(refused.code, Some(3), "{refused:?}");
    assert!(refused.err.contains("ERR_REFUSED"), "{refused:?}");
    assert_eq!(desk.starts(), 0);
}

/// Following a redirect does not turn an address into a file.
#[test]
fn an_address_shortcut_still_cannot_authorize_a_program() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let moved = answer(
        format!("302 Found\r\nlocation: {url}?key=private-query"),
        String::new(),
    );
    desk.shortcut("fetched", &moved);
    for given in [&url[..], &moved, "fetched"] {
        for extra in ["--yes", "--no-input", "--preflight"] {
            let end = desk.run(&["invoke", given, "addNote", "--input", NOTE, extra]);
            assert_eq!(end.code, Some(3), "{end:?}");
            assert!(!format!("{end:?}").contains("private-query"));
            assert!(
                end.err.contains("from an address ob starts no program"),
                "{end:?}"
            );
        }
    }
    assert_eq!(desk.starts(), 0);
}

/// An address or a file as the first word of ob starts a program only where `ob invoke`
/// does, and neither asks.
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
    // From a file, and by a shortcut to it, whatever is said too.
    desk.shortcut("mine", "notes.obi.json");
    let call = ["notes.obi.json", "addNote", "--input", NOTE];
    for options in [&[][..], &["--no-input"], &["--yes"]] {
        let before = desk.starts();
        let by_invoke = desk.run(&[&["invoke"], options, &call].concat());
        assert_eq!(by_invoke.code, Some(0), "{by_invoke:?}");
        for word in ["notes.obi.json", "mine"] {
            let command = [word, "add-note", "--input", NOTE];
            assert_eq!(desk.run(&[options, &command].concat()), by_invoke);
        }
        assert_eq!(desk.starts(), before + 3, "{options:?}");
    }
    let by_invoke = desk.terminal(&[&["invoke"], &call[..]].concat(), &[]);
    let command = ["mine", "add-note", "--input", NOTE];
    assert_eq!(desk.terminal(&command, &[]), by_invoke);
    assert_eq!((by_invoke.code, desk.starts()), (Some(0), 11));
}

/// The generated OBI is an ordinary file that reports invalid input too.
#[test]
fn an_exported_interface_answers_about_a_document() {
    let desk = Desk::new();
    let description = desk.run(&["describe"]);
    assert_eq!(description.code, Some(0), "{description:?}");
    desk.write("commands.json", &description.out);
    let path = Path::new(env!("CARGO_BIN_EXE_ob")).parent().unwrap();
    for (operations, conclusion) in [(json!({}), "conformant"), (json!([]), "non-conformant")] {
        let document = json!({"openbindings": "0.2.0", "operations": operations});
        let input = json!({"document": document.to_string()}).to_string();
        let mut call = desk.ob(&[
            "invoke",
            "commands.json",
            "checkDocument",
            "--input",
            &input,
        ]);
        let answered = End::of(call.env("PATH", path).output().unwrap());
        assert_eq!(answered.code, Some(0), "{answered:?}");
        let answer: Value = serde_json::from_str(&answered.out).unwrap();
        assert_eq!(answer["documents"][0]["conclusion"], conclusion, "{answer}");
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
        json!({"kind": "local.usage-7.7.r2", "data": {"document": elsewhere}});
    document["bindings"]["find.other"] =
        json!({"operation": "find", "source": "other", "data": {"command": "wait"}});
    desk.write("notes.obi.json", &document.to_string());
    desk.shortcut("mine", "notes.obi.json");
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
    // support any kind, and so may one that ob cannot read.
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

    // The call is made all the same, with its input. Only it knows its context.
    let file = desk.path("notes.obi.json");
    desk.write("context", &json!({"program": file}).to_string());
    let call = ["--context", "@context", "mine", "find", "--input", "{}"];
    let end = desk.run(&call);
    assert_eq!(end.code, Some(3), "{end:?}");
    assert!(end.err.contains("elsewhere did not start: "), "{end:?}");
    assert_eq!(desk.starts(), 0);

    // A file that stored context may name is not called missing.
    let stored = desk.run(&["context", "set", "notes.obi.json", "other", "@context"]);
    assert_eq!(stored.code, Some(0), "{stored:?}");
    assert_eq!(parts().0, ["add-note", "find", "wait"]);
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

/// An interface with one operation whose service needs a key.
fn kettle() -> Value {
    let api = json!({
        "openapi": "3.1.0", "info": {"title": "Kettle", "version": "1"},
        "servers": [{"url": "http://127.0.0.1:9"}],
        "components": {"securitySchemes": {"key": {"type": "apiKey", "in": "header", "name": "X-Key"}}},
        "paths": {"/warm": {"get": {
            "security": [{"key": []}], "responses": {"204": {"description": "Done"}}
        }}}
    });
    json!({
        "openbindings": "0.2.0", "name": "Kettle", "operations": {"warm": {}},
        "sources": {"api": {"kind": openbindings_openapi::KIND_31, "data": {"document": api}}},
        "bindings": {"warm.http": {
            "operation": "warm", "source": "api", "data": {"path": "/warm", "method": "get"}
        }}
    })
}

/// A different private port is outside the authority of the interface.
#[test]
fn a_shortcut_to_a_remote_document_does_not_prompt_for_a_different_private_port() {
    let desk = Desk::new();
    let url = serve(kettle().to_string());
    desk.shortcut("kettle", &url);
    let end = desk.terminal(&["kettle", "warm"], &[]);
    assert!(end.err.contains("This request was not sent"), "{end:?}");
    assert!(!end.err.contains("not echoed"), "{end:?}");
}

/// Whoever gives a key by a shortcut is told what the shortcut stands for, as help tells
/// them, and never what the address keeps secret.
#[test]
fn a_question_for_a_key_says_what_a_shortcut_stands_for() {
    let desk = Desk::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut document = kettle();
    document["sources"]["api"]["data"]["document"]["servers"][0]["url"] =
        json!(format!("http://{}", listener.local_addr().unwrap()));
    let url = answer_at(
        listener,
        "200 OK\r\ncontent-type: application/json".into(),
        document.to_string(),
    );
    let given = format!("{url}?token=SECRET");
    desk.shortcut("kettle", &given);
    let told = format!("kettle stands for {url}\n");

    let typed = desk.terminal(
        &["kettle", "warm"],
        &[("not echoed):", "k-1"), ("[Y/n] ", "n")],
    );
    let stored = desk.terminal(
        &["context", "set", "kettle", "api", "-"],
        &[("<paste until EOF>", "{}")],
    );
    for end in [&typed, &stored] {
        assert_eq!(end.err.matches(&told).count(), 1, "{end:?}");
    }
    // What is typed there is not shown.
    assert!(!typed.err.contains("k-1"), "{typed:?}");
    let question = typed.err.find("not echoed):").unwrap();
    assert!(typed.err.find(&told).unwrap() < question, "{typed:?}");
    // Whoever types the address itself has it before their eyes.
    let whole = desk.terminal(
        &["invoke", &url, "warm"],
        &[("not echoed):", "k-1"), ("[Y/n] ", "n")],
    );
    assert!(!whole.err.contains("stands for"), "{whole:?}");

    let lines = desk.run(&["kettle", "warm"]);
    assert_eq!(lines.code, Some(3), "{lines:?}");
    let list = desk.run(&["kettle", "--help"]);
    let help = desk.run(&["kettle", "warm", "--help"]);
    assert_eq!(list.out.matches(&url).count(), 1, "{list:?}");
    let report = desk.run(&["-F", "json", "kettle", "warm"]);
    for end in [&typed, &stored, &lines, &list, &help, &report] {
        let all = format!("{}{}", end.out, end.err);
        assert!(!all.contains("SECRET"), "{all}");
    }
}

/// Once is enough where the line of a command that changes the file says it, and a no to
/// another question does not use it up.
#[test]
fn what_a_shortcut_stands_for_is_said_once() {
    let desk = Desk::new();
    desk.write("old.json", &kettle().to_string());
    let key = json!({"credentials": {"http://127.0.0.1:9": {"key": "k-0"}}});
    desk.write("key.json", &key.to_string());
    let stored = desk.run(&["context", "set", "old.json", "api", "@key.json"]);
    assert_eq!(stored.code, Some(0), "{stored:?}");
    fs::remove_file(desk.path("old.json")).unwrap();
    desk.write("new.json", &kettle().to_string());
    desk.shortcut("kettle", "new.json");
    let told = format!("kettle stands for {}\n", desk.path("new.json").display());

    let pulled = desk.terminal(
        &["source", "pull", "kettle", "--context", "-"],
        &[("<paste until EOF>", "{}")],
    );
    assert_eq!(pulled.code, Some(0), "{pulled:?}");
    assert_eq!(pulled.err.matches(&told).count(), 1, "{pulled:?}");

    let called = desk.terminal(
        &["kettle", "warm"],
        &[("[y/N] ", "n"), ("not echoed):", "k-1"), ("[Y/n] ", "n")],
    );
    let (_, after) = called.err.split_once("[y/N] ").unwrap();
    let (before_the_key, _) = after.split_once("not echoed):").unwrap();
    assert!(before_the_key.contains(&told), "{called:?}");
    assert_eq!(called.err.matches(&told).count(), 1, "{called:?}");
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
    let both = |has: &str, about: &str| {
        let what =
            format!("mine.json {has} 2 bindings of {about} that run programs on this computer");
        brought(&what, "them")
    };
    desk.write("mine.json", EMPTY);
    let merge = ["merge", "mine.json", &*url];
    let tried = done(&[&merge[..], &["--dry-run"]].concat());
    assert!(tried.err.contains(&both("would have", &url)), "{tried:?}");
    assert_eq!(desk.read("mine.json"), EMPTY);
    let merged = done(&merge);
    assert!(merged.err.contains(&both("now has", &url)), "{merged:?}");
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
    // Choosing a side does not make a binding of another program one of an
    // existing operation.
    let one = desk.read("mine.json");
    let mut other = mine.clone();
    let usage = other["sources"]["cli"]["data"]["document"]
        .as_str()
        .unwrap();
    other["sources"]["cli"]["data"]["document"] =
        json!(usage.replace("bin \"notes\"", "bin \"other\""));
    assert_ne!(other, mine);
    desk.write("mine.json", &other.to_string());
    let original = desk.read("mine.json");
    let refused = desk.run(&[&merge[..], &["--theirs", "-F", "json"]].concat());
    assert_eq!(refused.code, Some(3), "{refused:?}");
    assert!(
        refused
            .err
            .contains("--theirs --attach addNote.notes --attach wait.notes takes it"),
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

    // A newer version of a binding of the same program needs only the side.
    desk.write("mine.json", &one);
    let theirs = done(&[&merge[..], &["--theirs", "-F", "json"]].concat());
    let report: Value = serde_json::from_str(&theirs.out).unwrap();
    assert_eq!(report["applied"], true, "{report}");
    let saved: Value = serde_json::from_str(&desk.read("mine.json")).unwrap();
    assert_eq!(saved, obi());
    assert_eq!(desk.starts(), before + 1);
    let what = format!("mine.json now has 1 binding of {url} that runs a program on this computer");
    assert!(theirs.err.contains(&brought(&what, "it")), "{theirs:?}");
    assert_eq!(
        report["warnings"][0]["message"],
        format!("{what}: \"notes\""),
        "{report}"
    );

    // What the person chose by its content, and what runs nothing here.
    let mut web = obi();
    web["sources"]["cli"] =
        json!({"kind": "local.openapi-3.1.r4", "data": {"location": "https://a.test/api.json"}});
    let web = serve(web.to_string());
    for from in ["notes.obi.json", &web] {
        desk.write("mine.json", EMPTY);
        let merged = done(&["merge", "mine.json", from]);
        assert!(merged.err.contains("addNote"), "{merged:?}");
        assert!(!merged.err.contains("on this computer"), "{merged:?}");
    }
    desk.write("mine.json", EMPTY);
    let without = done(&["merge", "mine.json", &url, "--no-bindings"]);
    assert!(!without.err.contains("on this computer"), "{without:?}");
}

/// A source is copied from a file of the person's own, so nothing is said of its program.
#[test]
fn a_copied_source_takes_the_place_of_the_one_that_was_there() {
    let desk = Desk::new();
    let mut mine = obi();
    let other = USAGE.replace("bin \"notes\"", "bin \"other\"");
    mine["sources"]["cli"]["data"]["document"] = json!(other);
    desk.write("mine.json", &mine.to_string());
    let from = "notes.obi.json#/sources/cli";
    let add = ["source", "add", "mine.json", "cli", "--from", from];
    let added = desk.run(&[&add[..], &["--replace"]].concat());
    assert_eq!(added.code, Some(0), "{added:?}");
    assert!(desk.read("mine.json").contains("bin \\\"notes\\\""));
    assert!(!added.err.contains("on this computer"), "{added:?}");
    // No binding uses a source that is new.
    desk.write("mine.json", EMPTY);
    let added = desk.run(&add);
    assert_eq!(added.code, Some(0), "{added:?}");
    assert!(!added.err.contains("on this computer"), "{added:?}");
    // This kind has no pull to go on with.
    assert!(!added.err.contains("ob source pull"), "{added:?}");
}

/// The person's own shell writes the file, as with curl, or `ob get` does for them.
#[test]
fn a_fetched_obi_that_a_person_saved_is_their_own() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let shown = desk.run(&["show", &url, "-F", "json"]);
    assert_eq!(shown.code, Some(0), "{shown:?}");
    desk.write("saved.json", &shown.out);
    let got = desk.run(&["get", &url, "got.json"]);
    assert_eq!(got.code, Some(0), "{got:?}");
    assert_eq!(desk.starts(), 0);
    for (n, file) in ["saved.json", "got.json"].into_iter().enumerate() {
        let call = ["invoke", file, "addNote", "--input", NOTE];
        (desk.run(&call)).is(0, "\"added\"\n", "using binding addNote.notes\n");
        assert_eq!(desk.starts(), n + 1);
    }
}

/// Human-readable truncation must leave the complete preflight available.
#[test]
fn a_preflight_keeps_the_whole_script_and_does_not_run_it() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let bought = desk.saved(&url);
    let long = format!("{}; extra", "x".repeat(300));
    let many = "true\n".repeat(11);
    let note = json!({"title":long,"body":many}).to_string();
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
    assert_eq!(desk.starts(), 0);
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
    let saved = desk.saved(&secret);
    let bought = ["invoke", &saved, "addNote", "--input", NOTE];
    let allowed = [&bought[..], &["--yes"]].concat();
    for (args, code) in [
        (&call[..], 3),
        (&yes, 3),
        (&preflight, 3),
        (&frames, 3),
        (&bought, 0),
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
    let answer = desk.terminal(&bought, &[]);
    assert_eq!(answer.code, Some(0));
    assert!(!format!("{answer:?}").contains("private-query"));
    desk.write("fails", "");
    let failed = desk.run(&allowed);
    assert_eq!(failed.code, Some(1));
    assert!(!failed.err.contains("private-query"), "{}", failed.err);
}

#[test]
fn preflight_shows_the_program_and_never_asks_or_runs() {
    let desk = Desk::new();
    let run = json!({
        "delivery": "process",
        "deliveryReason": "it is another program than this ob",
        "file": desk.tool("notes"),
        "words": ["add", "--tag", "home", "--tag", "two words", "--", "-buy milk"],
        "folder": desk.folder(),
        "environment": null,
        "stdin": "2 litres",
    });
    let call = [
        "invoke",
        "notes.obi.json",
        "addNote",
        "--preflight",
        "--input",
    ];
    let shows = |note: &str| {
        let call = [&call[..], &[note]].concat();
        for end in [desk.run(&call), desk.terminal(&call, &[])] {
            assert_eq!((end.code, &*end.err), (Some(0), ""));
        }
        serde_json::from_str::<Value>(&desk.run(&call).out).unwrap()
    };
    let expected =
        json!({"binding": "addNote.notes", "source": "cli", "challenge": null, "run": run});
    assert_eq!(shows(NOTE), expected);
    // However long the words and the input are, all of them are there.
    let (long, many) = ("x".repeat(5000), "true\n".repeat(200));
    let shown = shows(&json!({"title": long, "body": many}).to_string());
    assert_eq!(shown["run"]["words"], json!(["add", long]));
    assert_eq!(shown["run"]["stdin"], json!(many));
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
            "args.title must be text, and it is a number",
        ),
        (
            &[r#"{"title":"a"}"#, r#"{"title":"a"}"#],
            "args.title takes one argument, and two were supplied",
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
    desk.shortcut("mine", "notes.obi.json");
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
    desk.shortcut("other", "other.obi.json");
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
    json!({"kind": "local.usage-7.7.r2", "data": {"document": file}})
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
    desk.shortcut("crowd", "mine.json");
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
fn retired_expressions_are_declined_before_any_launch() {
    let desk = Desk::new();
    for (field, program) in [
        ("output", "$number($)"),
        ("input", "{'args': {'title': $number(title)}}"),
        ("failure", "$status"),
    ] {
        let mut document = obi();
        document["bindings"]["addNote.notes"]["data"][field] = json!(program);
        desk.write("notes.obi.json", &document.to_string());
        let end = desk.run(&["invoke", "notes.obi.json", "addNote", "--input", NOTE]);
        assert_eq!(end.code, Some(2), "{end:?}");
        assert!(end.out.is_empty());
        assert!(
            end.err.contains("Embedded programs are retired")
                && end.err.contains(&format!("/{field}")),
            "{end:?}"
        );
        assert_eq!(desk.starts(), 0);
    }
    // The tool answers with plain text. Asking for JSON fails after exactly one launch.
    let mut doc = obi();
    doc["bindings"]["addNote.notes"]["data"]["stdoutFraming"] = json!("json");
    desk.write("notes.obi.json", &doc.to_string());
    let end = desk.run(&[
        "invoke",
        "notes.obi.json",
        "addNote",
        "--input",
        NOTE,
        "--frames",
    ]);
    assert_eq!(end.code, Some(1), "{end:?}");
    assert!(end.err.contains("may have taken effect"), "{end:?}");
    let frames: Vec<Value> = end
        .out
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let (last, before) = frames.split_last().expect("a terminal frame");
    assert!(
        before.iter().all(|f| f["kind"] == "input_closed"),
        "{frames:?}"
    );
    assert_eq!(last["kind"], "error");
    assert_eq!(last["error"]["code"], "openbindings.usage.output");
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

/// Windows ends ob then, and ob has no part in it. Its program ends with it.
#[cfg(windows)]
#[test]
fn ctrl_break_ends_ob_without_a_word_on_the_call() {
    let desk = Desk::new();
    let mut ob = desk.ob_with_ctrl_c(&["invoke", "notes.obi.json", "wait"]);
    let ob = ob
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    until("the tool starts", || desk.path("ready").exists());
    desk.write("ctrl-c-break", "");
    let end = End::of(ob.wait_with_output().unwrap());
    // STATUS_CONTROL_C_EXIT.
    let code = 0xC000_013A_u32.cast_signed();
    assert_eq!((end.code, &*end.out), (Some(code), ""), "{end:?}");
    for word in ["cancelled", "taken effect", "error: "] {
        assert!(!end.err.contains(word), "{end:?}");
    }
    assert_notes_stopped(&desk);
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
    let end = desk.run(&["kind", "local.usage-7.7.r2"]);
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
    // Validation can locate a more specific invalid member than invocation does.
    let command =
        "command must be one or more command names, in a list or with single spaces between them";
    let failure = "failure must be a list of positive exit codes";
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
            "output must be a receipt or a single JSON Pointer on decoded stdout",
            "notValid",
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
            match (member, says) {
                ("failure", _) => check.out.contains(&format!("0 is less than 1 (at {at}/0)")),
                ("input", _) if says.ends_with("input.tags") => check
                    .out
                    .contains(&format!("member \"tags\" is not allowed (at {at}/tags)")),
                ("input", _) if says.ends_with("input.flag") => check.out.contains(&format!(
                    "member \"flag\" is not allowed; did you mean flags? (at {at}/flag)"
                )),
                _ => check.out.contains(&format!("{says} (at {at})")),
            },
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
    let (check, call, _, _) = try_out(&limit);
    assert_eq!(check.code, Some(1));
    assert!(
        check.out.contains("Embedded programs are retired"),
        "{check:?}"
    );
    assert!(
        call.err.contains("Embedded programs are retired"),
        "{call:?}"
    );
    let unsupported: [&dyn Fn(&mut Value); 2] = [&star, &include];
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
    const KIND: &str = "local.usage-7.7.r2";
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
    let why = "local.usage-7.7.r2 cannot take none.kdl: this file does not name its program: bin is missing; nothing was written";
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
    let why = "local.usage-7.7.r2 cannot take colon.kdl: ";
    refused("colon.kdl", &["--replace", "--kind", KIND], 2, &[why]);
    let api = "local.openapi-3.1.r4";
    let why = "other.kdl is not a description that local.openapi-3.1.r4 reads; nothing was written";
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
            "which local.openapi-3.1.r4 does not read, and source cli keeps its kind",
            "then give --kind local.usage-7.7.r2 to change its kind deliberately",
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
    assert_eq!(mine["sources"], json!({"cli":document["sources"]["cli"]}));
    assert_eq!(
        document["sources"]["graphs"]["kind"],
        "local.operation-graph.r1"
    );
    assert_eq!(
        document["sources"]["expressions"]["kind"],
        "local.jsonata.r2"
    );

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
            "writeNote",
            json!({"title": "Oil the hinge", "tags": ["home"]})
        ),
        json!(["add", "--tag", "home", "Oil the hinge"])
    );
    assert_eq!(
        words("findNotes", json!({"word": "gate"})),
        json!(["find", "--limit", "20", "--format", "json", "gate"])
    );
    assert_eq!(words("listNotes", json!({})), json!(["export"]));
    let pre = desk.run(&[
        "invoke",
        "notes.obi.json",
        "addNote",
        "--input",
        r#"{"title":"Oil the hinge","tags":["home"]}"#,
        "--preflight",
    ]);
    assert_eq!(pre.code, Some(0), "{pre:?}");
    let plan: Value = serde_json::from_str(&pre.out).unwrap();
    assert_eq!(plan["programs"][0]["stdin"], json!({"member":"body"}));
    assert_eq!(plan["programs"].as_array().unwrap().len(), 1);
    assert_eq!(plan["programs"][0]["operation"], "writeNote");
    assert_eq!(
        plan["programs"][0]["words"],
        json!(["add",{"flag":"tag","member":"tags"},{"member":"title"}])
    );
    assert!(!desk.path("notes.json").exists());
    // Repeat with the recording command to count process starts separately.
    let recorded = Desk::new();
    recorded.write("notes.obi.json", &example("notes.obi.json"));
    for op in ["writeNote", "addNote"] {
        let preview = recorded.run(&[
            "invoke",
            "notes.obi.json",
            op,
            "--input",
            r#"{"title":"Oil the hinge","tags":["home"]}"#,
            "--preflight",
        ]);
        assert_eq!(preview.code, Some(0), "{preview:?}");
        assert_eq!(recorded.starts(), 0);
    }
    let add = recorded.run(&[
        "invoke",
        "notes.obi.json",
        "addNote",
        "--input",
        r#"{"title":"Oil the hinge","tags":["home"]}"#,
    ]);
    assert_eq!(
        (add.code, add.out.as_str()),
        (Some(0), "\"added\"\n"),
        "{add:?}"
    );
    assert_eq!(recorded.starts(), 1);
    assert_eq!(
        recorded.read("words").lines().collect::<Vec<_>>(),
        ["add", "--tag", "home", "Oil the hinge"]
    );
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
  counts)
    i=0
    while [ $i -lt 300 ]; do i=$((i+1)); printf '"%4096s"\n' $i; done
    echo "feed: no more" >&2
    exit 4 ;;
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
        "operations": {"follow": {}, "pick": {}, "keep":{}},
        "sources": {"flow":{"kind":"local.operation-graph.r1"},"calc":{"kind":"local.jsonata.r2"},"cli": {"kind": "local.usage-7.7.r2", "data": {"document": usage}}},
        "bindings": {
            "follow.feed": {"operation": "follow", "source": "cli", "data": {"command": "follow"}},
            "pick.feed": {
                "operation": "pick",
                "source": "flow",
                "data": {"nodes":{"source":{"operation":"follow"},"keep":{"operation":"keep","inputValueDistribution":"independent"}},
                  "edges":[["$input","source"],["source","keep"],["keep","$output"]]}
            },
            "keep.j":{"operation":"keep","source":"calc","data":"type = 'result' ? $"}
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
    desk.shortcut("news", "feed.obi.json");
    let page = desk.run(&["news", "--help"]).out;
    let (_, commands) = page.split_once("\nCommands:\n").unwrap();
    let (can, cannot) = commands.split_once("\nCommands ob cannot call:\n").unwrap();
    assert!(can.contains("  follow") && can.contains("  pick"), "{page}");
    let why = "failure must be a native declaration. Embedded programs are retired";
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
        let mut ob = desk
            .ob_with_ctrl_c(&[&["invoke", "feed.obi.json", "pick", "-F", "json"], rest].concat());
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
        let report: Value = serde_json::from_str(end.err.lines().last().unwrap()).unwrap();
        assert_eq!(report["code"], "ERR_CANCELLED", "{report}");
        assert_eq!(report["graph"]["cause"], "cancelled", "{report}");
        let calls = &report["graph"]["calls"];
        assert_eq!(calls["source"]["mayHaveActed"], 1);
        assert!(
            calls["keep"]["completed"].as_u64().is_some_and(|n| n > 0),
            "{report}"
        );
        if code == 1 {
            assert_eq!(report["diagnostic"]["limit"], "caller-deadline", "{report}");
            assert_eq!(report["diagnostic"]["limitSeconds"].as_f64(), Some(2.0));
        } else {
            assert!(report["diagnostic"].get("limit").is_none(), "{report}");
        }
        assert_eq!(desk.starts(), 1);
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
fn a_tool_read_by_line_only_starts_from_a_saved_file() {
    let desk = feed("waits");
    desk.write("go", "");
    desk.write("end", "0");
    let url = serve(desk.read("feed.obi.json"));
    for arg in ["--yes", "--no-input"] {
        let end = desk.run(&["invoke", &url, "follow", arg]);
        assert_eq!(end.code, Some(3), "{end:?}");
        assert_eq!(desk.starts(), 0);
    }
    let saved = desk.saved(&url);
    let call = ["invoke", &saved, "follow"];
    let lines = "{\"n\":1}\n{\"n\":2}\n";
    desk.terminal(&call, &[])
        .is(0, lines, "using binding follow.feed\n");
    assert_eq!(desk.starts(), 1);
    desk.run(&call).is(0, lines, "using binding follow.feed\n");
    assert_eq!(desk.starts(), 2);
}

/// It would write 80 MB. ob holds next to nothing of it, and so the tool waits.
#[test]
fn a_slow_reader_makes_the_tool_wait_and_one_that_leaves_ends_it() {
    let desk = feed("floods");
    let (mut ob, out, line) = first(desk.ob(&FOLLOW));
    assert_eq!(line, "{\"n\":1}\n");
    // The pipes hold 64 KB each.
    let before = waits_for_a_reader(&desk);
    assert!(before < 500, "{before} lines of 4 KB");

    drop(out);
    until("ob ends", || ob.try_wait().unwrap().is_some());
    assert_feed_gone(&desk);
    assert!(floods(&desk) < 20_000);
}
/// The lines that the flood has written so far.
fn floods(desk: &Desk) -> usize {
    desk.read("count").trim().parse().unwrap_or(0)
}
/// The same, once it writes no more because nobody reads.
fn waits_for_a_reader(desk: &Desk) -> usize {
    let mut before = floods(desk);
    until("the tool waits", || {
        thread::sleep(Duration::from_millis(700));
        let now = floods(desk);
        let same = now == before && now > 0;
        before = now;
        same
    });
    before
}
fn ends(ob: &mut Child) {
    let end = Instant::now() + Duration::from_secs(12);
    while ob.try_wait().unwrap().is_none() {
        if Instant::now() > end {
            ob.kill().unwrap();
            panic!("ob goes on");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// A write to a full pipe waits. The deadline and Ctrl-C end the call all the same, and ob
/// too, also where standard error is the same pipe.
#[test]
fn an_end_does_not_wait_for_a_reader_that_never_reads() {
    for (rest, code) in [(&["--timeout", "4s"][..], 1), (&[], 130)] {
        for shared in [false, true] {
            let desk = feed("floods");
            let (_unread, output) = std::io::pipe().unwrap();
            let mut ob = desk.ob_with_ctrl_c(&[&FOLLOW[..], rest].concat());
            ob.stderr(match shared {
                true => Stdio::from(output.try_clone().unwrap()),
                false => Stdio::piped(),
            });
            let mut ob = ob.stdout(output).spawn().unwrap();
            waits_for_a_reader(&desk);
            if rest.is_empty() {
                press_ctrl_c(&desk.path(""), ob.id());
            }
            ends(&mut ob);
            let end = End::of(ob.wait_with_output().unwrap());
            assert_eq!(end.code, Some(code), "{end:?}");
            if !shared {
                assert!(end.err.contains("(ERR_CANCELLED)"), "{end:?}");
                assert!(end.err.contains("so it is incomplete"), "{end:?}");
            }
            assert_feed_gone(&desk);
        }
    }
}

/// It gets everything, in the order in which ob said it.
#[test]
fn a_reader_that_comes_late_misses_nothing() {
    let desk = feed("counts");
    let (mut late, output) = std::io::pipe().unwrap();
    let mut ob = desk.ob(&FOLLOW);
    ob.stderr(output.try_clone().unwrap()).stdout(output);
    let mut running = ob.spawn().unwrap();
    // It holds the other end of the pipe.
    drop(ob);
    thread::sleep(Duration::from_secs(2));
    let mut all = String::new();
    late.read_to_string(&mut all).unwrap();
    assert_eq!(running.wait().unwrap().code(), Some(1));
    let mut lines = all.lines();
    assert_eq!(lines.next(), Some("using binding follow.feed"));
    assert_eq!(lines.next(), Some("{\"n\":1}"));
    for n in 1..=300 {
        assert_eq!(lines.next(), Some(&*format!("\"{n:4096}\"")));
    }
    let last = lines.next().unwrap_or_default();
    assert_eq!(
        last,
        "error: follow.feed did not complete; the call may have taken effect: feed follow ended with exit status 4: the feed is gone (openbindings.usage.status)"
    );
}

/// A pipe that takes no more, and its other end, which nobody reads.
#[cfg(unix)]
fn full_pipe() -> (std::io::PipeReader, std::io::PipeWriter) {
    use std::os::fd::AsRawFd;
    let (unread, full) = std::io::pipe().unwrap();
    let flags = |flags: libc::c_int| {
        // SAFETY: the descriptor is open.
        let set = unsafe { libc::fcntl(full.as_raw_fd(), libc::F_SETFL, flags) };
        assert_eq!(set, 0);
    };
    flags(libc::O_NONBLOCK);
    while (&full).write(&[b' '; 512]).is_ok() {}
    while (&full).write(b" ").is_ok() {}
    flags(0);
    (unread, full)
}

/// Nor does what ob says on standard error hold up the call, or the end of ob after it.
#[cfg(unix)]
#[test]
fn a_full_standard_error_leaves_ctrl_c_as_it_is() {
    use std::os::unix::process::ExitStatusExt;
    let desk = feed("rests");
    // The second one has nothing to call. Its error comes after the call.
    for (operation, ends_by) in [("follow", Err(130)), ("nothing", Ok(libc::SIGINT))] {
        let (_unread, full) = full_pipe();
        let mut ob = desk.ob(&["invoke", "feed.obi.json", operation]);
        let mut ob = ob.stdout(Stdio::null()).stderr(full).spawn().unwrap();
        // After a second ob waits for nothing but that.
        thread::sleep(Duration::from_secs(3));
        assert!(ob.try_wait().unwrap().is_none());
        press_ctrl_c(&desk.path(""), ob.id());
        ends(&mut ob);
        let status = ob.wait().unwrap();
        assert_eq!(
            status.signal().ok_or(status.code().unwrap_or(0)),
            ends_by,
            "{status:?}"
        );
    }
}

/// A script sends SIGTERM only once. It counts also just after the call, while ob waits for
/// somebody to read what it said.
#[cfg(unix)]
#[test]
fn one_signal_just_after_the_call_ends_ob() {
    use std::os::unix::process::ExitStatusExt;
    let desk = feed("waits");
    desk.write("end", "4");
    let (_unread, full) = full_pipe();
    // It gives no output, so only the error at its end waits.
    let mut ob = desk.ob(&["invoke", "feed.obi.json", "pick"]);
    let mut ob = ob.stdout(Stdio::null()).stderr(full).spawn().unwrap();
    let starts = || fs::read(desk.path("starts")).is_ok_and(|id| !id.is_empty());
    until("the feed starts", starts);
    desk.write("go", "");
    assert_feed_gone(&desk);
    // The call is over by now, and the first second of waiting is not.
    thread::sleep(Duration::from_millis(300));
    assert!(ob.try_wait().unwrap().is_none());
    assert!(programs::send("TERM", &ob.id().to_string()));
    ends(&mut ob);
    // On a busy computer it can still have ended the call itself.
    let status = ob.wait().unwrap();
    let by_term = status.signal() == Some(libc::SIGTERM) || status.code() == Some(143);
    assert!(by_term, "{status:?}");
}

/// A tool with one operation that needs a value of each sort, and a shortcut to
/// its file. The tool gets the whole input as JSON.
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
            "stdinFraming":"json","input":{"args":{"title":"title"},"stdin":{"whole":true}}
        }},
        "look.notes": {"operation": "look", "source": "cli", "data": {"command": "wait"}}
    });
    desk.write("notes.obi.json", &obi.to_string());
    desk.shortcut("notes", "notes.obi.json");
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
    let start = "ob notes add-note lacks --title, --key, --tags, --urgent, --level and --payload.state.\n  --title <text>  What to \\u001b[2Jdo (required)\n  --title: 404\n";
    assert!(added.err.starts_with(start), "{}", added.err);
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
        let start = format!("ob notes {name} lacks --level.\n");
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

/// The answer belongs to the version that asked for it.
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
    obi["operations"]["addNote"]["input"]["properties"]["title"]["description"] =
        json!("The second");
    desk.write("second.json", &obi.to_string());
    let replace = json!([
        python(),
        "-c",
        "import os; os.replace('second.json','notes.obi.json')"
    ]);
    let steps = json!([["The first (required)\r\n  --title: ",{"run":replace,"reply":"old"}]]);
    let first = desk.steps(5000, &ADD, &steps);
    assert_eq!(first.code, Some(0), "{first:?}");
    assert_eq!(desk.read("input"), r#"{"title":"old"}"#);
    assert_eq!(desk.starts(), 1);
    let second = desk.terminal(&ADD, &[("The second (required)\r\n  --title: ", "new")]);
    assert_eq!(second.code, Some(0), "{second:?}");
    assert_eq!(desk.read("input"), r#"{"title":"new"}"#);
    assert_eq!(desk.starts(), 2);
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

#[test]
fn streaming_circles_keep_the_supplied_environment() {
    for supplied in [None, Some("0"), Some("8"), Some("nonnumeric")] {
        let desk = feed("calls");
        let ob = env!("CARGO_BIN_EXE_ob");
        let mut variables = json!({});
        if let Some(mark) = supplied {
            variables["OB_PROGRAM_DEPTH"] = json!(mark);
        }
        desk.write(
            "exact.json",
            &json!({"program":desk.tool("feed"), "environment":variables}).to_string(),
        );
        #[cfg(windows)]
        desk.write(
            "feed.calls",
            &[&[ob], &FOLLOW[..], &["--context", "@exact.json"][..]]
                .concat()
                .join("\n"),
        );
        #[cfg(unix)]
        desk.script(
            "feed",
            &format!(
                r#"#!/bin/sh
cd '{}' || exit 90
printf '%s\n' "${{OB_PROGRAM_DEPTH-absent}}" >> depths
echo start >> starts
n=0
while IFS= read -r one; do n=$((n+1)); done < starts
[ "$n" -le 8 ] || exit 91
echo '{{"n":1}}'
export OB_CONFIG_DIR='{}/config'
'{ob}' invoke feed.obi.json follow --context @exact.json 2>> said
exit "$?"
"#,
                desk.folder(),
                desk.folder()
            ),
        );
        let ended = desk.run(&[&FOLLOW[..], &["--context", "@exact.json"]].concat());
        assert_eq!(ended.code, Some(1), "{ended:?}");
        assert_eq!(desk.starts(), 8, "{ended:?}");
        assert_eq!(
            desk.read("depths"),
            format!("{}\n", supplied.unwrap_or("absent")).repeat(8)
        );
        assert!(
            desk.read("said").contains("already inside 8 others"),
            "{ended:?}"
        );
    }
}
