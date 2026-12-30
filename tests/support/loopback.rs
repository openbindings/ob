//! Usage bindings called by `ob invoke`, with ob as the tool: as a process, as
//! the measurement's switch asks, and as ob does it by itself, inside. Every ob
//! here is this test program again, behind a small script that stands for the
//! program file, so both deliveries run the same code. Each command that is
//! entered is counted there, and each start of a program in its script. Windows
//! starts no script, so there it is a program that does the same
//! (tests/program/tool.rs).
#[path = "programs.rs"]
#[allow(dead_code, reason = "tests/usage_kind.rs needs more of it")]
pub(crate) mod programs;

use crate::run::Run;
use programs::{press_ctrl_c, python, support};
use serde_json::{Value, json};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const WORDS: &str = "OB_TEST_LOOPBACK_WORDS";
/// A folder for what the runs record.
const RECORD: &str = "OB_TEST_LOOPBACK_RECORD";
/// The script that stands for the program file of the process.
const FILE: &str = "OB_TEST_LOOPBACK_FILE";
/// The handle of the process's own standard output.
#[cfg(windows)]
const OUT: &str = "OB_TEST_LOOPBACK_OUT";
/// Given where the process does not know its program file.
const LOST: &str = "OB_TEST_LOOPBACK_LOST";
/// Given to an ob beside a held call. What the record asks is not for it.
const BESIDE: &str = "OB_TEST_LOOPBACK_BESIDE";
const DELIVERY: &str = "OB_MEASURE_DELIVERY";

/// Holds this ob where the record asks for it, for as long as `held` is there.
fn hold(record: &Path, at: &str) {
    let held = record.join("held");
    if fs::rename(record.join(at), &held).is_ok() {
        while held.exists() {
            thread::sleep(Duration::from_millis(5));
        }
    }
}
/// Holds a call that has read its document and not yet what is stored for it.
pub(crate) fn begins() {
    if let Some(record) = env::var_os(RECORD) {
        hold(Path::new(&record), "hold-begin");
    }
}
/// Stops an ob, as a kill does, before the write that `stop-at` counts down to.
pub(crate) fn writes() {
    let Some(file) = env::var_os(RECORD).map(|record| Path::new(&record).join("stop-at")) else {
        return;
    };
    if let Ok(left) = fs::read_to_string(&file) {
        match left.parse::<usize>().unwrap() {
            1 => std::process::abort(),
            left => fs::write(file, (left - 1).to_string()).unwrap(),
        }
    }
}

/// Counts a command that a call of ob enters, and does to it what the record
/// asks: `hold` holds it for as long as it is there, `crash`, `overflow` and
/// `memory` end it, and with `gives-up` it is one that gave up on a stop. The next call itself takes `hold-call`, once it has read its
/// registration and before anything else, and is held while `held` is there.
pub(crate) fn entered(words: &[OsString], run: &Run) {
    let Some(record) = env::var_os(RECORD).map(PathBuf::from) else {
        return;
    };
    if env::var_os(BESIDE).is_some() {
        return;
    }
    // The call itself.
    if run.is_process() && env::var_os(ob_tool::DEPTH).is_none() {
        hold(&record, "hold-call");
        return;
    }
    let delivery = match run.is_process() {
        true => "process",
        false => "memory",
    };
    let folder = match run.is_process() {
        true => env::current_dir().unwrap(),
        false => run.path(".").components().collect(),
    };
    if record.join("gives-up").exists() {
        run.gives_up();
    }
    append(
        &record.join("runs"),
        &format!("{delivery}\t{:?} in {}\n", &words[1..], folder.display()),
    );
    assert!(!record.join("crash").exists(), "on purpose, \u{1b}[31m");
    if record.join("overflow").exists() {
        std::hint::black_box(deeper(1));
    }
    if record.join("memory").exists() {
        std::hint::black_box(Vec::<u8>::with_capacity(1 << 60));
    }
    while record.join("hold").exists() {
        thread::sleep(Duration::from_millis(5));
    }
}

/// Never comes to an end but by the stack's.
#[allow(unconditional_recursion)]
fn deeper(at: u64) -> u64 {
    let held = std::hint::black_box([at; 64]);
    deeper(at + 1) + held[0]
}

fn append(file: &Path, text: &str) {
    let mut open = fs::OpenOptions::new();
    let mut file = open.create(true).append(true).open(file).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

/// A process of ob, as `main` starts. The script keeps the real standard output from the test
/// harness, which writes to its own.
#[test]
fn the_ob() {
    let Some(words) = env::var_os(WORDS) else {
        return;
    };
    let words = words.into_string().unwrap();
    std::io::stdout().flush().unwrap();
    // SAFETY: the script opened 3 for this, and nothing else uses it.
    #[cfg(unix)]
    unsafe {
        assert_eq!(libc::dup2(3, 1), 1);
        libc::close(3);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{STD_OUTPUT_HANDLE, SetStdHandle};
        let out: usize = env::var(OUT).unwrap().parse().unwrap();
        // SAFETY: the program that started this one handed it on for this, and
        // nothing else uses it.
        assert_ne!(unsafe { SetStdHandle(STD_OUTPUT_HANDLE, out as _) }, 0);
    }
    let args = std::iter::once("ob").chain(words.split('\u{1f}'));
    let args = args.map(Into::into).collect();
    let file = env::var_os(FILE).filter(|_| env::var_os(LOST).is_none());
    crate::inside::remember(file.map(Into::into));
    append(&PathBuf::from(env::var_os(RECORD).unwrap()).join("up"), ".");
    crate::escape_crashes();
    let mut args: Vec<OsString> = args;
    let run = move || match args.get(1).is_some_and(|word| word == PAIR) {
        true => pair(args.split_off(2)),
        false => crate::enter(args, Run::default()),
    };
    let run = thread::Builder::new().stack_size(8 << 20).spawn(run);
    // A crash of the main thread ends a process with 101.
    std::process::exit(run.unwrap().join().unwrap_or(101).into());
}

const PAIR: &str = "pair";
/// Two runs that one thread asks for at once, as a host of a graph would: ob's
/// command `meet` of one registration and `stop`, `feed` or `meet` of another.
fn pair(words: Vec<OsString>) -> u8 {
    let [other, act] = &words[..] else {
        panic!("{words:?}")
    };
    let record = PathBuf::from(env::var_os(RECORD).unwrap());
    let call = async |name: &str, command: &str| {
        let run = ob_tool::Run {
            tool: ob_tool::Tool {
                name: "ob".into(),
                program: None,
            },
            words: vec![name.into(), command.into()],
            input: None,
            folder: None,
            environment: None,
        };
        let limits = ob_tool::Limits::default();
        let mut out = Vec::new();
        let ended = ob_tool::Stream::stream(&crate::programs::Local, run, &limits, async |piece| {
            out.extend_from_slice(piece);
            fs::write(record.join(format!("from-{name}")), &out).unwrap();
            std::ops::ControlFlow::Continue(())
        });
        let status = crate::service::in_a_call(ended).await.unwrap().status;
        (status, String::from_utf8(out).unwrap())
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let other = other.to_str().unwrap();
    runtime.block_on(async {
        if act == "meet" {
            let ended = tokio::join!(call("one", "meet"), call(other, "meet"));
            println!("{ended:?}");
            return;
        }
        let mut meet = Box::pin(call("one", "meet"));
        {
            let stopped = std::pin::pin!(call(other, "feed"));
            let both_are_there = async {
                // The child emits each value before recording it. Receipt can
                // precede even the first append. Stop with a real baseline.
                while !record.join(format!("from-{other}")).exists()
                    || !record.join("met-ACCOUNT-one").exists()
                    || !fs::metadata(record.join("fed")).is_ok_and(|file| file.len() > 0)
                {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            tokio::select! {
                ended = &mut meet => panic!("ended alone: {ended:?}"),
                ended = stopped => panic!("ended by itself: {ended:?}"),
                () = both_are_there => {}
            }
        }
        let fed = || fs::read(record.join("fed")).unwrap().len();
        let before = fed();
        assert!(before > 0, "the feed never recorded a value");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(fed(), before, "it went on after the stop");
        fs::write(record.join("met-ACCOUNT-two"), "").unwrap();
        println!("{:?}", meet.await);
    });
    0
}

const USAGE: &str = r#"
name "ob"
bin "ob"
cmd "validate" {
  flag "-F --format <format>"
  flag "-q --quiet"
  flag "--examples"
  flag "--operation <key>"
  arg "[obi]..." var=#true
  output "text" default=#true
  output "json" framing="json"
  select "--format"
}
cmd "show" {
  flag "-F --format <format>"
  arg "<obi>"
}
cmd "runtime" {
  cmd "validate-document" {
    output "json" framing="json"
  }
}
"#;

const GOOD: &str = r#"{"openbindings":"0.2.0","operations":{}}"#;
const BAD: &str = r#"{"openbindings":"0.2.0","operations":{"a":{"x":1}}}"#;

fn obi() -> Value {
    let binding = |operation: &str, data: Value| json!({"operation": operation, "source": "runtime", "data": data});
    json!({
        "openbindings": "0.2.0",
        "operations": {"check": {}, "strict": {}, "public": {}, "files": {}, "show": {}, "lines": {}, "with": {}},
        "sources": {"runtime": {"kind": "local.usage-7.7.r1", "data": {"document": USAGE}}},
        "bindings": {
            "check.run": binding("check", json!({
                "command": "runtime validate-document",
                "input": {"stdin": "document"},
                "failure": [1, 3, 4],
            })),
            // An exit status other than 0 is a failure here.
            "strict.run": binding("strict", json!({
                "command": "runtime validate-document",
                "input": {"stdin": "document"},
            })),
            // The same check by the command for people.
            "public.run": binding("public", json!({
                "command": "validate",
                "format": "json",
                "input": {"args": {"obi": {"const": ["-"]}}, "stdin": "document"},
                "failure": [1, 3, 4],
            })),
            "files.run": binding("files", json!({
                "command": "validate",
                "format": "json",
                "input": {"args": {"obi": "files"}, "stdin": "document"},
                "failure": [1, 3, 4],
            })),
            "with.run": binding("with", json!({
                "command": "validate",
                "format": "json",
                "input": "{\"flags\": flags, \"args\": {\"obi\": [\"-\"]}, \"stdin\": document}",
                "failure": [1, 3, 4],
            })),
            "show.run": binding("show", json!({
                "command": "show", "input": {"args": {"obi": "file"}},
            })),
            // One line of JSON, read as JSON Lines.
            "lines.run": binding("lines", json!({
                "command": "show",
                "stdoutFraming": "jsonl",
                "input": {"flags": {"format": {"const": "json"}}, "args": {"obi": "file"}},
            })),
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum By {
    /// Measured with a process for every tool.
    Process,
    /// As ob does it.
    Itself,
}

/// What a call leaves: for its caller, and in the record.
#[derive(Clone, Debug, PartialEq)]
struct Left {
    code: Option<i32>,
    out: String,
    err: String,
    /// Each command that was entered: its delivery, then its words and folder.
    runs: Vec<(String, String)>,
    /// The file that each program was started from, ob's and others.
    starts: Vec<String>,
}

/// What a program of a test does, but for counting its start.
enum Does<'a> {
    /// It is this ob.
    Ob,
    /// It reads its input, and writes this and the end of a line. `$TOKEN` in it is
    /// the value of that variable.
    Says(&'a str),
    /// The tool of [acme].
    Acme,
    /// It writes all of the file `too-much`, and if it `ticks`, dots to `ticks`
    /// at the same time.
    Gives { ticks: bool },
    /// It writes dots to this file, and never ends.
    Ticks(&'a str),
}

struct Desk {
    dir: tempfile::TempDir,
    path: OsString,
}
impl Desk {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut desk = Self {
            dir,
            path: OsString::new(),
        };
        fs::create_dir(desk.at("sub")).unwrap();
        fs::create_dir(desk.at("record")).unwrap();
        desk.write("runtime.obi.json", &obi().to_string());
        desk.write("good.json", GOOD);
        desk.write("sub/inner.json", GOOD);
        desk.write("bad.json", BAD);
        desk.script("own/ob", Does::Ob);
        desk.path = desk.at("own").into();
        desk
    }
    fn at(&self, name: &str) -> PathBuf {
        let mut path = programs::real(self.dir.path());
        path.extend(Path::new(name).components());
        path
    }
    /// The file of a program.
    fn file(&self, name: &str) -> PathBuf {
        self.at(&format!("{name}{}", env::consts::EXE_SUFFIX))
    }
    fn write(&self, name: &str, text: &str) {
        fs::write(self.at(name), text).unwrap();
    }
    /// Whether a command was counted, all of the line and not only its file.
    fn entered(&self) -> bool {
        fs::read(self.at("record/runs")).is_ok_and(|runs| runs.ends_with(b"\n"))
    }
    /// `--context` takes no value on the command line.
    fn context(&self, value: &Value) -> String {
        let file = self.at("context.json");
        fs::write(&file, value.to_string()).unwrap();
        format!("@{}", file.display())
    }
    /// Puts a program there, which records each start under this name.
    #[cfg(unix)]
    fn script(&self, name: &str, does: Does) {
        let file = self.file(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let record = self.at("record");
        let record = record.display();
        let lines = match does {
            Does::Ob => format!(
                "IFS=$(printf '\\037')\nexport {WORDS}=\"$*\" {RECORD}='{record}' {FILE}='{}'\nexec '{}' --exact loopback::the_ob --nocapture 3>&1 >/dev/null",
                file.display(),
                env::current_exe().unwrap().display(),
            ),
            Does::Says(text) => {
                let text = text.replace('"', "\\\"");
                format!("/bin/cat > /dev/null; echo \"{text}\"")
            }
            Does::Acme => format!(
                r#"case $1 in
list) echo "{{\"account\":\"$ACCOUNT\"}}" ;;
echo) read line; echo "$line" ;;
meet) cd '{record}'; : > "met-$ACCOUNT"; at=0
  while [ ! -e "met-$OTHER" ]; do at=$((at+1)); [ $at -gt 500 ] && exit 9; /bin/sleep 0.02; done
  echo "{{\"met\":\"$OTHER\"}}" ;;
fails) echo "no such $ACCOUNT" >&2; exit 5 ;;
feed) at=0; while [ $at -lt "${{LINES_TO_GIVE:-3}}" ]; do echo "{{\"at\":$at,\"pad\":\"$PAD\"}}"; echo $at >> '{record}/fed'; at=$((at+1)); done ;;
esac"#
            ),
            Does::Gives { ticks } => {
                let begins = format!(
                    "PATH=/bin:/usr/bin\ncd '{}' || exit 9\n",
                    self.at("").display()
                );
                let gives = match ticks {
                    false => "cat too-much",
                    true => {
                        "at=0; while [ $at -lt 1000 ]; do echo . >> ticks; at=$((at+1)); sleep 0.02; done & cat too-much; wait"
                    }
                };
                begins + gives
            }
            Does::Ticks(to) => format!(
                "while echo . >> '{}'; do /bin/sleep 0.05; done",
                self.at(to).display()
            ),
        };
        let text = format!("#!/bin/sh\necho '{name}' >> '{record}/starts'\n{lines}\n");
        fs::write(&file, text).unwrap();
        programs::executable(&file);
    }
    #[cfg(windows)]
    fn script(&self, name: &str, does: Does) {
        let file = self.file(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let text = |path: PathBuf| path.into_os_string().into_string().unwrap();
        let (work, with) = match does {
            Does::Ob => {
                let ob = text(env::current_exe().unwrap());
                ("ob", vec![ob, text(file.clone())])
            }
            Does::Says(what) => ("says", vec![what.to_owned()]),
            Does::Acme => ("acme", vec![]),
            Does::Gives { ticks: false } => ("gives", vec![text(self.at("too-much"))]),
            Does::Gives { ticks: true } => {
                let files = ["too-much", "ticks"].map(|name| text(self.at(name)));
                ("gives and ticks", files.into())
            }
            Does::Ticks(to) => ("ticks", vec![text(self.at(to))]),
        };
        let record = text(self.at("record"));
        let mut lines = vec![name, &record, work];
        lines.extend(with.iter().map(String::as_str));
        programs::install_script(&file, &lines);
    }
    fn ob(&self, by: By, words: &[&str]) -> Command {
        self.ob_by(Command::new(self.file("own/ob")), by, words)
    }
    /// ob, for a test that presses Ctrl-C.
    fn ob_with_ctrl_c(&self, by: By, words: &[&str]) -> Command {
        let _ = fs::remove_file(self.at("ctrl-c"));
        let ob = self.file("own/ob");
        let ob = programs::with_ctrl_c(&self.at(""), ob.to_str().unwrap());
        self.ob_by(ob, by, words)
    }
    fn ob_by(&self, mut command: Command, by: By, words: &[&str]) -> Command {
        command
            .args(words)
            .env("PATH", &self.path)
            .env("OB_CONFIG_DIR", self.at("config"))
            .env_remove(DELIVERY)
            .current_dir(self.at(""))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if by == By::Process {
            command.env(DELIVERY, "process");
        }
        command
    }
    /// The path of a test that needs the system's own programs too.
    fn search_path(&self) -> OsString {
        let folders = programs::FOLDERS.iter().map(PathBuf::from);
        env::join_paths([self.at("own")].into_iter().chain(folders)).unwrap()
    }
    fn command(&self, by: By, obi: &str, rest: &[&str]) -> Command {
        self.ob(by, &[&["invoke", obi], rest].concat())
    }
    fn command_with_ctrl_c(&self, by: By, obi: &str, rest: &[&str]) -> Command {
        self.ob_with_ctrl_c(by, &[&["invoke", obi], rest].concat())
    }
    fn press_ctrl_c(&self, call: &Child) {
        press_ctrl_c(&self.at(""), call.id());
    }
    /// Does what prepares a test, which calls nothing but the runtime itself.
    #[track_caller]
    fn does(&self, words: &[&str]) {
        let done = self.left(self.ob(By::Itself, words).spawn().unwrap());
        let own = |(by, run): &(String, String)| {
            by == "memory" && run.starts_with(r#"["runtime", "call", "#)
        };
        assert!(
            done.code == Some(0) && done.runs.iter().all(own),
            "{done:?}"
        );
    }
    fn call(&self, by: By, obi: &str, rest: &[&str]) -> Left {
        self.left(self.command(by, obi, rest).spawn().unwrap())
    }
    /// The end of a call, and what the record has of it.
    fn left(&self, call: Child) -> Left {
        let Output {
            status,
            stdout,
            stderr,
        } = ends(call);
        let record = |name: &str| {
            let file = self.at("record").join(name);
            let text = fs::read_to_string(&file).unwrap_or_default();
            let _ = fs::remove_file(file);
            text
        };
        let runs = record("runs");
        let runs = runs.lines().map(|line| line.split_once('\t').unwrap());
        record("up");
        let mut starts: Vec<_> = record("starts").lines().map(str::to_owned).collect();
        // The call's own process.
        assert_eq!(starts.remove(0), "own/ob");
        Left {
            code: status.code(),
            out: String::from_utf8(stdout).unwrap(),
            err: String::from_utf8(stderr).unwrap(),
            runs: runs.map(|(by, run)| (by.into(), run.into())).collect(),
            starts,
        }
    }
    /// Makes a call with each delivery and wants no difference but the delivery
    /// itself: `runs` commands of ob, with a process for each or with none.
    #[track_caller]
    fn same(&self, obi: &str, rest: &[&str], runs: usize) -> Left {
        let process = self.call(By::Process, obi, rest);
        let itself = self.call(By::Itself, obi, rest);
        assert_eq!(process.by(), vec!["process"; runs], "{process:?}");
        assert_eq!(process.starts_of_ob(), runs, "{process:?}");
        assert_eq!(itself.by(), vec!["memory"; runs], "{itself:?}");
        assert_eq!(itself.starts_of_ob(), 0, "{itself:?}");
        assert_eq!(itself.apart_from_delivery(), process.apart_from_delivery());
        itself
    }
}
impl Left {
    fn by(&self) -> Vec<&str> {
        self.runs.iter().map(|(by, _)| &**by).collect()
    }
    fn starts_of_ob(&self) -> usize {
        self.starts.iter().filter(|file| *file == "own/ob").count()
    }
    fn apart_from_delivery(&self) -> Self {
        // The two members that say it, tested in `a_call_says_how_its_tool_runs_and_why`.
        let text = |text: &str| {
            let mut parts = text.split(r#""delivery":""#);
            let mut left = parts.next().unwrap().to_owned();
            for part in parts {
                let (_, rest) = part.split_once('"').unwrap();
                let reason = rest.strip_prefix(r#","deliveryReason":""#);
                left += reason.map_or(rest, |reason| reason.split_once('"').unwrap().1);
            }
            left
        };
        let mut runs = self.runs.clone();
        runs.iter_mut().for_each(|run| run.0.clear());
        let mut starts = self.starts.clone();
        starts.retain(|file| file != "own/ob");
        Self {
            code: self.code,
            out: text(&self.out),
            err: text(&self.err),
            runs,
            starts,
        }
    }
}

const RUNTIME: &str = "runtime.obi.json";

fn document(text: &str) -> String {
    json!({ "document": text }).to_string()
}

#[test]
fn a_runtime_operation_gives_the_same_either_way() {
    let desk = Desk::new();
    let (good, bad) = (document(GOOD), document(BAD));
    let check = |input| ["check", "--input", input];

    // The answers: input, output and each exit status that is one.
    let ended = desk.same(RUNTIME, &check(&good), 1);
    assert_eq!(ended.code, Some(0), "{ended:?}");
    assert!(ended.out.contains(r#""conclusion":"conformant""#));
    let ended = desk.same(RUNTIME, &check(&bad), 1);
    assert_eq!(ended.code, Some(0), "{ended:?}");
    assert!(ended.out.contains(r#""conclusion":"non-conformant""#));
    let ended = desk.same(RUNTIME, &check(r#"{"document":"{"}"#), 1);
    assert_eq!(ended.code, Some(0), "{ended:?}");
    let other_line = document(r#"{"openbindings":"9.0.0","operations":{}}"#);
    let ended = desk.same(RUNTIME, &check(&other_line), 1);
    assert_eq!(ended.code, Some(0), "{ended:?}");
    assert!(ended.out.contains(r#""conclusion":"not-checked""#));
    // One that every command would refuse to read as its words.
    let long = document(&format!("{GOOD}{}", " ".repeat(2 << 20)));
    desk.write("long.json", &long);
    assert_eq!(desk.same(RUNTIME, &check("@long.json"), 1).code, Some(0));
    for more in [&["-F", "json"][..], &["--frames"], &["--timeout", "60s"]] {
        desk.same(RUNTIME, &[&check(&good)[..], more].concat(), 1);
    }

    let held = r#"{"openbindings":"0.2.0","operations":{"a":{"input":{"type":"string"},"examples":{"e":{"input":1}}}}}"#;
    for flags in [
        json!({"examples": true}),
        json!({"examples": true, "operation": "a"}),
        json!({"examples": true, "operation": "b"}),
        json!({"quiet": true}),
    ] {
        for document in [GOOD, BAD, held] {
            let input = json!({"document": document, "flags": flags}).to_string();
            desk.same(RUNTIME, &["with", "--input", &input], 1);
        }
    }

    // A status that is no answer, a folder of its own, and no input at all.
    let folder = desk.context(&json!({"folder": desk.at("sub")}));
    for (input, code) in [(&*good, 0), (&bad, 1), ("{}", 1)] {
        for more in [&[][..], &["--context", &folder]] {
            let words = [&["strict", "--input", input][..], more].concat();
            let ended = desk.same(RUNTIME, &words, 1);
            assert_eq!(ended.code, Some(code), "{ended:?}");
        }
    }
}

/// Neither delivery starts anything, for the same reason in the same words.
#[test]
fn a_call_that_is_refused_runs_nothing_either_way() {
    let desk = Desk::new();
    let gone = desk.context(&json!({"folder": desk.at("gone")}));
    let good = document(GOOD);
    for rest in [
        &["check", "--input", r#"{"document":1}"#][..],
        &["check", "--input", &good, "--context", &gone],
    ] {
        let ended = desk.same(RUNTIME, rest, 0);
        assert_eq!(ended.code, Some(3), "{ended:?}");
    }
    // A member that the binding does not use changes nothing of the run.
    let plain = desk.same(RUNTIME, &["check", "--input", &good], 1);
    let extra = json!({"document": GOOD, "other": 1}).to_string();
    let ended = desk.same(RUNTIME, &["check", "--input", &extra], 1);
    assert_eq!((ended.code, &ended.out), (Some(0), &plain.out));
    assert_eq!(ended.runs, plain.runs);
    // The person sees the same program before the run.
    let ended = desk.same(RUNTIME, &["check", "--input", &good, "--preflight"], 0);
    assert_eq!(ended.code, Some(0), "{ended:?}");
    let shown: Value = serde_json::from_str(&ended.out).unwrap();
    assert_eq!(shown["run"]["file"], json!(desk.file("own/ob")));
    assert_eq!(
        shown["run"]["words"],
        json!(["runtime", "validate-document"])
    );
}

#[test]
fn ob_asks_about_a_run_inside_itself_as_about_a_process() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    // From the address itself nothing runs, inside this ob either.
    let good = document(GOOD);
    let refused = desk.same(&url, &["check", "--input", &good, "--yes"], 0);
    assert_eq!(refused.code, Some(3), "{refused:?}");
    desk.does(&["runtime", "register", "bought", &url]);
    let bought = "interface:bought";
    let check = ["check", "--input", &good];
    let refused = desk.same(bought, &check, 0);
    assert_eq!(refused.code, Some(3), "{refused:?}");
    let shows = format!(
        "{bought} from {url} runs a program on this computer:\n  {} runtime validate-document",
        desk.file("own/ob").display()
    );
    assert!(refused.err.contains(&shows), "{refused:?}");
    let allowed = desk.same(bought, &[&check[..], &["--yes"]].concat(), 1);
    assert_eq!(allowed.code, Some(0), "{allowed:?}");
    assert!(allowed.err.contains(&shows), "{allowed:?}");
}

/// Nothing of the call but what the binding says reaches the tool.
#[test]
fn context_that_the_tool_has_no_use_for_reaches_nobody() {
    let desk = Desk::new();
    let good = document(GOOD);
    let context = desk.context(&json!({"token": "SECRET-1"}));
    let ended = desk.same(
        RUNTIME,
        &["check", "--input", &good, "--context", &context],
        1,
    );
    assert_eq!(ended.code, Some(0), "{ended:?}");
    assert!(!format!("{ended:?}").contains("SECRET-1"));
}

/// Another name of a file. Windows makes a symbolic link only for some users.
fn link(file: &Path, name: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(file, name).unwrap();
    #[cfg(windows)]
    fs::hard_link(file, name).unwrap();
}

/// What starts is what counts: the file, and the command its words lead to. Not
/// the document that names them, nor a name.
#[test]
fn only_the_file_that_ob_runs_from_is_this_ob() {
    let mut desk = Desk::new();
    let good = document(GOOD);
    let check = ["check", "--input", &good];
    let by = |ended: Left, by: &str, start: &[&str]| {
        assert_eq!(ended.code, Some(0), "{ended:?}");
        assert_eq!(
            (ended.by(), ended.starts == start),
            (vec![by], true),
            "{by}"
        );
    };
    // Any document, by any path, and one that came from an address.
    desk.write("sub/other.obi.json", &obi().to_string());
    let url = serve(obi().to_string());
    for document in [RUNTIME, "sub/other.obi.json", "sub/../runtime.obi.json"] {
        by(desk.call(By::Itself, document, &check), "memory", &[]);
    }
    let allowed = [&check[..], &["--yes"]].concat();
    desk.does(&["runtime", "register", "bought", &url]);
    let bought = desk.call(By::Itself, "interface:bought", &allowed);
    by(bought, "memory", &[]);

    // A copy under another name and under ob's own, and links to ob's file: named
    // by the caller, and then found on the path.
    programs::copy(&desk.file("own/ob"), &desk.file("copy"));
    link(&desk.file("own/ob"), &desk.file("link"));
    let program = |file: &str| desk.context(&json!({"program": desk.file(file)}));
    // The copy is the same script, which records its first name.
    for (file, how, starts) in [
        ("own/ob", "memory", &[][..]),
        ("link", "memory", &[]),
        ("copy", "process", &["own/ob"]),
    ] {
        let program = program(file);
        let call = [&check[..], &["--context", &program]].concat();
        by(desk.call(By::Itself, RUNTIME, &call), how, starts);
    }
    for (folder, how, starts) in [
        ("linked", "memory", &[][..]),
        ("copied", "process", &["own/ob"]),
    ] {
        fs::create_dir(desk.at(folder)).unwrap();
        let file = desk.file(&format!("{folder}/ob"));
        match folder {
            "linked" => link(&desk.file("own/ob"), &file),
            _ => programs::copy(&desk.file("own/ob"), &file),
        }
        desk.path = desk.at(folder).into();
        by(desk.call(By::Itself, RUNTIME, &check), how, starts);
    }

    // Another version first on the path is the tool, and this ob only where the
    // caller says so. The runtime's own OBI means this ob, whatever the path.
    desk.script("newer/ob", Does::Says(r#"{"newer":true}"#));
    desk.path = desk.at("newer").into();
    let ended = desk.call(By::Itself, RUNTIME, &check);
    assert_eq!((ended.code, &*ended.out), (Some(0), "{\"newer\":true}\n"));
    assert_eq!(
        (ended.runs.len(), &*ended.starts),
        (0, &["newer/ob".to_owned()][..])
    );
    let own = desk.context(&json!({"program": desk.file("own/ob")}));
    let call = [&check[..], &["--context", &own]].concat();
    by(desk.call(By::Itself, RUNTIME, &call), "memory", &[]);
    desk.same(
        "interface:runtime",
        &["validateDocument", "--input", &good],
        1,
    );
}

/// A file that was replaced or removed since ob started is not what ob runs from.
/// Windows writes to no program that runs and removes none. It can be moved, and
/// so an installer replaces it.
#[test]
fn a_new_file_in_the_place_of_ob_is_another_program() {
    let newer = "{\"newer\":true}\n";
    for (change, code, out, start) in [
        ("rename", 0, newer, &["newer/ob"][..]),
        #[cfg(unix)]
        ("rewrite", 0, newer, &["newer/ob"]),
        #[cfg(windows)]
        ("rewrite", 0, "", &[]),
        ("remove", 3, "", &[]),
    ] {
        let desk = Desk::new();
        desk.script("newer/ob", Does::Says(r#"{"newer":true}"#));
        let own = desk.context(&json!({"program": desk.file("own/ob")}));
        let mut call = desk.command(
            By::Itself,
            RUNTIME,
            &["check", "--input", "-", "--context", &own],
        );
        call.env("PATH", desk.at("sub"));
        let mut call = call.stdin(Stdio::piped()).spawn().unwrap();
        wait(|| desk.at("record/up").exists());
        let (own, newer) = (desk.file("own/ob"), desk.file("newer/ob"));
        if cfg!(windows) && change != "rewrite" {
            fs::rename(&own, desk.file("own/old")).unwrap();
        }
        match change {
            "rename" => fs::rename(newer, own).unwrap(),
            "rewrite" if cfg!(windows) => {
                fs::copy(newer, own).unwrap_err();
            }
            "rewrite" => programs::copy(&newer, &own),
            _ if cfg!(windows) => {}
            _ => fs::remove_file(own).unwrap(),
        }
        let input = call.stdin.take();
        input.unwrap().write_all(document(GOOD).as_bytes()).unwrap();
        let ended = desk.left(call);
        if cfg!(windows) && change == "rewrite" {
            // Nothing has changed.
            assert_eq!(
                (ended.code, ended.by()),
                (Some(code), vec!["memory"]),
                "{ended:?}"
            );
            continue;
        }
        assert_eq!(
            (ended.code, &*ended.out),
            (Some(code), out),
            "{change}: {ended:?}"
        );
        assert_eq!(
            (ended.runs.len(), &*ended.starts),
            (
                0,
                &start.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()[..]
            )
        );
    }
}

/// Chosen before the start, with one run each, and said in a preflight and in the
/// report of a failure.
#[test]
fn a_call_says_how_its_tool_runs_and_why() {
    let desk = Desk::new();
    let good = document(GOOD);
    let bad = document(BAD);
    let environment = desk.context(&json!({"environment": {"OB_CONFIG_DIR": desk.at("config")}}));
    let why = |words: &str| format!("ob {words} with these words does not run inside ob");
    let own = "it has environment variables of its own".to_owned();
    let folder = desk.at("folder.json");
    fs::write(&folder, json!({"folder": desk.at("sub")}).to_string()).unwrap();
    let folder = format!("@{}", folder.display());
    for (rest, by, reason) in [
        (&["check", "--input", &good][..], "memory", None),
        (&["public", "--input", &good], "memory", None),
        (
            &["check", "--input", &good, "--context", &environment],
            "process",
            Some(own),
        ),
        (
            &["show", "--input", r#"{"file":"good.json"}"#],
            "process",
            Some(why("show")),
        ),
        (
            &["lines", "--input", r#"{"file":"good.json"}"#],
            "process",
            Some(why("show")),
        ),
        (
            &["files", "--input", r#"{"files":["good.json"]}"#],
            "process",
            Some(why("validate")),
        ),
        (
            &[
                "files",
                "--input",
                r#"{"files":["-","good.json"],"document":"{}"}"#,
            ],
            "process",
            Some(why("validate")),
        ),
        (
            &["public", "--input", &good, "--context", &folder],
            "process",
            Some("it runs in another folder than this ob".to_owned()),
        ),
    ] {
        let said = |report: &Value| {
            assert_eq!(report["delivery"], by, "{rest:?}");
            assert_eq!(
                report["deliveryReason"].as_str(),
                reason.as_deref(),
                "{rest:?}"
            );
        };
        let shown = desk.call(By::Itself, RUNTIME, &[rest, &["--preflight"]].concat());
        assert_eq!((shown.code, shown.runs.len()), (Some(0), 0), "{shown:?}");
        said(&serde_json::from_str::<Value>(&shown.out).unwrap()["run"]);
        let process = desk.call(By::Process, RUNTIME, rest);
        let itself = desk.call(By::Itself, RUNTIME, rest);
        assert_eq!(
            (itself.code, itself.by()),
            (Some(0), vec![by]),
            "{itself:?}"
        );
        assert_eq!(itself.starts_of_ob(), usize::from(by == "process"));
        assert_eq!(itself.apart_from_delivery(), process.apart_from_delivery());
    }
    for (more, by) in [
        (&[][..], "memory"),
        (&["--context", &environment], "process"),
    ] {
        let rest = [&["strict", "--input", &bad, "-F", "json"][..], more].concat();
        let failed = desk.call(By::Itself, RUNTIME, &rest);
        assert_eq!(
            (failed.code, failed.by()),
            (Some(1), vec![by]),
            "{failed:?}"
        );
        let report = failed
            .err
            .lines()
            .find(|line| line.starts_with('{'))
            .unwrap();
        let report: Value = serde_json::from_str(report).unwrap();
        assert_eq!(report["diagnostic"]["delivery"], by, "{report}");
    }
}

/// ob's own operations that only read, as the runtime's own OBI has them. One
/// that changes something keeps its process.
#[test]
fn the_runtime_s_own_operations_give_the_same_either_way() {
    let desk = Desk::new();
    desk.does(&["runtime", "register", "one", RUNTIME]);
    for (rest, runs) in [
        (&["listInterfaces"][..], 1),
        (&["listBundledInterfaces"], 1),
        (
            &["getBundledInterface", "--input", r#"{"name":"documents"}"#],
            1,
        ),
        (&["getBundledInterface", "--input", r#"{"name":"none"}"#], 1),
        (&["getBundledInterface", "--input", r#"{"name":1}"#], 1),
    ] {
        let ended = desk.same("interface:runtime", rest, runs);
        assert_ne!(ended.code, Some(2), "{ended:?}");
    }
    let remove = ["removeInterface", "--input", r#"{"name":"one"}"#];
    let ended = desk.call(By::Itself, "interface:runtime", &remove);
    assert_eq!(
        (ended.code, ended.by(), ended.starts_of_ob()),
        (Some(0), vec!["process"], 1)
    );
}

/// Each command that manages what is registered calls the one operation that it
/// stands for, once and in memory, whatever a call from outside would get. It
/// needs no program file of ob, so it works where nobody knows that file.
#[test]
fn a_command_for_people_calls_one_operation_of_the_runtime() {
    let desk = Desk::new();
    desk.does(&["runtime", "register", "one", RUNTIME]);
    for lost in [false, true] {
        for by in [By::Itself, By::Process] {
            desk.does(&["runtime", "expose", "one", "--at", "a b"]);
            for (words, operation, code) in [
                (&["list"][..], "listInterfaces", 0),
                (&["show", "one"], "getInterface", 0),
                (&["show", "none"], "getInterface", 2),
                (&["unexpose", "one", "--at", "a b"], "removeExposure", 0),
                (&["unexpose", "one", "--at", "a b"], "removeExposure", 0),
                (&["remove", "none"], "removeInterface", 0),
            ] {
                let mut call = desk.ob(by, &[&["runtime"], words].concat());
                if lost {
                    call.env(LOST, "yes");
                }
                let ended = desk.left(call.spawn().unwrap());
                let run = format!(
                    "{:?} in {}",
                    ["runtime", "call", operation],
                    desk.at("").components().collect::<PathBuf>().display()
                );
                assert_eq!(ended.runs, [("memory".to_owned(), run)], "{ended:?}");
                assert!(ended.starts.is_empty(), "{ended:?}");
                assert_eq!(ended.code, Some(code), "{ended:?}");
            }
        }
    }
}

/// An interface whose tool is a program of its own, and one that calls the
/// commands that two registrations of it have.
fn acme() -> Value {
    let binding = |operation: &str, data: Value| json!({"operation": operation, "source": "tool", "data": data});
    json!({
        "openbindings": "0.2.0",
        "operations": {"list": {}, "echo": {}, "feed": {}, "fails": {}, "meet": {}},
        "sources": {"tool": {"kind": "local.usage-7.7.r1", "data": {"document": r#"
name "acme"
bin "acme"
cmd "list" { output "json" framing="json"; }
cmd "echo" { output "json" framing="json"; }
cmd "feed" { output "json" framing="jsonl"; }
cmd "fails" { output "json" framing="json"; }
cmd "meet" { output "json" framing="json"; }
"#}}},
        "bindings": {
            "list.tool": binding("list", json!({"command": "list"})),
            "echo.tool": binding("echo", json!({"command": "echo", "stdinFraming": "json", "input": "{\"stdin\": $}"})),
            "feed.tool": binding("feed", json!({"command": "feed"})),
            "fails.tool": binding("fails", json!({"command": "fails"})),
            "meet.tool": binding("meet", json!({"command": "meet"})),
        }
    })
}
fn caller() -> Value {
    let mut operations = json!({"named.list": {}, "named.native": {}});
    // Not by a path, but as ob invoke with the name.
    let named = |operation: &str, native: bool| {
        let args = json!({"obi": {"const": "interface:one"}, "operation": {"const": "list"}});
        let input = json!({"args": args, "flags": {"native": {"const": native}}});
        json!({"operation": operation, "source": "ob", "data": {"command": "invoke", "input": input}})
    };
    let mut bindings = json!({
        "named.list.ob": named("named.list", false),
        "named.native.ob": named("named.native", true),
    });
    // ob's own options go before the path.
    let options = [
        "-F --format <format>",
        "--binding <key>",
        "--timeout <duration>",
        "--frames",
        "--preflight",
        "--yes",
        "--no-input",
    ];
    let options = options
        .map(|option| format!("flag \"{option}\"\n"))
        .concat();
    let mut usage = format!("name \"ob\"\nbin \"ob\"\n{options}");
    usage.push_str(
        "cmd \"invoke\" {\n  arg \"<obi>\"\n  arg \"<operation>\"\n  flag \"--native\"\n  output \"json\" framing=\"json\"\n}\n",
    );
    for at in ["one", "two", "circle", "round"] {
        usage.push_str(&format!("cmd \"{at}\" {{\n"));
        for name in ["list", "echo", "feed", "fails", "again"] {
            let framing = if name == "feed" { "jsonl" } else { "json" };
            usage.push_str(&format!(
                "  cmd \"{name}\" {{\n    flag \"--input <json>\"\n    output \"json\" framing=\"{framing}\"\n  }}\n"
            ));
            let operation = format!("{at}.{name}");
            let mut data = json!({"command": format!("{at} {name}")});
            if name == "echo" {
                data["input"] = json!("{\"flags\": {\"input\": $string($)}}");
            }
            if name == "echo" {
                // The same command, whose input comes on its standard input.
                let piped = format!("{at}.piped");
                let data = json!({
                    "command": format!("{at} echo"),
                    "stdinFraming": "json",
                    "input": "{\"flags\": {\"input\": \"-\"}, \"stdin\": $}",
                });
                operations[&piped] = json!({});
                bindings[format!("{piped}.ob")] =
                    json!({"operation": piped, "source": "ob", "data": data});
            }
            if name == "feed" {
                // The same command with options of its own.
                let with = format!("{at}.with");
                let data = json!({"command": format!("{at} feed"), "input": "{\"flags\": $}"});
                operations[&with] = json!({});
                bindings[format!("{with}.ob")] =
                    json!({"operation": with, "source": "ob", "data": data});
                // Its lines taken as one output, which has a limit.
                let whole = format!("{at}.whole");
                let data = json!({"command": format!("{at} feed")});
                operations[&whole] = json!({});
                bindings[format!("{whole}.ob")] =
                    json!({"operation": whole, "source": "whole", "data": data});
            }
            operations[&operation] = json!({});
            bindings[format!("{operation}.ob")] =
                json!({"operation": operation, "source": "ob", "data": data});
        }
        usage.push_str("}\n");
    }
    json!({
        "openbindings": "0.2.0",
        "operations": operations,
        "sources": {
            "whole": {
                "kind": "local.usage-7.7.r1",
                "data": {"document": usage.replace("jsonl", "json")},
            },
            "ob": {"kind": "local.usage-7.7.r1", "data": {"document": usage}},
        },
        "bindings": bindings,
    })
}
const CALLER: &str = "caller.obi.json";

impl Desk {
    /// Two registrations of the same bytes, each with a sign-in of its own.
    fn two() -> Self {
        let desk = Self::new();
        desk.write(CALLER, &caller().to_string());
        desk.write("acme.obi.json", &acme().to_string());
        desk.script("own/acme", Does::Acme);
        for name in ["one", "two"] {
            desk.does(&["runtime", "register", name, "acme.obi.json", "--at", name]);
            desk.signs_in(name, &json!({"ACCOUNT": format!("ACCOUNT-{name}")}));
        }
        desk
    }
    fn signs_in(&self, name: &str, environment: &Value) {
        let context = self.context(&json!({"environment": environment}));
        self.does(&[
            "context",
            "set",
            &format!("interface:{name}"),
            "tool",
            &context,
        ]);
    }
}

/// A command of one registered interface, called by an operation of another
/// document: it runs once, as the registration that its words lead to.
#[test]
fn a_registered_command_gives_the_same_either_way() {
    let desk = Desk::two();
    let mut ids = Vec::new();
    for name in ["one", "two"] {
        let ended = desk.same(CALLER, &[&format!("{name}.list")], 1);
        assert_eq!(
            (ended.code, &*ended.starts),
            (Some(0), &["own/acme".to_owned()][..])
        );
        assert_eq!(ended.out, format!("{{\"account\":\"ACCOUNT-{name}\"}}\n"));
        // The caller learns no more of the sign-in than the answer says.
        assert!(!ended.err.contains("ACCOUNT"), "{ended:?}");
        ids.push(ended.runs[0].1.clone());
    }
    assert_ne!(ids[0], ids[1]);
    let input = r#"{"a":[1,"two words",null]}"#;
    for operation in ["one.echo", "one.piped"] {
        let ended = desk.same(CALLER, &[operation, "--input", input], 1);
        let expected = (Some(0), format!("{input}\n"));
        assert_eq!(
            (ended.code, ended.out),
            expected,
            "{operation}: {}",
            ended.err
        );
    }
    // Input that is none, and the options that such a command can have.
    let ended = desk.same(CALLER, &["one.echo", "--input", "{"], 0);
    assert_eq!(ended.code, Some(2), "{ended:?}");
    let ended = desk.same(CALLER, &["two.feed"], 1);
    assert_eq!(
        (ended.code, ended.out.lines().count()),
        (Some(0), 3),
        "{ended:?}"
    );
    for options in [
        json!({"format": "json"}),
        json!({"frames": true}),
        json!({"preflight": true}),
        json!({"timeout": "60s"}),
        json!({"yes": true, "no-input": true}),
        json!({"binding": "feed.tool"}),
        json!({"binding": "missing"}),
        json!({"binding": "missing", "format": "json"}),
    ] {
        let ended = desk.same(CALLER, &["one.with", "--input", &options.to_string()], 1);
        let code = i32::from(options["binding"] == "missing");
        assert_eq!(ended.code, Some(code), "{options}: {ended:?}");
        let starts = code == 0 && options["preflight"] != true;
        assert_eq!(
            ended.starts.len(),
            usize::from(starts),
            "{options}: {ended:?}"
        );
    }
    for more in [&[][..], &["-F", "json"], &["--frames"]] {
        let ended = desk.same(CALLER, &[&["one.fails"][..], more].concat(), 1);
        assert_eq!(ended.starts, ["own/acme"], "{ended:?}");
        assert_eq!(ended.code, Some(1), "{ended:?}");
        assert!(!ended.err.contains("ACCOUNT-two"), "{ended:?}");
    }
    // What the caller has stored or gives stays the caller's.
    let own = desk.context(&json!({"token": "SECRET-1"}));
    let ended = desk.same(CALLER, &["one.list", "--context", &own], 1);
    assert_eq!(ended.out, "{\"account\":\"ACCOUNT-one\"}\n");
    assert!(!format!("{ended:?}").contains("SECRET-1"));
    // A command that the interface does not have, and its registration gone.
    let ended = desk.call(By::Itself, CALLER, &["one.again"]);
    assert_eq!(
        (ended.runs.len(), &*ended.starts),
        (0, &["own/ob".to_owned()][..])
    );
    assert_ne!(ended.code, Some(0));
    desk.does(&["runtime", "remove", "one"]);
    let process = desk.call(By::Process, CALLER, &["one.list"]);
    let itself = desk.call(By::Itself, CALLER, &["one.list"]);
    assert_ne!(itself.code, Some(0));
    assert_eq!(itself.apart_from_delivery(), process.apart_from_delivery());
}

/// While the command of a registered interface is held, its words read and
/// nothing done yet, its registration changes. The call is then of the one that
/// it began with, or of none: no version runs with another's words, and no
/// document with another registration's sign-in.
#[test]
fn a_registered_command_is_of_the_registration_it_began_with() {
    for (by, operation) in [By::Process, By::Itself]
        .into_iter()
        .flat_map(|by| ["one.list", "named.list", "named.native"].map(|operation| (by, operation)))
    {
        let desk = Desk::two();
        let run = |words: &[&str], code: i32| desk.beside(words, code);
        let held = |changes: &dyn Fn()| {
            desk.write("record/hold", "");
            let call = desk.command(by, CALLER, &[operation]).spawn().unwrap();
            wait(|| desk.entered());
            changes();
            fs::remove_file(desk.at("record/hold")).unwrap();
            let left = desk.left(call);
            // ob does a command with --native in a process of its own.
            let delivery = match by {
                By::Itself if operation != "named.native" => "memory",
                _ => "process",
            };
            assert_eq!(left.by(), [delivery], "{left:?}");
            left
        };
        let ran = |left: &Left| left.starts.iter().any(|file| file == "own/acme");

        // An update: the same tool and sign-in, and another command of it.
        let mut newer = acme();
        newer["bindings"]["list.tool"]["data"]["command"] = json!("fails");
        desk.write("newer.obi.json", &newer.to_string());
        let left = held(&|| desk.updates("one", "newer.obi.json"));
        assert_eq!(left.code, Some(0), "{left:?}");
        assert_eq!(left.out, "{\"account\":\"ACCOUNT-one\"}\n");
        let next = desk.call(by, CALLER, &["one.list"]);
        assert_eq!((next.code, ran(&next)), (Some(1), true), "{next:?}");
        assert!(next.err.contains("no such ACCOUNT-one"), "{next:?}");

        // Another registration of the same name and bytes, with a sign-in.
        let left = held(&|| {
            run(&["runtime", "remove", "one"], 0);
            let register = ["runtime", "register", "one", "newer.obi.json"];
            run(&[&register[..], &["--at", "one"]].concat(), 0);
            let context = desk.context(&json!({"environment": {"ACCOUNT": "ACCOUNT-late"}}));
            run(&["context", "set", "interface:one", "tool", &context], 0);
        });
        assert!(left.code != Some(0) && !ran(&left), "{left:?}");
        let gone = "interface:one was removed after this call began, and another registration has the name now";
        assert!(left.err.contains(gone), "{left:?}");
        assert!(!format!("{left:?}").contains("ACCOUNT-late"), "{left:?}");
        let next = desk.call(by, CALLER, &["one.list"]);
        assert!(next.err.contains("no such ACCOUNT-late"), "{next:?}");
    }
}

impl Desk {
    /// Runs ob while a call is held, whose record this leaves alone.
    #[track_caller]
    fn beside(&self, words: &[&str], code: i32) -> String {
        let mut beside = self.ob(By::Itself, words);
        let done = ends(beside.env(BESIDE, "yes").spawn().unwrap());
        let err = String::from_utf8(done.stderr).unwrap();
        assert_eq!(done.status.code(), Some(code), "{words:?}: {err}");
        err
    }
    /// Accepts the update of a registration to the document in `file`.
    fn updates(&self, name: &str, file: &str) {
        let update = ["runtime", "update", name, file];
        let offered = self.beside(&update, 3);
        let digest = offered.split_once("--accept ").unwrap().1;
        let digest = digest.split_whitespace().next().unwrap();
        self.beside(&[&update[..], &["--accept", digest]].concat(), 0);
    }
    /// A call that is held once it has read its registration, until `changes`
    /// are made.
    fn held(&self, words: &[&str], changes: impl Fn()) -> Left {
        self.held_at("hold-call", words, changes)
    }
    fn held_at(&self, at: &str, words: &[&str], changes: impl Fn()) -> Left {
        self.write(&format!("record/{at}"), "");
        let call = self.ob(By::Itself, words).spawn().unwrap();
        wait(|| self.at("record/held").exists());
        changes();
        fs::remove_file(self.at("record/held")).unwrap();
        self.left(call)
    }
}

/// The tool of the interface that ob ships is this ob for a call that read it as
/// it is shipped, whatever becomes of the registration, and never the `ob` that
/// is first in `PATH`, which would get what is stored for it.
#[test]
fn an_open_call_keeps_its_program() {
    let mut desk = Desk::new();
    desk.script("other/ob", Does::Says(r#"{"other":"$TOKEN"}"#));
    desk.path = env::join_paths([desk.at("other"), desk.at("own")]).unwrap();
    let context = desk.context(&json!({"environment": {"TOKEN": "k-1"}}));
    let mut newer: Value = serde_json::from_str(include_str!(
        "../../src/install/interfaces/bundled/documents.obi.json"
    ))
    .unwrap();
    newer["version"] = json!("another");
    desk.write("newer.obi.json", &newer.to_string());
    let validate = ["--no-input", "docs", "validate", "--document", GOOD];
    let given = [&["--context", &context][..], &validate].concat();
    let by_this = |left: Left| {
        assert_eq!(left.code, Some(0), "{left:?}");
        assert!(
            left.out.contains(r#""conclusion":"conformant""#),
            "{left:?}"
        );
        let other = |file: &String| file == "other/ob";
        assert!(!left.starts.iter().any(other), "{left:?}");
    };

    desk.does(&["runtime", "restore", "documents"]);
    desk.does(&["context", "set", "interface:documents", "ob", &context]);
    by_this(desk.held(&validate, || desk.updates("documents", "newer.obi.json")));
    // Nobody ships the new one, so the next call finds its program in PATH.
    let next = desk.left(desk.ob(By::Itself, &validate).spawn().unwrap());
    assert_eq!(next.out, "{\"other\":\"k-1\"}\n", "{next:?}");

    desk.does(&["runtime", "remove", "documents"]);
    desk.does(&["runtime", "restore", "documents", "--reuse"]);
    let remove = || drop(desk.beside(&["runtime", "remove", "documents"], 0));
    by_this(desk.held(&given, remove));
}

/// An update keeps the sign-in for the new version of its source. A call that
/// began with the old version goes on with what was stored for that one.
#[test]
fn an_open_call_keeps_its_sign_in() {
    let desk = Desk::two();
    let mut newer = acme();
    let usage = newer["sources"]["tool"]["data"]["document"]
        .as_str()
        .unwrap();
    let usage = format!("{usage}cmd \"more\" {{ output \"json\" framing=\"json\"; }}\n");
    newer["sources"]["tool"]["data"]["document"] = json!(usage);
    newer["bindings"]["list.tool"]["data"]["command"] = json!("fails");
    desk.write("newer.obi.json", &newer.to_string());
    let left = desk.held(&["one", "list"], || desk.updates("one", "newer.obi.json"));
    assert_eq!(left.out, "{\"account\":\"ACCOUNT-one\"}\n", "{left:?}");
    let next = desk.left(desk.ob(By::Itself, &["one", "list"]).spawn().unwrap());
    assert!(next.err.contains("no such ACCOUNT-one"), "{next:?}");
}

/// A service with a server that its description leads to and one that a person
/// chose for each operation, and what each of them got.
struct Shop {
    desk: Desk,
    ports: [u16; 2],
    got: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}
const SHOP: &str = "shop.obi.json";
const ORDERS: [&str; 5] = ["invoke", "interface:shop", "orders", "--no-input", "--"];
impl Shop {
    fn new(login: bool) -> Self {
        let got = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let ports = ["default", "chosen"].map(|name| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let got = got.clone();
            thread::spawn(move || {
                for stream in listener.incoming() {
                    let mut stream = stream.unwrap();
                    let (mut head, mut byte) = (vec![], [0]);
                    while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap() == 1 {
                        head.push(byte[0]);
                    }
                    let head = String::from_utf8(head).unwrap();
                    let path = head.split(' ').nth(1).unwrap();
                    let key = match head.to_lowercase().contains("x-key: k-1\r\n") {
                        true => " k-1",
                        false => "",
                    };
                    got.lock().unwrap().push(format!("{name} {path}{key}"));
                    let answer = "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n";
                    stream.write_all(answer.as_bytes()).unwrap();
                }
            });
            port
        });
        let desk = Desk::new();
        let shop = Self { desk, ports, got };
        shop.version(SHOP, login, |_| ());
        let desk = &shop.desk;
        desk.does(&["runtime", "register", "shop", SHOP]);
        if login {
            let at = format!("http://127.0.0.1:{}", shop.ports[1]);
            let keys = desk.context(&json!({"credentials": {at: {"key": "k-1"}}}));
            desk.does(&["context", "set", "interface:shop", "api", &keys]);
        }
        let port = json!({"server": {"variables": {"port": shop.ports[1].to_string()}}});
        for operation in ["orders", "stock"] {
            let set = [
                "context",
                "set",
                "interface:shop",
                "api",
                "--operation",
                operation,
            ];
            desk.does(&[&set[..], &[&desk.context(&port)]].concat());
        }
        shop
    }
    fn version(&self, file: &str, login: bool, changes: impl Fn(&mut Value)) {
        let mut api = json!({
            "openapi": "3.1.1", "info": {"title": "Shop", "version": "1"},
            "servers": [{
                "url": "http://127.0.0.1:{port}",
                "variables": {"port": {"default": self.ports[0].to_string()}},
            }],
        });
        for path in ["/orders", "/stock", "/v2/orders", "/v2/stock"] {
            api["paths"][path] = json!({"get": {"responses": {"204": {"description": "done"}}}});
        }
        if login {
            let key = json!({"type": "apiKey", "in": "header", "name": "X-Key"});
            api["components"] = json!({"securitySchemes": {"key": key}});
            api["security"] = json!([{"key": []}]);
        }
        let mut obi = json!({
            "openbindings": "0.2.0", "operations": {}, "bindings": {},
            "sources": {"api": {"kind": "local.openapi-3.1.r3", "data": {"document": api}}},
        });
        for name in ["orders", "stock"] {
            obi["operations"][name] = json!({});
            obi["bindings"][name] = json!({
                "operation": name, "source": "api",
                "data": {"path": format!("/{name}"), "method": "get"},
            });
        }
        changes(&mut obi);
        self.desk.write(file, &obi.to_string());
    }
    /// What the servers got since the last look.
    fn got(&self) -> Vec<String> {
        std::mem::take(&mut *self.got.lock().unwrap())
    }
    /// The files of the context store that hold a key or a choice, or could.
    fn stored(&self) -> Vec<String> {
        let store = self.desk.at("config/contexts");
        let names = |dir: PathBuf| -> Vec<String> {
            let files = fs::read_dir(dir).into_iter().flatten();
            files
                .map(|file| file.unwrap())
                .filter(|file| file.file_type().unwrap().is_file())
                .map(|file| file.file_name().into_string().unwrap())
                .collect()
        };
        let mut names = [names(store.clone()), names(store.join("next"))].concat();
        names.retain(|name| name.starts_with(".ob-") || name.len() == 64);
        names
    }
    /// Moves what is stored to a store that asks a person, and says where the
    /// last of it is.
    fn asks(&self) -> PathBuf {
        fs::create_dir(self.desk.at("config/asks")).unwrap();
        let mut last = None;
        for id in self.stored() {
            let file = self.desk.at("config/contexts").join(&id);
            let record = self.desk.at("config/asks").join(&id);
            fs::copy(&file, &record).unwrap();
            fs::write(&file, "ob:asks:1\n").unwrap();
            last = Some(record);
        }
        last.unwrap()
    }
    /// Makes each record what Windows would have stored.
    fn encrypted(&self) {
        for id in self.stored() {
            let file = self.desk.at("config/contexts").join(&id);
            let sealed = crate::service::sealed_record(&fs::read(&file).unwrap());
            fs::write(&file, sealed.ok().unwrap()).unwrap();
        }
    }
    /// How often that store was asked.
    fn asked(&self) -> usize {
        let asked = fs::read_to_string(self.desk.at("config/asks/asked"));
        asked.unwrap_or_default().lines().count()
    }
    /// Runs ob, killed before a write, and says how it ended.
    fn killed(&self, at: usize, words: &[&str]) -> Left {
        let desk = &self.desk;
        desk.write("record/stop-at", &at.to_string());
        let left = desk.left(desk.ob(By::Itself, words).spawn().unwrap());
        fs::remove_file(desk.at("record/stop-at")).unwrap();
        left
    }
    /// The digest that accepts the document of a file.
    fn offered(&self, file: &str) -> String {
        let offered = self.desk.beside(&["runtime", "update", "shop", file], 3);
        let digest = offered.split_once("--accept ").unwrap().1;
        digest.split_whitespace().next().unwrap().to_owned()
    }
    fn orders(&self) -> (Option<i32>, Vec<String>) {
        let left = self
            .desk
            .left(self.desk.ob(By::Itself, &ORDERS).spawn().unwrap());
        (left.code, self.got())
    }
}
fn without_orders(obi: &mut Value) {
    for part in ["operations", "bindings"] {
        obi[part].as_object_mut().unwrap().remove("orders");
    }
}
fn at_other_paths(obi: &mut Value) {
    for name in ["orders", "stock"] {
        obi["bindings"][name]["data"]["path"] = json!(format!("/v2/{name}"));
    }
}
fn described_at_other_paths(obi: &mut Value) {
    at_other_paths(obi);
    described_otherwise(obi);
}
fn from_another_source(obi: &mut Value) {
    at_other_paths(obi);
    let sources = obi["sources"].as_object_mut().unwrap();
    let api = sources.remove("api").unwrap();
    sources.insert("api2".into(), api);
    for name in ["orders", "stock"] {
        obi["bindings"][name]["source"] = json!("api2");
    }
}
fn of_another_kind(obi: &mut Value) {
    obi["sources"]["api"]["kind"] = json!("a.tool");
}
fn described_otherwise(obi: &mut Value) {
    obi["sources"]["api"]["data"]["document"]["info"]["version"] = json!("2");
}

/// Whatever an update takes away, a call that began before it goes where the
/// person chose, with their sign-in. Without them it could go where nobody chose.
#[test]
fn an_open_call_goes_where_a_person_chose() {
    type Changes = fn(&mut Value);
    let updates: [&[Changes]; 6] = [
        &[described_otherwise],
        &[at_other_paths],
        &[without_orders],
        &[from_another_source],
        &[of_another_kind],
        // Two during one call.
        &[without_orders, described_otherwise],
    ];
    for login in [false, true] {
        for changes in updates {
            let shop = Shop::new(login);
            let left = shop.desk.held(&ORDERS, || {
                for change in changes {
                    shop.version("newer.obi.json", login, change);
                    shop.desk.updates("shop", "newer.obi.json");
                }
            });
            let sent = if login {
                "chosen /orders k-1"
            } else {
                "chosen /orders"
            };
            assert_eq!(
                (left.code, shop.got()),
                (Some(0), vec![sent.to_owned()]),
                "{left:?}"
            );
        }
        // A person who removes it, or a sign-in, means that nothing uses it.
        let shop = Shop::new(login);
        let remove = ["runtime", "remove", "shop"];
        let left = shop
            .desk
            .held(&ORDERS, || drop(shop.desk.beside(&remove, 0)));
        assert_eq!((left.code, shop.got().len()), (Some(2), 0), "{left:?}");
        let gone = "no interface is registered as interface:shop";
        assert!(left.err.contains(gone), "{left:?}");
    }
    // All of it, or the choice alone. A new choice in its place is used.
    let all = ["context", "remove", "interface:shop", "api"];
    for login in [false, true] {
        for remove in [&all[..], &[&all[..], &["--operation", "orders"]].concat()] {
            let shop = Shop::new(login);
            let left = shop
                .desk
                .held(&ORDERS, || drop(shop.desk.beside(remove, 0)));
            assert_eq!((left.code, shop.got().len()), (Some(3), 0), "{left:?}");
            let says = "what was stored for source api was removed while this call began, so the call was not sent";
            assert!(left.err.contains(says), "{left:?}");
        }
    }
    let shop = Shop::new(false);
    let port = json!({"server": {"variables": {"port": shop.ports[0].to_string()}}});
    let set = [
        "context",
        "set",
        "interface:shop",
        "api",
        "--operation",
        "orders",
    ];
    let port = shop.desk.context(&port);
    let set = [&set[..], &[&port]].concat();
    let left = shop.desk.held(&ORDERS, || drop(shop.desk.beside(&set, 0)));
    assert_eq!(
        (left.code, shop.got()),
        (Some(0), vec!["default /orders".to_owned()]),
        "{left:?}"
    );
}

/// What an ob that was killed left of a write goes with the next use of the
/// store, whichever document that is for.
#[test]
fn nothing_that_a_killed_ob_left_stays() {
    let shop = Shop::new(true);
    let before = shop.stored();
    let at = format!("http://127.0.0.1:{}", shop.ports[1]);
    let keys = shop
        .desk
        .context(&json!({"credentials": {at: {"key": "k-2"}}}));
    let left = shop.killed(1, &["context", "set", "interface:shop", "api", &keys]);
    assert_eq!(
        (left.code, shop.stored().len()),
        (ABORTED, before.len() + 1),
        "{left:?}"
    );
    shop.desk.beside(&["context", "list"], 0);
    assert_eq!(shop.stored(), before);

    // An update that was killed as it wrote, and then the removal.
    shop.version("newer.obi.json", true, described_otherwise);
    let digest = shop.offered("newer.obi.json");
    let update = [
        "runtime",
        "update",
        "shop",
        "newer.obi.json",
        "--accept",
        &digest,
    ];
    let left = shop.killed(1, &update);
    assert_eq!(
        (left.code, shop.stored().len()),
        (ABORTED, before.len() + 1),
        "{left:?}"
    );
    let remove = ["runtime", "remove", "shop"];
    shop.desk.beside(&remove, 0);
    assert_eq!(shop.stored(), [""; 0]);

    // A removal itself, once the registration is gone. Repeated, it finishes.
    let shop = Shop::new(true);
    assert_eq!(shop.killed(3, &remove).code, ABORTED);
    assert!(!shop.stored().is_empty());
    let again = shop.desk.beside(&remove, 0);
    let says =
        "already absent: interface shop. The context that a stopped removal had left is removed";
    assert_eq!(again.trim_end(), says);
    assert_eq!(shop.stored(), [""; 0]);
    assert_eq!(
        shop.desk.beside(&remove, 0).trim_end(),
        "already absent: interface shop"
    );

    // Of a file that was deleted by hand ob knows less. What it names works.
    let shop = Shop::new(true);
    fs::remove_file(shop.desk.at("config/interfaces/shop.obi")).unwrap();
    let again = shop.desk.beside(&remove, 0);
    assert!(
        again.contains("context is stored for a registration that is gone"),
        "{again}"
    );
    let named = again.split_once("hint: ob ").unwrap().1;
    let named = named.split_once(" removes it").unwrap().0;
    shop.desk.beside(&named.split(' ').collect::<Vec<_>>(), 0);
    assert_eq!(shop.stored(), [""; 0]);
}

/// Neither a write that was stopped nor one that was finished shows a login that
/// Windows encrypts, and the one that was stopped changes nothing.
#[test]
fn an_encrypted_login_is_replaced_or_stays() {
    let shop = Shop::new(true);
    let desk = &shop.desk;
    let read = |file: String| fs::read(desk.at("config/contexts").join(file)).unwrap();
    // The login names this address. It is long, so that encrypted bytes do not
    // hold it by chance, as they can hold two letters.
    let at = format!("http://127.0.0.1:{}", shop.ports[1]);
    let shows_it = |bytes: &[u8]| bytes.windows(at.len()).any(|it| it == at.as_bytes());
    assert!(shop.stored().into_iter().map(read).any(|it| shows_it(&it)));
    shop.encrypted();
    let used = (Some(0), vec!["chosen /orders k-1".to_owned()]);
    assert_eq!(shop.orders(), used);
    let keys = desk.context(&json!({"credentials": {&at: {"key": "k-2"}}}));
    let set = ["context", "set", "interface:shop", "api", &keys];
    let shows_none = || {
        for bytes in shop.stored().into_iter().map(read) {
            assert!(bytes.starts_with(b"ob:windows-dpapi:1\n"));
            assert!(!shows_it(&bytes));
        }
    };
    assert_eq!(shop.killed(1, &set).code, ABORTED);
    assert_eq!(shop.stored().len(), 2);
    shows_none();
    assert_eq!(shop.orders(), used);
    desk.does(&set);
    shows_none();
    assert_eq!(shop.stored().len(), 1);
    assert_eq!(shop.orders(), (Some(0), vec!["chosen /orders".to_owned()]));
}

/// A store that asks a person is used only by a command that may ask. What a
/// killed update left there waits for one, and is not lost with a next update.
#[test]
fn what_a_killed_ob_left_makes_no_quiet_command_ask() {
    for again in [false, true] {
        let shop = Shop::new(true);
        let desk = &shop.desk;
        shop.asks();
        shop.version("newer.obi.json", true, described_at_other_paths);
        let digest = shop.offered("newer.obi.json");
        let update = [
            "runtime",
            "update",
            "shop",
            "newer.obi.json",
            "--accept",
            &digest,
        ];
        // The document is saved, and the store was not asked again yet.
        assert_eq!(shop.killed(4, &update).code, ABORTED);
        assert!(desk.at("config/contexts/next").exists());

        // What an update would do is said without a question.
        shop.version("newest.obi.json", true, |obi| {
            described_at_other_paths(obi);
            obi["description"] = "The newest.".into();
        });
        let asked = || fs::read_to_string(desk.at("config/asks/asked")).unwrap();
        let before = asked();
        let digest = shop.offered("newest.obi.json");
        assert_eq!(asked(), before);
        assert!(desk.at("config/contexts/next").exists());

        if again {
            let update = [
                "runtime",
                "update",
                "shop",
                "newest.obi.json",
                "--accept",
                &digest,
            ];
            desk.beside(&update, 0);
        }
        assert_eq!(
            shop.orders(),
            (Some(0), vec!["chosen /v2/orders k-1".to_owned()])
        );
        assert!(!desk.at("config/contexts/next").exists());
    }
}

/// What is stored for another document may be of use to a call that has nothing
/// of its own. ob says so where it knows, and asks nobody to find it out.
#[test]
fn a_call_asks_for_no_sign_in_of_another_document() {
    // The last: other users can read what names the store, as in a copied folder.
    for (asks, open) in [(false, false), (true, false), (true, true)] {
        let shop = Shop::new(true);
        let desk = &shop.desk;
        let at = format!("http://127.0.0.1:{}", shop.ports[0]);
        let keys = json!({"credentials": {at: {"key": "k-1"}}});
        let post = |obi: &mut Value| {
            let paths = &mut obi["sources"]["api"]["data"]["document"]["paths"];
            paths["/orders"]["post"] = paths["/orders"]["get"].clone();
            obi["bindings"]["orders"]["data"]["method"] = json!("post");
        };
        for login in [false, true] {
            let file = if login {
                "login.obi.json"
            } else {
                "open.obi.json"
            };
            shop.version(file, login, post);
            fs::copy(desk.at(file), desk.at(&format!("copy-{file}"))).unwrap();
            let port = json!({"server": {"variables": {"port": shop.ports[0].to_string()}}});
            let value = desk.context(if login { &keys } else { &port });
            let set = ["context", "set", file, "api"];
            let one = ["--operation", "orders"];
            desk.does(&[&set[..], if login { &[] } else { &one }, &[&value]].concat());
        }
        if asks {
            shop.asks();
        }
        for id in shop.stored().iter().filter(|_| open) {
            let file = desk.at("config/contexts").join(id);
            let mut opens = Command::new(if cfg!(windows) { "icacls" } else { "chmod" });
            match cfg!(windows) {
                true => opens.arg(file).args(["/grant", "*S-1-1-0:(R)"]),
                false => opens.arg("644").arg(file),
            };
            assert!(opens.output().unwrap().status.success());
        }
        for (file, code, sent, says) in [
            (
                "copy-open.obi.json",
                Some(0),
                &["default /orders"][..],
                "Context for this entry is stored for open.obi.json.",
            ),
            (
                "copy-login.obi.json",
                Some(3),
                &[],
                "context for this entry is stored for login.obi.json.",
            ),
        ] {
            let call = ["invoke", file, "orders", "--no-input"];
            let left = desk.left(desk.ob(By::Itself, &call).spawn().unwrap());
            let got = shop.got();
            let got: Vec<_> = got.iter().map(String::as_str).collect();
            assert_eq!((left.code, &got[..]), (code, sent), "{left:?}");
            assert_eq!(left.err.contains(says), !asks, "{left:?}");
            assert_eq!(shop.asked(), 0, "{left:?}");
        }
    }
}

/// A store that asks a person can take as long as they do. A call says that it
/// waits, and its deadline or a signal ends the wait.
#[test]
fn a_call_says_that_it_waits_for_a_store_that_asks() {
    const SAYS: &str = "waiting: the store that asks may be asking in a window\n";
    const HINT: &str = "hint: the store that asks may be asking in a window. Run again and answer it, or give --context @FILE";
    let begun = |timeout: &[&str]| {
        let shop = Shop::new(true);
        shop.asks();
        shop.desk.write("config/asks/open", "");
        let words = [&ORDERS[..4], timeout].concat();
        let mut call = shop.desk.ob_with_ctrl_c(By::Itself, &words);
        let call = call.spawn().unwrap();
        wait(|| shop.asked() == 1);
        (shop, call)
    };
    let (shop, call) = begun(&[]);
    thread::sleep(Duration::from_millis(600));
    fs::remove_file(shop.desk.at("config/asks/open")).unwrap();
    let left = shop.desk.left(call);
    let sent = vec!["chosen /orders k-1".to_owned()];
    assert_eq!((left.code, shop.got()), (Some(0), sent), "{left:?}");
    assert_eq!(left.err.matches(SAYS).count(), 1, "{left:?}");

    let (shop, call) = begun(&["--timeout", "3s"]);
    let left = shop.desk.left(call);
    assert_eq!((left.code, shop.got().len()), (Some(2), 0), "{left:?}");
    assert_eq!(left.err.matches(SAYS).count(), 1, "{left:?}");
    let says = "the 3s deadline passed while waiting for the store that asks; the call was not sent (ERR_CONTEXT_LOCKED)";
    assert!(left.err.contains(says), "{left:?}");
    assert!(left.err.contains(HINT), "{left:?}");

    let (shop, call) = begun(&[]);
    shop.desk.press_ctrl_c(&call);
    let left = shop.desk.left(call);
    assert_eq!((left.code, shop.got().len()), (Some(130), 0), "{left:?}");
    assert!(left.err.contains("cancelled by SIGINT"), "{left:?}");
}

/// In a graph, the person hears which step waits, once, also when the limit ends it.
#[test]
fn a_step_says_that_it_waits_for_a_store_that_asks() {
    const WHAT: &str = "the store that asks may be asking in a window";
    let begun = |timeout: &str| {
        let shop = Shop::new(true);
        let desk = &shop.desk;
        shop.version("graph.obi.json", true, |obi| {
            obi["operations"]["all"] = json!({});
            obi["sources"]["graphs"] = json!({"kind": "local.operation-graph.r1"});
            obi["bindings"]["all.graph"] = json!({"operation": "all", "source": "graphs", "data": {
                "nodes": {"get": "orders"}, "edges": [["$input", "get"], ["get", "$output"]]
            }});
        });
        desk.does(&["runtime", "register", "all", "graph.obi.json"]);
        let port = shop.ports[1];
        let context = desk.context(&json!({
            "credentials": {format!("http://127.0.0.1:{port}"): {"key": "k-1"}},
        }));
        desk.does(&["context", "set", "interface:all", "api", &context]);
        let port = json!({"server": {"variables": {"port": port.to_string()}}});
        let set = [
            "context",
            "set",
            "interface:all",
            "api",
            "--operation",
            "orders",
        ];
        desk.does(&[&set[..], &[&desk.context(&port)]].concat());
        shop.asks();
        shop.desk.write("config/asks/open", "");
        let words = [
            "invoke",
            "interface:all",
            "all",
            "--no-input",
            "--timeout",
            timeout,
            "-F",
            "json",
        ];
        let call = shop.desk.ob(By::Itself, &words).spawn().unwrap();
        wait(|| shop.asked() >= 1);
        (shop, call)
    };
    let says = format!(": waiting: {WHAT}\n");
    let (shop, call) = begun("60s");
    thread::sleep(Duration::from_millis(600));
    fs::remove_file(shop.desk.at("config/asks/open")).unwrap();
    let left = shop.desk.left(call);
    assert_eq!(left.code, Some(0), "{left:?}");
    assert_eq!(shop.got(), ["chosen /orders k-1"], "{left:?}");
    assert!(
        (1..=2).contains(&left.err.matches(&says).count()),
        "{left:?}"
    );
    assert!(
        left.err.contains("\"get\": waiting") || left.err.contains("\"orders\": waiting"),
        "{left:?}"
    );
    assert!(!left.out.contains("waiting"), "{left:?}");

    let (shop, call) = begun("3s");
    let left = shop.desk.left(call);
    assert_eq!((left.code, shop.got().len()), (Some(2), 0), "{left:?}");
    let report = left.err.lines().find(|line| line.starts_with('{'));
    let report: Value = serde_json::from_str(report.unwrap()).unwrap();
    assert_eq!(report["code"], "ERR_CANCELLED", "{left:?}");
    assert_eq!(report["mayHaveTakenEffect"], false, "{left:?}");
    assert_eq!(report["graph"]["cause"], "cancelled", "{left:?}");
    let details = report["details"].to_string();
    assert!(details.contains(WHAT), "{left:?}");
    assert!(details.contains("Its call was not sent"), "{left:?}");
}

/// What a person stores next is added to what a killed update left waiting,
/// not to what was there before.
#[test]
fn what_is_stored_next_is_added_to_what_waits() {
    let set = ["context", "set", "interface:shop", "api"];
    for how in [&["--operation", "orders"][..], &["--all-operations"], &[]] {
        let shop = Shop::new(true);
        let desk = &shop.desk;
        shop.asks();
        shop.version("newer.obi.json", true, described_at_other_paths);
        let digest = shop.offered("newer.obi.json");
        let update = [
            "runtime",
            "update",
            "shop",
            "newer.obi.json",
            "--accept",
            &digest,
        ];
        assert_eq!(shop.killed(4, &update).code, ABORTED);
        assert!(desk.at("config/contexts/next").exists());

        let port = json!({"server": {"variables": {"port": shop.ports[1].to_string()}}});
        let at = format!("http://127.0.0.1:{}", shop.ports[1]);
        let keys = json!({"credentials": {at: {"key": "k-1"}}});
        let value = desk.context(if how.is_empty() { &keys } else { &port });
        desk.beside(&[&set[..], how, &[&value]].concat(), 0);
        let new = (Some(0), vec!["chosen /v2/orders k-1".to_owned()]);
        assert_eq!(shop.orders(), new, "{how:?}");
    }
}

/// An update that was killed before it saved leaves a copy of what was stored.
/// It goes when the person removes the sign-in or a choice.
#[test]
fn a_removed_sign_in_leaves_no_copy_of_a_killed_update() {
    for how in [&[][..], &["--operation", "orders"]] {
        let shop = Shop::new(true);
        let desk = &shop.desk;
        shop.asks();
        shop.version("newer.obi.json", true, described_at_other_paths);
        let digest = shop.offered("newer.obi.json");
        let update = [
            "runtime",
            "update",
            "shop",
            "newer.obi.json",
            "--accept",
            &digest,
        ];
        assert_eq!(shop.killed(3, &update).code, ABORTED);
        assert!(desk.at("config/contexts/next").exists());
        let was = (Some(0), vec!["chosen /orders k-1".to_owned()]);
        assert_eq!(shop.orders(), was);

        let remove = ["context", "remove", "interface:shop", "api"];
        desk.beside(&[&remove[..], how].concat(), 0);
        assert!(!desk.at("config/contexts/next").exists(), "{how:?}");
        let left = (fs::read_dir(desk.at("config/asks")).unwrap())
            .map(|file| fs::read_to_string(file.unwrap().path()).unwrap())
            .filter(|text| text.contains("k-1"));
        assert_eq!(left.count(), how.len() / 2, "{how:?}");
    }
}

/// A login of several long tokens can be larger than what such a store holds in
/// one record. It is stored whole or refused, also in a preview, and
/// what was there stays.
#[test]
fn a_store_of_little_room_keeps_a_whole_login_or_refuses_it() {
    let shop = Shop::new(true);
    let desk = &shop.desk;
    let record = shop.asks();
    let text = || fs::read_to_string(&record).unwrap();
    let set = |letters: usize, rest: &[&str], code: i32| {
        let at = format!("http://127.0.0.1:{}", shop.ports[1]);
        // As an access, a refresh and an identity token would share the room.
        let long = "t".repeat(letters - 1600);
        let tokens = json!({"key": long, "other": "u".repeat(800), "third": "v".repeat(800)});
        let value = desk.context(&json!({"credentials": {at: tokens}}));
        let words = [&["context", "set", "interface:shop", "api", &value], rest].concat();
        desk.beside(&words, code)
    };
    set(1700, &[], 0);
    let room = 1700 + 8192 - text().len();
    set(room, &["--dry-run"], 0);
    set(room, &[], 0);
    let full = text();
    assert_eq!(full.len(), 8192);
    for rest in [&["--dry-run"][..], &[]] {
        let err = set(room + 1, rest, 2);
        let says = "with it the record would take 8193 bytes, and the store that asks holds at most 8192 in one";
        assert!(err.contains(says), "{err}");
        assert!(
            err.contains("hint: give it to each call with --context @FILE"),
            "{err}"
        );
        assert_eq!(text(), full);
    }
    // Longer than the port that is stored as the choice for stock.
    let port = "1".repeat(20);
    let choice = desk.context(&json!({"server": {"variables": {"port": port}}}));
    let one = [
        "context",
        "set",
        "interface:shop",
        "api",
        "--operation",
        "stock",
    ];
    for rest in [&["--dry-run"][..], &[]] {
        let err = desk.beside(&[&one[..], &[&choice], rest].concat(), 2);
        assert!(err.contains("holds at most 8192 in one"), "{err}");
        assert_eq!(text(), full);
    }
    assert_eq!(shop.orders().0, Some(0));
}

/// A record that waits for a version is 33 bytes longer. An update for which
/// a system's store has no room is refused, and changes nothing.
#[test]
fn an_update_fits_a_store_of_little_room_or_changes_nothing() {
    for (spare, fits) in [(33, true), (32, false)] {
        let shop = Shop::new(true);
        let desk = &shop.desk;
        let record = shop.asks();
        let text = fs::read_to_string(&record).unwrap();
        let longer = "1".repeat(8192 - spare - text.len());
        let bytes = text.replacen("\"k-1", &format!("\"k-1{longer}"), 1);
        fs::write(&record, &bytes).unwrap();
        shop.version("newer.obi.json", true, described_at_other_paths);
        let digest = shop.offered("newer.obi.json");
        let update = [
            "runtime",
            "update",
            "shop",
            "newer.obi.json",
            "--accept",
            &digest,
        ];
        let left = desk.left(desk.ob(By::Itself, &update).spawn().unwrap());
        assert_eq!(left.code == Some(0), fits, "{left:?}");
        let (_, got) = shop.orders();
        assert_eq!(
            got,
            [if fits {
                "chosen /v2/orders"
            } else {
                "chosen /orders"
            }]
        );
        if !fits {
            assert!(left.err.contains("holds at most 8192"), "{left:?}");
            assert_eq!(fs::read_to_string(&record).unwrap(), bytes);
        }
    }
}

/// What an update wrote and ob cannot read concerns its own source alone. ob
/// says so there and in a list, and deletes nothing by itself.
#[test]
fn an_unreadable_record_concerns_its_own_source_alone() {
    let newer = r#"{"version":2,"document":"","source":"api"}"#;
    for (text, removes) in [("{broken", true), (newer, false)] {
        let shop = Shop::new(false);
        let desk = &shop.desk;
        desk.does(&["runtime", "register", "other", SHOP]);
        let port = json!({"server": {"variables": {"port": shop.ports[1].to_string()}}});
        let port = desk.context(&port);
        let set = |of: &str| {
            let set = ["context", "set", of, "api", "--operation", "orders", &port];
            desk.beside(&set, 0);
        };
        set("interface:other");
        shop.version("newer.obi.json", false, described_at_other_paths);
        let digest = shop.offered("newer.obi.json");
        let update = [
            "runtime",
            "update",
            "shop",
            "newer.obi.json",
            "--accept",
            &digest,
        ];
        // The document is saved, and what goes with it is not in place yet.
        assert_eq!(shop.killed(3, &update).code, ABORTED);
        let next = fs::read_dir(desk.at("config/contexts/next")).unwrap();
        let next: Vec<_> = (next.map(|file| file.unwrap().path()))
            .filter(|path| path.file_name().unwrap().len() == 64)
            .collect();
        let [record] = &next[..] else {
            panic!("{next:?}")
        };
        fs::write(record, text).unwrap();

        let left = desk.left(desk.ob(By::Itself, &ORDERS).spawn().unwrap());
        assert!(left.code != Some(0) && shop.got().is_empty(), "{left:?}");
        assert!(
            left.err
                .contains("cannot read the context stored for interface:shop api"),
            "{left:?}"
        );
        // Everything else goes on, and one that began before an update too.
        let others = ["invoke", "interface:other", "orders", "--no-input", "--"];
        let chosen = |left: Left| {
            assert_eq!(
                (left.code, shop.got()),
                (Some(0), vec!["chosen /orders".to_owned()]),
                "{left:?}"
            );
        };
        chosen(desk.left(desk.ob(By::Itself, &others).spawn().unwrap()));
        chosen(desk.held(&others, || desk.updates("other", "newer.obi.json")));
        set(SHOP);
        let list = desk.beside(&["context", "list"], 0);
        assert_eq!(list.matches("cannot read").count(), 1, "{list}");
        assert!(record.exists());
        if removes {
            assert!(
                left.err
                    .contains("ob context remove interface:shop api removes it"),
                "{left:?}"
            );
            desk.beside(&["context", "remove", "interface:shop", "api"], 0);
            assert_eq!(
                shop.orders(),
                (Some(0), vec!["default /v2/orders".to_owned()])
            );
            assert!(!record.exists());
        } else {
            assert!(left.err.contains("use the ob that wrote it"), "{left:?}");
        }
    }
}

/// An update between the two things that a call reads as it begins, and the call
/// begins again: wholly the new one.
#[test]
fn a_call_begins_with_a_version_and_what_is_stored_for_it() {
    for (changes, code, sent) in [
        (
            at_other_paths as fn(&mut Value),
            0,
            &["chosen /v2/orders k-1"][..],
        ),
        (without_orders, 2, &[]),
    ] {
        let shop = Shop::new(true);
        shop.version("newer.obi.json", true, changes);
        let update = || shop.desk.updates("shop", "newer.obi.json");
        let left = shop.desk.held_at("hold-begin", &ORDERS, update);
        assert_eq!(
            (left.code, &*shop.got()),
            (
                Some(code),
                &*sent.iter().map(|it| (*it).to_owned()).collect::<Vec<_>>()
            ),
            "{left:?}"
        );
    }
}

/// An operation that an update removes and a later one brings back is a new one:
/// it is called, and finds no choice from before.
#[test]
fn an_operation_that_comes_back_has_no_choice() {
    let shop = Shop::new(false);
    shop.version("newer.obi.json", false, without_orders);
    shop.desk.updates("shop", "newer.obi.json");
    shop.desk.updates("shop", SHOP);
    for _ in 0..2 {
        assert_eq!(shop.orders(), (Some(0), vec!["default /orders".to_owned()]));
    }
}

/// An ob that is killed before any of its writes leaves the old version with all
/// it had, or the new one with all that it keeps. Nothing of the old one comes
/// back with a later update.
#[test]
fn a_change_that_is_killed_has_happened_or_has_not() {
    let sent = |what: &str| (Some(0), vec![what.to_owned()]);
    let old = sent("chosen /orders");
    let absent = (Some(2), vec![]);
    for (encrypted, (changes, new)) in [false, true].into_iter().flat_map(|it| {
        [
            (Some(without_orders as fn(&mut Value)), absent.clone()),
            (Some(described_at_other_paths), sent("chosen /v2/orders")),
            (Some(from_another_source), sent("default /v2/orders")),
            (None, absent.clone()),
        ]
        .map(|case| (it, case))
    }) {
        let (mut before, mut after) = (0, 0);
        for at in 1.. {
            let shop = Shop::new(false);
            if encrypted {
                shop.encrypted();
            }
            let desk = &shop.desk;
            let digest = changes.map(|changes| {
                shop.version("newer.obi.json", false, changes);
                shop.offered("newer.obi.json")
            });
            let words = match &digest {
                Some(digest) => vec![
                    "runtime",
                    "update",
                    "shop",
                    "newer.obi.json",
                    "--accept",
                    digest,
                ],
                None => vec!["runtime", "remove", "shop"],
            };
            let left = shop.killed(at, &words);
            let now = shop.orders();
            assert_eq!(shop.orders(), now);
            // The next use of the store finishes it.
            desk.beside(&["context", "list"], 0);
            let stored = shop.stored();
            assert!(stored.iter().all(|file| file.len() == 64), "{stored:?}");
            assert!(!desk.at("config/contexts/next").exists());
            if changes.is_none() && now == new {
                assert_eq!(stored, [""; 0], "killed before write {at}");
            }
            if left.code == Some(0) {
                assert_eq!(now, new);
                break;
            }
            assert_eq!(left.code, ABORTED, "{left:?}");
            if now == old {
                before += 1;
            } else {
                assert_eq!(now, new, "killed before write {at}");
                after += 1;
            }
            if now == new && new.0 == Some(2) && changes.is_some() {
                desk.updates("shop", SHOP);
                assert_eq!(shop.orders(), sent("default /orders"));
            }
        }
        assert!(before > 0 && after > 0, "{before} {after}");
    }
}

/// A sign-in that a person removes while ob asks whether a program may run is
/// not used by the yes.
#[test]
fn a_yes_uses_no_sign_in_that_is_gone() {
    for removes in [false, true] {
        let desk = Desk::two();
        let url = serve(acme().to_string());
        desk.does(&["runtime", "remove", "one"]);
        desk.does(&["runtime", "register", "one", &url, "--at", "one"]);
        desk.signs_in("one", &json!({"ACCOUNT": "ACCOUNT-one"}));
        let remove = [
            desk.file("own/ob").display().to_string(),
            "context".into(),
            if removes { "remove" } else { "list" }.into(),
            "interface:one".into(),
            if removes { "tool" } else { "-Fjson" }.into(),
        ];
        let steps = json!([["Run it? [y/N] ", {"run": remove, "reply": "y"}]]);
        let done = Command::new(python())
            .arg(support(programs::TERMINAL))
            .arg(desk.file("own/ob"))
            .args(["one", "list"])
            .env("PATH", desk.search_path())
            .env("OB_SERVICE_TTY_COLUMNS", "1000")
            .env("OB_CONFIG_DIR", desk.at("config"))
            .env("OB_SERVICE_TTY_STEPS", steps.to_string())
            .output()
            .unwrap();
        let ran = fs::read_to_string(desk.at("record/starts"))
            .unwrap()
            .contains("own/acme");
        let err = String::from_utf8(done.stderr).unwrap();
        assert_eq!(
            (done.status.code(), ran),
            if removes {
                (Some(3), false)
            } else {
                (Some(0), true)
            },
            "{err}"
        );
        assert_eq!(
            err.contains("was removed while ob asked, so the program was not run"),
            removes,
            "{err}"
        );
    }
}

/// Where ob could not read the document, it could not read the words after the
/// command either. The call ends with that, also once the record is repaired,
/// and never runs without them.
#[test]
fn a_call_never_runs_without_the_words_it_was_given() {
    let desk = Desk::two();
    let record = desk.at("config/interfaces/one.obi");
    let whole = fs::read(&record).unwrap();
    for words in [
        &["one", "list", "--word", "only-this"][..],
        &["invoke", "interface:one", "list"],
    ] {
        fs::write(&record, [&whole[..], b" "].concat()).unwrap();
        let left = desk.held(words, || fs::write(&record, &whole).unwrap());
        assert_eq!((left.code, &*left.out), (Some(2), ""), "{left:?}");
        assert_eq!(left.starts, [""; 0], "{left:?}");
        assert!(left.err.contains("cannot read interface:one"), "{left:?}");
    }
}

/// A program of an interface that a person has not agreed to does not start, by
/// whatever way the call came, and the call that asked cannot agree for them.
#[test]
fn a_registered_command_asks_for_itself() {
    let desk = Desk::two();
    let url = serve(acme().to_string());
    desk.does(&["runtime", "remove", "one"]);
    desk.does(&["runtime", "register", "one", &url, "--at", "one"]);
    for more in [&[][..], &["--yes"]] {
        let ended = desk.same(CALLER, &[&["one.list"][..], more].concat(), 1);
        assert_eq!((ended.code, &*ended.out), (Some(1), ""), "{ended:?}");
        assert_eq!(ended.starts, [""; 0], "{ended:?}");
        assert!(ended.err.contains("was not allowed to run"), "{ended:?}");
    }
}

/// Two commands that ob would not have accepted together lead nowhere.
#[test]
fn words_that_lead_to_two_commands_lead_to_none() {
    let desk = Desk::two();
    let list = ["one.list"];
    desk.same(CALLER, &list, 1);
    // A record made beside the others, as a copied folder would hold it.
    let other = desk.at("other");
    let mut register = desk.ob(
        By::Itself,
        &[
            "runtime",
            "register",
            "zwei",
            "acme.obi.json",
            "--at",
            "one",
        ],
    );
    let done = desk.left(register.env("OB_CONFIG_DIR", &other).spawn().unwrap());
    assert_eq!(done.code, Some(0), "{done:?}");
    fs::copy(
        other.join("interfaces/zwei.obi"),
        desk.at("config/interfaces/zwei.obi"),
    )
    .unwrap();
    let process = desk.call(By::Process, CALLER, &list);
    let itself = desk.call(By::Itself, CALLER, &list);
    for ended in [&process, &itself] {
        assert_eq!(
            (ended.runs.len(), &*ended.starts),
            (0, &["own/ob".to_owned()][..])
        );
        assert!(ended.err.contains("so ob runs neither"), "{ended:?}");
    }
    assert_eq!(itself.apart_from_delivery(), process.apart_from_delivery());
}

/// A command that writes more than its caller takes is stopped there.
#[test]
fn a_value_over_the_limit_ends_a_call_either_way() {
    // As long as one output can be. ob adds the end of the line.
    let most = ob_tool::Limits::default().output;
    let value = format!("\"{}\"", "x".repeat(most - 2));
    ends_for_too_much("one.list", &value, false);
}

#[test]
fn lines_over_the_limit_end_a_call_either_way() {
    ends_for_too_much("one.whole", &too_many_lines(), false);
}

/// The program that the command runs at that moment is stopped with it.
#[test]
fn a_program_that_goes_on_ends_with_too_much_output_either_way() {
    ends_for_too_much("one.whole", &too_many_lines(), true);
}

fn too_many_lines() -> String {
    let line = format!("\"{}\"\n", "x".repeat(100_000));
    line.repeat(ob_tool::Limits::default().output / 100_000 + 50)
}

/// Runs a program that writes the file `too-much`. It may leave its mark in `ticks`
/// for as long as it runs.
fn ends_for_too_much(operation: &str, too_much: &str, ticks: bool) {
    let desk = Desk::two();
    desk.write("too-much", too_much);
    desk.script("own/acme", Does::Gives { ticks });
    let marks = desk.at("ticks");
    let count = || fs::read_to_string(&marks).map_or(0, |all| all.lines().count());
    for more in [&[][..], &["-F", "json"]] {
        let mut ends = Vec::new();
        for (by, way) in [(By::Process, "process"), (By::Itself, "memory")] {
            let _ = fs::remove_file(&marks);
            let ended = desk.call(by, CALLER, &[&[operation][..], more].concat());
            assert_eq!(
                (ended.code, &*ended.out),
                (Some(1), ""),
                "{by:?}: {ended:?}"
            );
            let why = "was stopped because it wrote too much output";
            assert!(ended.err.contains(why), "{by:?}: {ended:?}");
            let started = ended.starts.iter().filter(|file| *file == "own/acme");
            assert_eq!(started.count(), 1, "{by:?}: {ended:?}");
            let ticked = count();
            assert_eq!(ticked > 0, ticks, "{by:?}");
            thread::sleep(Duration::from_millis(200));
            assert_eq!(count(), ticked, "{by:?}: its program went on");
            assert_eq!(ended.by(), [way]);
            ends.push(ended.apart_from_delivery());
        }
        assert_eq!(ends[0], ends[1]);
    }
}

/// Two runs at once each go on while the other does, and either is stopped with
/// the other in the middle, though one thread asks for both.
#[test]
fn two_runs_at_once_go_on_side_by_side_either_way() {
    let desk = Desk::two();
    let other = |name: &str| if name == "one" { "two" } else { "one" };
    for name in ["one", "two"] {
        let environment = json!({
            "ACCOUNT": format!("ACCOUNT-{name}"),
            "OTHER": format!("ACCOUNT-{}", other(name)),
            "LINES_TO_GIVE": "100000",
            "PAD": "x".repeat(1000),
        });
        desk.signs_in(name, &environment);
    }
    for by in [By::Process, By::Itself] {
        for (act, expected) in [
            (
                "meet",
                r#"((Exit(0), "{\"met\":\"ACCOUNT-two\"}\n"), (Exit(0), "{\"met\":\"ACCOUNT-one\"}\n"))"#,
            ),
            ("stop", r#"(Exit(0), "{\"met\":\"ACCOUNT-two\"}\n")"#),
        ] {
            for file in [
                "met-ACCOUNT-one",
                "met-ACCOUNT-two",
                "from-one",
                "from-two",
                "fed",
            ] {
                let _ = fs::remove_file(desk.at("record").join(file));
            }
            let begun = Instant::now();
            let ended = desk.left(desk.ob(by, &[PAIR, "two", act]).spawn().unwrap());
            assert_eq!(ended.code, Some(0), "{by:?} {act}: {ended:?}");
            assert_eq!(ended.out.trim_end(), expected, "{by:?} {act}: {ended:?}");
            let (way, starts) = match by {
                By::Process => ("process", 2),
                By::Itself => ("memory", 0),
            };
            assert_eq!((ended.by(), ended.starts_of_ob()), (vec![way; 2], starts));
            assert!(begun.elapsed() < Duration::from_secs(8), "{by:?} {act}");
        }
    }
}

/// A call that comes back to itself ends at the same depth, whichever way each
/// step went.
#[test]
fn calls_in_a_circle_end_at_one_depth_over_both_ways() {
    let desk = Desk::two();
    let own = |name: &str, next: &str| {
        let mut document = caller();
        document["operations"] = json!({"again": {}});
        document["bindings"] = json!({"again.ob": {
            "operation": "again", "source": "ob", "data": {"command": format!("{next} again")}
        }});
        desk.write("circle.obi.json", &document.to_string());
        desk.does(&["runtime", "register", name, "circle.obi.json", "--at", name]);
    };
    own("circle", "round");
    own("round", "circle");
    let deepest = |ended: &Left, by: &[&str]| {
        assert_eq!(ended.by(), by, "{ended:?}");
        assert!(ended.err.contains("already inside 8 others"), "{ended:?}");
        assert_eq!(ended.code, Some(1), "{ended:?}");
    };
    let process = desk.call(By::Process, CALLER, &["circle.again"]);
    deepest(&process, &["process"; 8]);
    assert_eq!(process.starts_of_ob(), 8);
    let itself = desk.call(By::Itself, CALLER, &["circle.again"]);
    deepest(&itself, &["memory"; 8]);
    assert_eq!(itself.starts_of_ob(), 0);
    // With variables of its own, every other step needs a process.
    let environment = json!({"PATH": desk.path.to_str(), "OB_CONFIG_DIR": desk.at("config")});
    let context = desk.context(&json!({"environment": environment}));
    desk.does(&["context", "set", "interface:circle", "ob", &context]);
    let mixed = desk.call(By::Itself, CALLER, &["circle.again"]);
    deepest(&mixed, &["memory", "process"].repeat(4));
    assert_eq!(mixed.starts_of_ob(), 4);
}

/// A command of a file is a process of its own, as `ob invoke` with a file is, and
/// one that comes back to itself ends at the same depth.
#[test]
fn a_command_of_a_file_is_a_process_and_its_circle_ends() {
    let desk = Desk::two();
    let document = |words: &str, usage: &str| {
        json!({
            "openbindings": "0.2.0", "operations": {"again": {}},
            "sources": {"ob": {"kind": "local.usage-7.7.r1", "data": {
                "document": format!("name \"ob\"\nbin \"ob\"\n{usage}")
            }}},
            "bindings": {"again.ob": {
                "operation": "again", "source": "ob", "data": {"command": words}
            }}
        })
    };
    let below = |above: &str, name: &str| {
        format!("cmd \"{above}\" {{ cmd \"{name}\" {{ output \"json\" framing=\"json\"; }}; }}\n")
    };
    let one = document("acme.obi.json list", &below("acme.obi.json", "list"));
    desk.write("one.obi.json", &one.to_string());
    let circle = document("circle.obi.json again", &below("circle.obi.json", "again"));
    desk.write("circle.obi.json", &circle.to_string());
    for by in [By::Process, By::Itself] {
        let ended = desk.call(by, "one.obi.json", &["again"]);
        assert_eq!(
            (ended.code, ended.starts_of_ob()),
            (Some(0), 1),
            "{ended:?}"
        );
        let ended = desk.call(by, "circle.obi.json", &["again"]);
        assert_eq!(
            (ended.code, ended.starts_of_ob()),
            (Some(1), 8),
            "{ended:?}"
        );
        assert!(ended.err.contains("already inside 8 others"), "{ended:?}");
    }
}

/// A command of an address is a process too, for a call, a step of a graph and
/// --preflight. ob contacts nothing to find that out: the process fetches the
/// document once and calls its operation once.
#[test]
fn a_command_of_an_address_is_fetched_by_its_own_process_alone() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    };
    let desk = Desk::two();
    let requests = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    // Each path gives the document, so its operation answers with it.
    let served = json!({
        "openbindings": "0.2.0", "operations": {"show": {}},
        "sources": {"api": {"kind": openbindings_openapi::KIND_31, "data": {"document": {
            "openapi": "3.1.0", "info": {"title": "T", "version": "1"},
            "servers": [{"url": origin}],
            "paths": {"/show": {"get": {"responses": {"200": {
                "description": "Done", "content": {"application/json": {"schema": {}}}
            }}}}}
        }}}},
        "bindings": {"show.api": {
            "operation": "show", "source": "api", "data": {"path": "/show", "method": "get"}
        }}
    });
    let count = requests.clone();
    serve_on(listener, served.to_string(), move || {
        count.fetch_add(1, SeqCst);
    });
    let url = format!("{origin}/t.json");
    let usage = format!(
        "name \"ob\"\nbin \"ob\"\ncmd \"{url}\" {{ cmd \"show\" {{ output \"json\" framing=\"json\"; }}; }}\n"
    );
    let document = json!({
        "openbindings": "0.2.0", "operations": {"again": {}, "steps": {}},
        "sources": {
            "ob": {"kind": "local.usage-7.7.r1", "data": {"document": usage}},
            "graphs": {"kind": "local.operation-graph.r1"}
        },
        "bindings": {
            "again.ob": {
                "operation": "again", "source": "ob", "data": {"command": format!("{url} show")}
            },
            "steps.graph": {"operation": "steps", "source": "graphs", "data": {
                "nodes": {"one": "again"}, "edges": [["$input", "one"], ["one", "$output"]]
            }}
        }
    });
    desk.write("nested.obi.json", &document.to_string());
    for operation in ["again", "steps"] {
        for by in [By::Process, By::Itself] {
            let ended = desk.call(by, "nested.obi.json", &[operation, "--preflight"]);
            assert!(matches!(ended.code, Some(0 | 4)), "{ended:?}");
            assert_eq!((ended.starts_of_ob(), requests.load(SeqCst)), (0, 0));
            let ended = desk.call(by, "nested.obi.json", &[operation]);
            assert_eq!(
                (ended.code, ended.starts_of_ob()),
                (Some(0), 1),
                "{ended:?}"
            );
            let out: Value = serde_json::from_str(&ended.out).unwrap();
            assert_eq!(out, served);
            assert_eq!(requests.swap(0, SeqCst), 2, "{operation}: {ended:?}");
        }
    }
}

/// What a crash says is the tool's own, and nothing it says reaches the screen
/// as it is.
#[test]
fn a_crash_ends_the_command_alone_either_way() {
    let desk = Desk::two();
    desk.write("record/crash", "");
    let good = document(GOOD);
    for (obi, rest) in [
        (RUNTIME, &["check", "--input", &good][..]),
        (CALLER, &["one.list"]),
    ] {
        for more in [&[][..], &["-F", "json"]] {
            let ended = desk.same(obi, &[rest, more].concat(), 1);
            assert_eq!((ended.code, &*ended.out), (Some(1), ""), "{ended:?}");
            assert!(ended.err.contains("on purpose"), "{ended:?}");
            assert!(
                ended.err.contains("ob said") || !more.is_empty(),
                "{ended:?}"
            );
            assert!(!ended.err.contains('\u{1b}'), "{ended:?}");
        }
    }
}

/// The exit status of a process that ended itself at once, and of one whose stack
/// was full. A signal ends both on Unix, which is no status.
#[cfg(unix)]
const ABORTED: Option<i32> = None;
#[cfg(unix)]
const OVERFLOWED: Option<i32> = None;
#[cfg(windows)]
const ABORTED: Option<i32> = Some(windows_sys::Win32::Foundation::STATUS_STACK_BUFFER_OVERRUN);
#[cfg(windows)]
const OVERFLOWED: Option<i32> = Some(windows_sys::Win32::Foundation::STATUS_STACK_OVERFLOW);

/// The one difference between the deliveries, which ob accepts for itself: a
/// command that overflows its stack or runs out of memory in ob ends that ob.
/// It is not tried again either way.
#[test]
fn a_hard_crash_ends_all_of_ob_only_in_memory() {
    for (what, says, crash) in [
        ("overflow", "has overflowed its stack", OVERFLOWED),
        (
            "memory",
            "memory allocation of 1152921504606846976 bytes failed",
            ABORTED,
        ),
    ] {
        for (by, way) in [(By::Process, "process"), (By::Itself, "memory")] {
            let desk = Desk::two();
            desk.write(&format!("record/{what}"), "");
            let call = desk.command(by, CALLER, &["one.list"]).spawn().unwrap();
            let Output {
                status,
                stdout,
                stderr,
            } = ends(call);
            let err = String::from_utf8(stderr).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                let signal = (by == By::Itself).then_some(libc::SIGABRT);
                assert_eq!(status.signal(), signal, "{what}: {err}");
            }
            let expected = match by {
                By::Process => Some(1),
                By::Itself => crash,
            };
            assert_eq!(status.code(), expected, "{what}: {err}");
            assert!(stdout.is_empty());
            assert!(err.contains(says), "{what} {by:?}: {err}");
            assert_eq!(err.contains("ob said"), by == By::Process, "{err}");
            let runs = fs::read_to_string(desk.at("record/runs")).unwrap();
            assert_eq!(runs.lines().count(), 1, "{runs}");
            assert!(runs.starts_with(way), "{runs}");
            let starts = fs::read_to_string(desk.at("record/starts")).unwrap_or_default();
            assert!(!starts.contains("own/acme"), "{starts}");
        }
    }
}

/// A reader that is slow holds the command back, and what it called too. A stop
/// in the middle ends them all.
#[test]
fn values_come_one_at_a_time_either_way() {
    let desk = Desk::two();
    let pad = "x".repeat(1000);
    desk.signs_in("one", &json!({"LINES_TO_GIVE": "5000", "PAD": pad}));
    let fed = || fs::read_to_string(desk.at("record/fed")).map_or(0, |fed| fed.lines().count());
    for by in [By::Process, By::Itself] {
        let _ = fs::remove_file(desk.at("record/fed"));
        let mut call = desk
            .command_with_ctrl_c(by, CALLER, &["one.feed"])
            .spawn()
            .unwrap();
        let mut out = call.stdout.take().unwrap();
        // The first value is there while the program has most of them to give.
        let mut first = [0; 10];
        out.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"{\"at\":0,\"p");
        let mut last = usize::MAX;
        wait(|| {
            thread::sleep(Duration::from_millis(300));
            let now = fed();
            std::mem::replace(&mut last, now) == now
        });
        // Four pipes of 64 KiB lie between the program and this test at most.
        assert!((1..1000).contains(&last), "{by:?}: {last} were given");
        desk.press_ctrl_c(&call);
        let mut rest = Vec::new();
        out.read_to_end(&mut rest).unwrap();
        let left = desk.left(call);
        assert_eq!(left.code, Some(130), "{by:?}: {left:?}");
        assert_eq!(
            left.starts
                .iter()
                .filter(|file| *file == "own/acme")
                .count(),
            1
        );
        thread::sleep(Duration::from_millis(300));
        assert!(fed() < 5000, "{by:?}: it went on");

        let mut call = desk.command(by, CALLER, &["one.feed"]).spawn().unwrap();
        let mut out = call.stdout.take().unwrap();
        let mut all = String::new();
        out.read_to_string(&mut all).unwrap();
        let left = desk.left(call);
        assert_eq!(
            (left.code, all.lines().count()),
            (Some(0), 5000),
            "{by:?}: {left:?}"
        );
        let lines = all.lines().enumerate();
        assert!(
            lines
                .into_iter()
                .all(|(at, line)| line.starts_with(&format!("{{\"at\":{at},")))
        );
    }
}

/// The tool's words can name what a run in memory would wait for with no end, or
/// take from this ob: they go to a process, which can be stopped and has its own.
#[test]
fn a_run_that_opens_something_can_be_stopped_and_reads_its_own_input() {
    let desk = Desk::new();
    // A pipe that nobody writes to.
    let pipe = programs::Pipe::new(&desk.at(""), "pipe");
    let files = |files: &str| json!({"files": [files], "document": GOOD}).to_string();
    let limited = |input: &str| {
        let rest = ["files", "--input", input, "--timeout", "3s"];
        let mut call = desk.command(By::Itself, RUNTIME, &rest);
        // This ob's own input stays open and says nothing.
        let mut call = call.stdin(Stdio::piped()).spawn().unwrap();
        let open = call.stdin.take();
        let end = Instant::now() + Duration::from_secs(30);
        while call.try_wait().unwrap().is_none() {
            if Instant::now() > end {
                call.kill().unwrap();
            }
            thread::sleep(Duration::from_millis(20));
        }
        drop(open);
        desk.left(call)
    };
    let ended = limited(&files(&pipe.name));
    assert_eq!(
        (ended.code, ended.by()),
        (Some(1), vec!["process"]),
        "{ended:?}"
    );
    assert!(ended.err.contains("deadline"), "{ended:?}");
    // Windows gives a program's own input no such name.
    #[cfg(unix)]
    for own in ["/dev/stdin", "/dev/fd/0"] {
        let ended = limited(&files(own));
        assert_eq!(
            (ended.code, ended.by()),
            (Some(0), vec!["process"]),
            "{ended:?}"
        );
        assert!(
            ended.out.contains(r#""conclusion":"conformant""#),
            "{ended:?}"
        );
    }
}

/// Until `ready` holds, for as long as a slow computer needs.
#[track_caller]
fn wait(mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !ready() {
        assert!(Instant::now() < end, "it did not come");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Waits for the end of a call. One that hangs is killed, so that its test
/// fails and does not wait for ever.
fn ends(call: Child) -> Output {
    let id = call.id();
    let (ended, waits) = std::sync::mpsc::channel::<()>();
    let watch = thread::spawn(move || {
        if waits.recv_timeout(Duration::from_secs(60))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            // SAFETY: the child is waited for only after its streams have closed,
            // which this brings about.
            #[cfg(unix)]
            unsafe {
                libc::kill(id.cast_signed(), libc::SIGKILL)
            };
            // With what it started, which holds its streams too.
            #[cfg(windows)]
            let _ = Command::new("taskkill")
                .args(["/T", "/F", "/PID", &id.to_string()])
                .output();
        }
    });
    let output = call.wait_with_output().unwrap();
    drop(ended);
    watch.join().unwrap();
    output
}

/// ob stops a program and a command inside itself alike. It waits for one that
/// may have something to put right, and for no other.
#[test]
fn a_call_stopped_while_it_runs_may_have_taken_effect() {
    let desk = Desk::two();
    let good = document(GOOD);
    let stopped = if cfg!(windows) {
        "ob stopped the program and all that it had started. Something that another program started for it, such as a Windows service, may still run"
    } else {
        "ob stopped the program and its process group. Something the program started separately may still run"
    };
    for (obi, rest, waits, inside) in [
        (
            RUNTIME,
            &["check", "--input", &good][..],
            false,
            "The command ran inside this ob and changes nothing",
        ),
        (
            CALLER,
            &["one.list"],
            true,
            "ob stopped the command, which ran inside this ob. Something the command started separately may still run",
        ),
    ] {
        for (timeout, code) in [(false, 130), (true, 1)] {
            let mut ends = Vec::new();
            for by in [By::Process, By::Itself] {
                desk.write("record/hold", "");
                let mut rest = rest.to_vec();
                if timeout {
                    rest.extend(["--timeout", "3s"]);
                }
                let mut call = desk.command_with_ctrl_c(by, obi, &rest).spawn().unwrap();
                wait(|| desk.entered());
                if timeout {
                    // Its time began before the command did, so it is over.
                    thread::sleep(Duration::from_millis(3500));
                } else {
                    desk.press_ctrl_c(&call);
                }
                if by == By::Itself && waits {
                    thread::sleep(Duration::from_millis(300));
                    assert!(call.try_wait().unwrap().is_none(), "it did not wait");
                    fs::remove_file(desk.at("record/hold")).unwrap();
                }
                let left = desk.left(call);
                let _ = fs::remove_file(desk.at("record/hold"));
                assert_eq!((left.code, &*left.out), (Some(code), ""), "{left:?}");
                assert_eq!(left.runs.len(), 1);
                assert!(!left.starts.contains(&"own/acme".to_owned()), "{left:?}");
                assert!(left.err.contains("may have taken effect"), "{left:?}");
                ends.push(left.err);
            }
            assert!(ends[0].contains(stopped), "{ends:?}");
            assert_eq!(ends[0].replace(stopped, inside), ends[1]);
        }
    }
}

/// The command inside this ob is held and never hears of the stop, so ob gives up
/// on it. Then ob must not say that it stopped it.
#[test]
fn a_call_says_that_something_may_still_run_where_ob_gave_up() {
    let desk = Desk::two();
    desk.write("record/hold", "");
    let calls = ["text", "json"].map(|format| {
        let rest = ["one.list", "--timeout", "3s", "-F", format];
        desk.command(By::Itself, CALLER, &rest).spawn().unwrap()
    });
    let [text, json] = calls.map(|call| {
        let ended = ends(call);
        assert_eq!((ended.status.code(), &*ended.stdout), (Some(1), &b""[..]));
        String::from_utf8(ended.stderr).unwrap()
    });
    says_that_ob_gave_up(&text, &json);
    let runs = fs::read_to_string(desk.at("record/runs")).unwrap();
    assert_eq!(runs.matches("memory\t").count(), 2, "{runs}");
}

/// Here the command inside this ob gives up on a program of its own. What it says
/// after its stop is dropped, so the call has to say it, whether it stops the
/// command because of Ctrl-C or because of too much output.
#[test]
fn a_call_says_that_something_may_still_run_where_its_command_gave_up() {
    let desk = Desk::two();
    desk.write("record/gives-up", "");
    desk.script("own/acme", Does::Ticks("record/ticks"));
    let [text, json] = ["text", "json"].map(|format| {
        let _ = fs::remove_file(desk.at("record/ticks"));
        let call = desk
            .command_with_ctrl_c(By::Itself, CALLER, &["one.list", "-F", format])
            .spawn()
            .unwrap();
        wait(|| desk.at("record/ticks").exists());
        desk.press_ctrl_c(&call);
        let left = desk.left(call);
        assert_eq!((left.code, left.by()), (Some(130), vec!["memory"]));
        left.err
    });
    says_that_ob_gave_up(&text, &json);

    desk.write("too-much", &too_many_lines());
    desk.script("own/acme", Does::Gives { ticks: false });
    let [text, json] = ["text", "json"].map(|format| {
        let left = desk.call(By::Itself, CALLER, &["one.whole", "-F", format]);
        assert_eq!((left.code, left.by()), (Some(1), vec!["memory"]));
        assert!(left.err.contains("it wrote too much output"), "{left:?}");
        left.err
    });
    says_that_ob_gave_up(&text, &json);
}

/// A graph says it for a step that it stops, with the name of that step and of no
/// other: where the step does not hear of the stop, and where it gave up itself.
#[test]
fn a_graph_names_the_step_of_which_something_may_still_run() {
    let desk = Desk::two();
    desk.script("own/beside", Does::Says("7"));
    let mut document = caller();
    let nodes = json!({"held": "one.list", "beside": "beside"});
    let edges = json!([
        ["$input", "held"],
        ["$input", "beside"],
        ["held", "$output"]
    ]);
    document["operations"]["both"] = json!({});
    document["operations"]["beside"] = json!({});
    document["sources"]["graphs"] = json!({"kind": "local.operation-graph.r1"});
    document["sources"]["tool"] = json!({"kind": "local.usage-7.7.r1", "data": {
        "document": "bin \"beside\"\noutput \"json\" framing=\"json\"\n"
    }});
    document["bindings"]["beside.tool"] = json!({
        "operation": "beside", "source": "tool", "data": {"input": "{\"stdin\": $string($)}"}
    });
    document["bindings"]["both.graph"] = json!({
        "operation": "both", "source": "graphs", "data": {"nodes": nodes, "edges": edges}
    });
    let graph = "graph.obi.json";
    // These commands take any value, and use nothing of it.
    for held in ["one.list.ob", "one.whole.ob"] {
        document["bindings"][held]["data"]["input"] = json!("{}");
    }
    desk.write(graph, &document.to_string());
    let said = "step \"held\": ob gave up before everything that it tried to stop had ended, so some of it may still run";
    let names_it = |left: &str| {
        assert_eq!(left.matches("ob gave up").count(), 1, "{left}");
        let report = left.lines().find(|line| line.starts_with('{'));
        let report: Value = serde_json::from_str(report.unwrap()).unwrap();
        let details = report["details"].as_array().unwrap();
        assert!(details.contains(&json!(said)), "{report}");
        let calls = json!({"held": {"mayHaveActed": 1}, "beside": {"completed": 1}});
        assert_eq!(report["graph"]["calls"], calls, "{report}");
    };

    desk.write("record/hold", "");
    let calls = ["text", "json"].map(|format| {
        let rest = ["both", "--input", "7", "--timeout", "5s", "-F", format];
        desk.command(By::Itself, graph, &rest).spawn().unwrap()
    });
    let [text, json] = calls.map(|call| {
        let ended = ends(call);
        assert_eq!(ended.status.code(), Some(1), "{ended:?}");
        String::from_utf8(ended.stderr).unwrap()
    });
    assert_eq!(text.matches(said).count(), 1, "{text}");
    assert_eq!(text.matches("ob gave up").count(), 1, "{text}");
    names_it(&json);
    fs::remove_file(desk.at("record/hold")).unwrap();

    // Now the command of the step says so itself. It fails, and with it the graph.
    desk.write("record/gives-up", "");
    desk.write("too-much", &too_many_lines());
    desk.script("own/acme", Does::Gives { ticks: false });
    let data = &mut document["bindings"]["both.graph"]["data"];
    data["nodes"]["held"] = json!("one.whole");
    data["edges"] = json!([
        ["$input", "beside"],
        ["beside", "held"],
        ["held", "$output"]
    ]);
    desk.write(graph, &document.to_string());
    let left = desk.call(By::Itself, graph, &["both", "--input", "7", "-F", "json"]);
    assert_eq!(left.code, Some(1), "{left:?}");
    names_it(&left.err);
}

fn says_that_ob_gave_up(text: &str, json: &str) {
    let gave_up =
        "ob gave up before everything that it tried to stop had ended, so some of it may still run";
    let report = json.lines().find(|line| line.starts_with('{')).unwrap();
    let report: Value = serde_json::from_str(report).unwrap();
    let details = report["details"].as_array().unwrap();
    assert!(details.contains(&json!(gave_up)), "{report}");
    for said in [text, json] {
        assert_eq!(said.matches(gave_up).count(), 1, "{said}");
        assert!(!said.contains("ob stopped"), "{said}");
    }
}

/// A command that waits for something else hears of the stop: here for a program
/// of its own that says nothing, and for the context store that another holds.
#[test]
fn a_registered_command_stops_what_it_waits_for() {
    let desk = Desk::two();
    let ticks = desk.at("record/ticks");
    // It ends with the folder at the latest, if a test fails.
    desk.script("own/acme", Does::Ticks("record/ticks"));
    let count = || fs::read_to_string(&ticks).map_or(0, |all| all.lines().count());
    let call = desk
        .command_with_ctrl_c(By::Itself, CALLER, &["one.list"])
        .spawn()
        .unwrap();
    wait(|| count() > 3);
    let begun = Instant::now();
    desk.press_ctrl_c(&call);
    let left = desk.left(call);
    assert_eq!(
        (left.code, left.by()),
        (Some(130), vec!["memory"]),
        "{left:?}"
    );
    assert!(begun.elapsed() < Duration::from_secs(5));
    let before = count();
    thread::sleep(Duration::from_millis(300));
    assert_eq!(count(), before);

    let lock = fs::File::open(desk.at("config/contexts/.lock")).unwrap();
    // Both read the store, so the command is held until the call has done that.
    desk.write("record/hold", "");
    let mut call = desk
        .command_with_ctrl_c(By::Itself, CALLER, &["one.list"])
        .spawn()
        .unwrap();
    wait(|| desk.entered());
    lock.lock().unwrap();
    fs::remove_file(desk.at("record/hold")).unwrap();
    thread::sleep(Duration::from_millis(500));
    assert!(call.try_wait().unwrap().is_none(), "it did not wait");
    let begun = Instant::now();
    desk.press_ctrl_c(&call);
    let left = desk.left(call);
    assert_eq!((left.code, left.starts.len()), (Some(130), 0), "{left:?}");
    assert!(begun.elapsed() < Duration::from_secs(5));
    drop(lock);
}

#[test]
fn a_call_stopped_before_it_runs_says_that_nothing_ran() {
    let desk = Desk::new();
    let mut ends = Vec::new();
    for by in [By::Process, By::Itself] {
        // The value does not come whole. More than a pipe holds has been
        // written once ob reads it, and by then ob handles signals.
        let mut call = desk.command_with_ctrl_c(by, RUNTIME, &["check", "--input", "-"]);
        let mut call = call.stdin(Stdio::piped()).spawn().unwrap();
        let mut input = call.stdin.take().unwrap();
        input.write_all(&[b' '; 1 << 20]).unwrap();
        desk.press_ctrl_c(&call);
        let left = desk.left(call);
        drop(input);
        assert_eq!(left.code, Some(130), "{left:?}");
        assert!(left.err.contains("the program was not run"), "{left:?}");
        assert_eq!((left.runs.len(), left.starts.len()), (0, 0));
        ends.push(left);
    }
    assert_eq!(ends[0], ends[1]);
}

/// Serve `body` at an address until the test process ends.
fn serve(body: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/runtime.obi.json", listener.local_addr().unwrap());
    serve_on(listener, body, || ());
    url
}
/// The same for a listener, with something to do at each request.
fn serve_on(listener: TcpListener, body: String, at_request: impl Fn() + Send + 'static) {
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            at_request();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                request.push(byte[0]);
            }
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
}
