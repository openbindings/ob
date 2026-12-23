//! `ob invoke` and `ob validate` with a tool that a Usage file describes. The
//! tool is a script that records each start beside itself.
#![cfg(unix)]
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output, Stdio},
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
        self.dir.path().canonicalize().unwrap().join(name)
    }
    fn write(&self, name: &str, text: &str) {
        fs::write(self.path(name), text).unwrap();
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_default()
    }
    fn install(&self, name: &str) {
        self.write(name, TOOL);
        fs::set_permissions(self.path(name), PermissionsExt::from_mode(0o755)).unwrap();
    }
    fn starts(&self) -> usize {
        self.read("starts").lines().count()
    }
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        let path = format!("{}:/usr/bin:/bin", self.path("").display());
        command
            .env("PATH", path)
            .env("OB_CONFIG_DIR", self.path("config"))
            .current_dir(self.path(""));
        command
    }
    fn ob(&self, args: &[&str]) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_ob"));
        command.args(args).stdin(Stdio::null());
        command
    }
    fn run(&self, args: &[&str]) -> End {
        End::of(self.ob(args).output().unwrap())
    }
    /// Run ob at a terminal, giving each answer after its prompt.
    fn terminal(&self, args: &[&str], answers: &[(&str, &str)]) -> End {
        let driver = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/service_terminal.py"
        );
        // The driver's own Python may be outside the tool's path.
        let python = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|folder| folder.join("python3"))
            .find(|file| file.exists())
            .unwrap();
        let mut command = self.command(python.to_str().unwrap());
        command
            .arg(driver)
            .arg(env!("CARGO_BIN_EXE_ob"))
            .args(args)
            .env("OB_SERVICE_TTY_STEPS", json!(answers).to_string());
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
    let path = format!("{}:/usr/bin:/bin", desk.path("").display());
    let all = json!({"environment": {"PATH": path, "OB_CONFIG_DIR": desk.path("config")}});
    desk.write("all.json", &all.to_string());
    for context in ["", " --context @all.json"] {
        let _ = fs::remove_file(desk.path("starts"));
        let again = format!(
            "#!/bin/sh\ncd '{}'\necho $OB_PROGRAM_DEPTH >> starts\nexec '{}' invoke notes.obi.json addNote --input '{NOTE}'{context} 2>> said\n",
            desk.path("").display(),
            env!("CARGO_BIN_EXE_ob"),
        );
        desk.write("notes", &again);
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
    for (name, from) in [
        ("again", "app:fetched"),
        ("mine", "notes.obi.json"),
        ("called", "notes.obi.json"),
    ] {
        let done = desk.run(&["runtime", "register", name, from]);
        assert_eq!(done.code, Some(0), "{done:?}");
    }
    let moved = answer(
        format!("302 Found\r\nlocation: {url}?key=SECRET"),
        String::new(),
    );
    let done = desk.run(&["runtime", "register", "moved", &moved]);
    assert_eq!(done.code, Some(0), "{done:?}");
    let record = desk.read("config/applications/called.obi");
    let (facts, document) = record.split_once('\n').unwrap();
    let mut facts: Value = serde_json::from_str(facts).unwrap();
    facts["origin"] = json!({"type": "supplied"});
    // Its check has to fit, as if ob had written the record.
    facts.as_object_mut().unwrap().remove("check");
    let line = facts.to_string();
    let check = format!("{:x}", Sha256::digest(&line));
    desk.write(
        "config/applications/called.obi",
        &format!("{{\"check\":\"sha256:{check}\",{}\n{document}", &line[1..]),
    );
    let refused = "error: notes was not allowed to run; nothing was run (ERR_REFUSED)\nhint: --yes allows it, and --preflight shows what would run\n";
    for (name, about) in [
        ("fetched", format!("app:fetched from {url}")),
        ("again", format!("app:again from {url}")),
        ("moved", format!("app:moved from {moved}, served by {url},")),
        ("called", "app:called, which a call registered,".to_owned()),
    ] {
        let app = format!("app:{name}");
        let call = ["invoke", &app, "addNote", "--input", NOTE];
        let shown = format!("{}\n", shown(&desk, &about));
        desk.run(&call).is(3, "", &format!("{shown}{refused}"));
        assert_eq!(desk.starts(), 0, "{name}");
    }
    let by_path = ["fetched", "add-note", "--input", NOTE];
    let shown = format!("{}\n", shown(&desk, &format!("app:fetched from {url}")));
    desk.run(&by_path).is(3, "", &format!("{shown}{refused}"));
    assert_eq!(desk.starts(), 0);
    let yes = [&["--yes"][..], &by_path].concat();
    desk.run(&yes).is(0, "\"added\"\n", &shown);
    assert_eq!(desk.starts(), 1);
    // The person's own file stays theirs.
    let own = ["invoke", "app:mine", "addNote", "--input", NOTE];
    for own in [&own[..], &[&own[..], &["--native-draft"]].concat()] {
        let before = desk.starts();
        let own = desk.run(own);
        own.is(0, "\"added\"\n", "using binding addNote.notes\n");
        assert_eq!(desk.starts(), before + 1);
    }
    let draft = [
        "invoke",
        "app:fetched",
        "addNote",
        "--input",
        NOTE,
        "--native-draft",
    ];
    let before = desk.starts();
    assert_eq!(desk.run(&draft).code, Some(3));
    assert_eq!(desk.starts(), before);
}

/// Nothing that ob does with a fetched application makes its document the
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
        serde_json::from_str::<Value>(&shown).unwrap()["application"].clone()
    };
    let asks = |name: &str| {
        let app = format!("app:{name}");
        let called = desk.run(&["invoke", &app, "addNote", "--input", NOTE]);
        assert_eq!(called.code, Some(3), "{called:?}");
        let asked = format!("app:{name} from {url} runs a program on this computer:");
        assert!(called.err.contains(&asked), "{called:?}");
        assert_eq!(desk.starts(), 0, "{name}");
    };
    done(&["runtime", "register", "fetched", &url]);
    let origin = facts("fetched")["origin"].clone();
    assert_eq!(origin["type"], "url");

    // A copy, a copy of it, and one by the ID that a context list shows.
    let id = facts("fetched")["id"].as_str().unwrap().to_owned();
    let by_id = format!("app:fetched:id:{id}");
    for (name, from) in [
        ("copy", "app:fetched"),
        ("second", "app:copy"),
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
    let record = "config/applications/fetched.obi";
    desk.write("copied.obi", &desk.read(record));
    for file in [record, "copied.obi"] {
        for args in [
            &["runtime", "register", "taken", file][..],
            &["invoke", file, "addNote", "--input", NOTE],
        ] {
            let refused = desk.run(args);
            assert!(!matches!(refused.code, Some(0)), "{args:?}: {refused:?}");
        }
    }
    assert_eq!(desk.starts(), 0);
}

/// The application that comes with ob runs this ob as a program, and what is
/// wrong with a document is its answer.
#[test]
fn the_application_that_comes_with_ob_answers_about_a_document() {
    let desk = Desk::new();
    let restored = desk.run(&["runtime", "restore", "documents"]);
    assert_eq!(restored.code, Some(0), "{restored:?}");
    let programs = PathBuf::from(env!("CARGO_BIN_EXE_ob"));
    let path = format!("{}:/usr/bin:/bin", programs.parent().unwrap().display());
    for (operations, conclusion) in [(json!({}), "conformant"), (json!([]), "non-conformant")] {
        let document = json!({"openbindings": "0.2.0", "operations": operations});
        let input = json!({"document": document.to_string()}).to_string();
        let mut call = desk.ob(&["docs", "validate", "--input", &input]);
        let answered = End::of(call.env("PATH", &path).output().unwrap());
        assert_eq!(answered.code, Some(0), "{answered:?}");
        let answer: Value = serde_json::from_str(&answered.out).unwrap();
        assert_eq!(answer["conclusion"], conclusion, "{answer}");
    }
}

fn shown(desk: &Desk, url: &str) -> String {
    format!(
        "using binding addNote.notes\n{url} runs a program on this computer:\n  {} add --tag home --tag 'two words' -- '-buy milk'\n  in {}\n  with 8 bytes of input",
        desk.path("notes").display(),
        desk.path("").display().to_string().trim_end_matches('/'),
    )
}

#[test]
fn an_obi_from_an_address_shows_the_program_and_asks() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let call = ["invoke", &url, "addNote", "--input", NOTE];
    let shown = shown(&desk, &url);
    // The input is for the person who is asked, not for a log.
    let question = format!("{shown}:\n  | 2 litres\n");
    let shown = format!("{shown}\n");
    let refused = "error: notes was not allowed to run; nothing was run (ERR_REFUSED)\nhint: --yes allows it, and --preflight shows what would run\n";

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

#[test]
fn what_the_question_shows_cannot_change_the_terminal() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let long = "x".repeat(5000);
    let note = json!({"title": format!("\u{1b}[2Jgone\n{long}")}).to_string();
    let end = desk.run(&["invoke", &url, "addNote", "--input", &note]);
    assert_eq!(end.code, Some(3));
    assert!(
        !end.err.contains('\u{1b}') && !end.err.contains(&long),
        "{}",
        end.err
    );
    assert!(end.err.contains("[5009 bytes in all]"), "{}", end.err);
    assert_eq!(end.err.lines().count(), 8, "{}", end.err);
}

/// A script in the input, or behind the start of a long word, decides what
/// runs as much as the program does.
#[test]
fn the_question_shows_the_input_and_says_what_it_leaves_out() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let ask = |title: &str, body: &str| {
        let note = json!({"title": title, "body": body}).to_string();
        let call = ["invoke", &url, "addNote", "--input", &note];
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
    let end = desk.run(&["invoke", &url, "addNote", "--input", &note]);
    assert!(end.err.contains(" more]\n"), "{}", end.err);
    assert!(end.err.contains(&left_out("The words are")), "{}", end.err);
    assert_eq!(desk.starts(), 0);

    // All of it is one command away.
    let note = json!({"title": long, "body": many}).to_string();
    let end = desk.run(&["invoke", &url, "addNote", "--preflight", "--input", &note]);
    let run: Value = serde_json::from_str(&end.out).unwrap();
    assert_eq!(run["run"]["words"], json!(["add", long]));
    assert_eq!(run["run"]["stdin"], json!(many));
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
    for (args, code) in [(&call[..], 3), (&yes, 0), (&preflight, 0), (&frames, 3)] {
        let end = desk.run(args);
        assert_eq!(end.code, Some(code), "{}", end.err);
        assert!(
            !format!("{}{}", end.out, end.err).contains("private-query"),
            "{args:?}: {}{}",
            end.out,
            end.err
        );
    }
    let asked = desk.terminal(&call, &[("Run it? [y/N] ", "n")]);
    assert!(asked.err.contains(&format!("\n{url} runs a program")));
    desk.write("fails", "");
    let failed = desk.run(&yes);
    assert_eq!(failed.code, Some(1));
    assert!(!failed.err.contains("private-query"), "{}", failed.err);
}

#[test]
fn preflight_shows_the_program_and_never_asks_or_runs() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let folder = desk.path("").display().to_string();
    let run = json!({
        "file": desk.path("notes"),
        "words": ["add", "--tag", "home", "--tag", "two words", "--", "-buy milk"],
        "folder": folder.trim_end_matches('/'),
        "environment": null,
        "stdin": "2 litres",
    });
    for document in ["notes.obi.json", &url] {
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
        "error: addNote.notes would refuse the call: notes add needs args.title (ERR_REFUSED)\n",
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
        (&["{}"][..], "notes add needs args.title"),
        (
            &[r#"{"title":1}"#],
            "args.title must be text, and it is a number",
        ),
        (
            &[r#"{"title":"a","due":"today"}"#],
            "the input has a member that input has no place for: due",
        ),
        (
            &[NOTE, NOTE],
            "a call takes one input value, and a second one was given",
        ),
    ] {
        let mut call = vec!["invoke", "notes.obi.json", "addNote"];
        call.extend(inputs.iter().flat_map(|input| ["--input", input]));
        desk.run(&call)
            .is(3, "", &format!("{start}{why} (ERR_REFUSED)\n"));
    }
    assert_eq!(desk.starts(), 0);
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

#[test]
fn a_tool_that_is_not_there_is_asked_for() {
    let desk = Desk::new();
    fs::rename(desk.path("notes"), desk.path("notes-2")).unwrap();
    let call = ["invoke", "notes.obi.json", "addNote", "--input", NOTE];
    let end = desk.run(&call);
    assert_eq!((end.code, &*end.out), (Some(3), ""));
    assert!(
        end.err.contains("no program file is known for notes"),
        "{}",
        end.err
    );
    assert!(end.err.contains("(CONTEXT_REQUIRED)"), "{}", end.err);
    // The file that context names has another name, and the words are the same.
    desk.write(
        "context",
        &json!({"program": desk.path("notes-2")}).to_string(),
    );
    let end = desk.run(&[&call[..], &["--context", "@context"]].concat());
    end.is(0, "\"added\"\n", "using binding addNote.notes\n");
    desk.write(
        "context",
        &json!({"program": desk.path("notes.obi.json")}).to_string(),
    );
    let end = desk.run(&[&call[..], &["--context", "@context"]].concat());
    end.is(3, "", "using binding addNote.notes\nerror: addNote.notes refused the call: notes did not start: Permission denied (ERR_REFUSED)\n");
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
    let limit = "ob stopped the program and its process group. Something the program started separately may still run";
    assert!(end.err.contains(limit), "{}", end.err);
    assert_eq!((desk.starts(), &*desk.read("stopped")), (1, "stopped\n"));

    for (signal, code) in [("INT", 130), ("QUIT", 131), ("TERM", 143)] {
        fs::remove_file(desk.path("ready")).unwrap();
        fs::remove_file(desk.path("stopped")).unwrap();
        let mut ob = desk.ob(&["invoke", "notes.obi.json", "wait"]);
        let ob = ob
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        until("the tool starts", || desk.path("ready").exists());
        let id = ob.id().to_string();
        assert!(
            Command::new("kill")
                .args(["-s", signal, &id])
                .status()
                .unwrap()
                .success()
        );
        let end = End::of(ob.wait_with_output().unwrap());
        assert_eq!((end.code, &*end.out), (Some(code), ""), "{}", end.err);
        assert!(
            end.err.contains(&format!(
                "cancelled by SIG{signal}; the call may have taken effect"
            )),
            "{}",
            end.err
        );
        assert_eq!(desk.read("stopped"), "stopped\n");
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
        |d| d["operations"]["addNote"]["input"]["properties"]["due"] = json!({}),
        1,
        "the operation takes due, and input has no place for it",
    );
    check(
        |d| d["sources"]["cli"]["data"]["document"] = json!("bin \"notes\"\nmulticall #true"),
        0,
        "multicall is not supported",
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
