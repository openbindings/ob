//! One Usage binding, called by `ob invoke` with its tool as a process and as
//! this ob in memory. Every ob here is this test program again, behind a small
//! script that stands for the program file, so both deliveries run the same
//! code. Each run is counted where it enters ob, and each start in the script.
use crate::{programs::Itself, run::Run};
use serde_json::{Value, json};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const WORDS: &str = "OB_TEST_LOOPBACK_WORDS";
/// A folder for what the runs record.
const RECORD: &str = "OB_TEST_LOOPBACK_RECORD";
/// The host's record: a document's place, one of its sources as it was read,
/// this ob's file and a delivery.
const ITSELF: &str = "OB_TEST_LOOPBACK_ITSELF";

/// What [`crate::programs::registered`] is in an ordinary ob, with a record.
pub(crate) fn registered(document: &str, source: &openbindings::Source) -> Option<Itself> {
    let record: Value = serde_json::from_str(&env::var(ITSELF).ok()?).unwrap();
    let data = source.data();
    let data = data.map(|data| serde_json::from_str::<Value>(&data.text()).unwrap());
    let read = json!({"kind": &*source.kind(), "data": data});
    let same = record["document"] == document && record["key"] == source.key();
    (same && record["source"] == read).then(|| Itself {
        file: record["file"].as_str().unwrap().into(),
        in_memory: record["delivery"] == "memory",
    })
}

/// Counts a run that enters ob, and holds a check for as long as
/// the record has a file `hold`.
pub(crate) fn entered(args: &[OsString], run: &Run) {
    let Some(record) = env::var_os(RECORD).map(PathBuf::from) else {
        return;
    };
    if args.get(1).is_some_and(|word| word == "invoke") {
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
    append(
        &record.join("runs"),
        &format!("{delivery}\t{args:?} in {}\n", folder.display()),
    );
    while record.join("hold").exists() {
        thread::sleep(Duration::from_millis(5));
    }
}

fn append(file: &Path, text: &str) {
    let mut open = fs::OpenOptions::new();
    let mut file = open.create(true).append(true).open(file).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

/// A process of ob. The script keeps the real standard output from the test
/// harness, which writes to its own.
#[test]
fn the_ob() {
    let Some(words) = env::var_os(WORDS) else {
        return;
    };
    let words = words.into_string().unwrap();
    std::io::stdout().flush().unwrap();
    // SAFETY: the script opened 3 for this, and nothing else uses it.
    unsafe {
        assert_eq!(libc::dup2(3, 1), 1);
        libc::close(3);
    }
    let args = std::iter::once("ob").chain(words.split('\u{1f}'));
    let args = args.map(Into::into).collect();
    let run = move || crate::enter(args, Run::default());
    let run = thread::Builder::new().stack_size(8 << 20).spawn(run);
    std::process::exit(run.unwrap().join().unwrap().into());
}

const USAGE: &str = r#"
name "ob"
bin "ob"
cmd "validate" {
  flag "-F --format <format>"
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
        "operations": {"check": {}, "strict": {}, "public": {}, "files": {}, "show": {}, "lines": {}},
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
    Process,
    Memory,
    /// The host registered nothing, as in an ordinary ob.
    Nothing,
}

/// What a call leaves: for its caller, and in the record.
#[derive(Clone, Debug, PartialEq)]
struct Left {
    code: Option<i32>,
    out: String,
    err: String,
    /// Each run that entered ob: its delivery, then its words and folder.
    runs: Vec<(String, String)>,
    /// The file that each process was started from.
    starts: Vec<String>,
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
        desk.program("own/ob");
        desk.path = desk.at("own").into();
        desk
    }
    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }
    fn write(&self, name: &str, text: &str) {
        fs::write(self.at(name), text).unwrap();
    }
    /// `--context` takes no value on the command line.
    fn context(&self, value: &Value) -> String {
        let file = self.at("context.json");
        fs::write(&file, value.to_string()).unwrap();
        format!("@{}", file.display())
    }
    fn script(&self, name: &str, lines: &str) {
        let file = self.at(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let starts = self.at("record/starts");
        let text = format!(
            "#!/bin/sh\necho '{name}' >> '{}'\n{lines}\n",
            starts.display()
        );
        fs::write(&file, text).unwrap();
        fs::set_permissions(&file, PermissionsExt::from_mode(0o755)).unwrap();
    }
    /// A program file of this ob.
    fn program(&self, name: &str) {
        let lines = format!(
            "IFS=$(printf '\\037')\nexport {WORDS}=\"$*\" {RECORD}='{}'\nexec '{}' --exact loopback::the_ob --nocapture 3>&1 >/dev/null",
            self.at("record").display(),
            env::current_exe().unwrap().display(),
        );
        self.script(name, &lines);
    }
    fn command(&self, by: By, obi: &str, rest: &[&str]) -> Command {
        let mut command = Command::new(self.at("own/ob"));
        command
            .args(["invoke", obi])
            .args(rest)
            .env("PATH", &self.path)
            .env("OB_CONFIG_DIR", self.at("config"))
            .env_remove(ITSELF)
            .current_dir(self.at(""))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let delivery = match by {
            By::Process => "process",
            By::Memory => "memory",
            By::Nothing => return command,
        };
        command.env(ITSELF, self.record(obi, delivery));
        command
    }
    /// A record of the source `runtime` of a document of [`obi`] at `name`.
    fn record(&self, name: &str, delivery: &str) -> String {
        let place = match name.starts_with("http://") {
            true => name.into(),
            false => self.at(name).display().to_string(),
        };
        let source = &obi()["sources"]["runtime"];
        let own = self.at("own/ob");
        json!({"document": place, "key": "runtime", "source": source, "file": own, "delivery": delivery})
            .to_string()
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
        } = call.wait_with_output().unwrap();
        let record = |name: &str| {
            let file = self.at("record").join(name);
            let text = fs::read_to_string(&file).unwrap_or_default();
            let _ = fs::remove_file(file);
            text
        };
        let runs = record("runs");
        let runs = runs.lines().map(|line| line.split_once('\t').unwrap());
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
    /// Makes a call with each delivery and wants no difference but the
    /// delivery itself: `runs` runs, with a process for each or with none.
    #[track_caller]
    fn same(&self, obi: &str, rest: &[&str], runs: usize) -> Left {
        let process = self.call(By::Process, obi, rest);
        let memory = self.call(By::Memory, obi, rest);
        assert_eq!(process.by(), vec!["process"; runs], "{process:?}");
        assert_eq!(process.starts, vec!["own/ob"; runs]);
        assert_eq!(memory.by(), vec!["memory"; runs], "{memory:?}");
        assert_eq!(memory.starts, [""; 0]);
        let mut seen = memory.clone();
        seen.starts.clone_from(&process.starts);
        for run in &mut seen.runs {
            run.0 = "process".into();
        }
        assert_eq!(seen, process);
        memory
    }
}
impl Left {
    fn by(&self) -> Vec<&str> {
        self.runs.iter().map(|(by, _)| &**by).collect()
    }
}

const RUNTIME: &str = "runtime.obi.json";

fn document(text: &str) -> String {
    json!({ "document": text }).to_string()
}

#[test]
fn a_binding_gives_the_same_by_a_process_and_in_memory() {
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
    for more in [&["-F", "json"][..], &["--frames"], &["--timeout", "60s"]] {
        desk.same(RUNTIME, &[&check(&good)[..], more].concat(), 1);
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
    assert_eq!(shown["run"]["file"], json!(desk.at("own/ob")));
    assert_eq!(
        shown["run"]["words"],
        json!(["runtime", "validate-document"])
    );
}

#[test]
fn ob_asks_about_a_run_in_memory_as_about_a_process() {
    let desk = Desk::new();
    let url = serve(obi().to_string());
    let good = document(GOOD);
    let check = ["check", "--input", &good];
    let refused = desk.same(&url, &check, 0);
    assert_eq!(refused.code, Some(3), "{refused:?}");
    let shows = format!(
        "{url} runs a program on this computer:\n  {} runtime validate-document",
        desk.at("own/ob").display()
    );
    assert!(refused.err.contains(&shows), "{refused:?}");
    let allowed = desk.same(&url, &[&check[..], &["--yes"]].concat(), 1);
    assert_eq!(allowed.code, Some(0), "{allowed:?}");
    assert!(allowed.err.contains(&shows), "{allowed:?}");
}

/// A tool whose output is read line by line always is a process. It is the
/// registered ob all the same, for the run, the question and the preflight.
#[test]
fn a_tool_that_is_read_by_line_is_this_ob_too() {
    let mut desk = Desk::new();
    desk.script("newer/ob", r#"echo '{"newer":true}'"#);
    desk.path = format!("{}:/bin:/usr/bin", desk.at("newer").display()).into();
    let lines = ["lines", "--input", r#"{"file":"good.json"}"#];
    let ended = desk.call(By::Nothing, RUNTIME, &lines);
    assert_eq!((ended.code, &*ended.out), (Some(0), "{\"newer\":true}\n"));

    let own = desk.at("own/ob").display().to_string();
    let url = serve(obi().to_string());
    let shows = format!("{url} runs a program on this computer:\n  {own} show");
    for by in [By::Process, By::Memory] {
        let ended = desk.call(by, RUNTIME, &lines);
        assert_eq!((ended.code, &*ended.out), (Some(0), &*format!("{GOOD}\n")));
        assert_eq!(ended.by(), ["process"], "{ended:?}");
        assert_eq!(ended.starts, ["own/ob"]);

        let ended = desk.call(by, RUNTIME, &[&lines[..], &["--preflight"]].concat());
        let shown: Value = serde_json::from_str(&ended.out).unwrap();
        assert_eq!(shown["run"]["file"], json!(own));
        assert_eq!(ended.starts, [""; 0]);

        let refused = desk.call(by, &url, &lines);
        assert_eq!(refused.code, Some(3), "{refused:?}");
        assert_eq!(refused.err.matches(&shows).count(), 1, "{refused:?}");
        assert_eq!(refused.starts, [""; 0]);
        let allowed = [&lines[..], &["--yes"]].concat();
        let allowed = desk.call(by, &url, &allowed);
        assert_eq!(allowed.code, Some(0), "{allowed:?}");
        assert_eq!(allowed.err.matches(&shows).count(), 1, "{allowed:?}");
        assert_eq!(allowed.starts, ["own/ob"]);
    }
}

/// An earlier attempt of the call may have run in memory. What ob says of a
/// stop is about this one, which has a program to stop.
#[tokio::test]
async fn a_tool_that_is_read_by_line_does_not_run_inside_ob() {
    use ob_tool::{NotStarted, Stream};
    let run = ob_tool::Run {
        tool: ob_tool::Tool {
            name: "ob".into(),
            program: Some("/usr/bin/true".into()),
        },
        words: vec![],
        input: None,
        folder: None,
        environment: None,
    };
    let limits = ob_tool::Limits::default();
    let mut ended = None;
    let inside = crate::service::still_inside_after(async {
        let stream = crate::programs::Local.stream(run, &limits, async |_| panic!("it ran"));
        ended = Some(stream.await);
    });
    assert!(!inside.await);
    // Nobody was there to allow it.
    assert!(
        matches!(ended, Some(Err(NotStarted::Refused(_)))),
        "{ended:?}"
    );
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

/// The four ways to look like this ob, and the caller's own word.
#[test]
fn nothing_but_the_hosts_record_makes_a_tool_this_ob() {
    let mut desk = Desk::new();
    let good = document(GOOD);
    let check = ["check", "--input", &good];
    let by_a_process = |ended: Left, file: &str| {
        assert_eq!(ended.code, Some(0), "{ended:?}");
        assert_eq!(
            (ended.by(), &*ended.starts),
            (vec!["process"], &[file.to_owned()][..])
        );
    };

    // A document that names ob, where the first ob on the path is this one.
    by_a_process(desk.call(By::Nothing, RUNTIME, &check), "own/ob");
    // Another document with the same text and source, beside a registered one.
    desk.write("other.obi.json", &obi().to_string());
    let record = desk.record(RUNTIME, "memory");
    let other = |document: &str| {
        let mut call = desk.command(By::Nothing, document, &check);
        desk.left(call.env(ITSELF, &record).spawn().unwrap())
    };
    by_a_process(other("other.obi.json"), "own/ob");
    // A link to the registered one, a document of its name in another folder, and
    // a path that a link could lead elsewhere.
    symlink(desk.at(RUNTIME), desk.at("link.obi.json")).unwrap();
    by_a_process(other("link.obi.json"), "own/ob");
    desk.write("sub/runtime.obi.json", &obi().to_string());
    by_a_process(other("sub/runtime.obi.json"), "own/ob");
    by_a_process(other("sub/../runtime.obi.json"), "own/ob");
    for spelling in [
        RUNTIME,
        "./runtime.obi.json",
        &desk.at(RUNTIME).display().to_string(),
    ] {
        assert_eq!(other(spelling).by(), ["memory"]);
    }
    // The registered document, after its source changed: here in one comment.
    let mut changed = obi();
    changed["sources"]["runtime"]["data"]["document"] = json!(format!("{USAGE}// new\n"));
    desk.write(RUNTIME, &changed.to_string());
    by_a_process(other(RUNTIME), "own/ob");
    desk.write(RUNTIME, &obi().to_string());
    assert_eq!(other(RUNTIME).by(), ["memory"]);
    // Another source of the registered document.
    let mut two = obi();
    two["sources"]["second"] = two["sources"]["runtime"].clone();
    two["bindings"]["check.run"]["source"] = json!("second");
    desk.write("two.obi.json", &two.to_string());
    by_a_process(desk.call(By::Memory, "two.obi.json", &check), "own/ob");

    // A renamed copy, and a link: named by the caller, for a registered source.
    fs::copy(desk.at("own/ob"), desk.at("copy")).unwrap();
    symlink(desk.at("own/ob"), desk.at("link")).unwrap();
    for file in ["copy", "link", "own/ob"] {
        let program = desk.context(&json!({"program": desk.at(file)}));
        let call = [&check[..], &["--context", &program]].concat();
        // Both are the same script, which records its first name.
        by_a_process(desk.call(By::Memory, RUNTIME, &call), "own/ob");
    }
    // The same two by their name on the path, for an ordinary document.
    for linked in [false, true] {
        let folder = desk.at(if linked { "linked" } else { "copied" });
        fs::create_dir(&folder).unwrap();
        match linked {
            true => symlink(desk.at("own/ob"), folder.join("ob")).unwrap(),
            false => drop(fs::copy(desk.at("own/ob"), folder.join("ob")).unwrap()),
        }
        desk.path = folder.into();
        by_a_process(desk.call(By::Nothing, RUNTIME, &check), "own/ob");
    }

    // Another version first on the path. It can run, and it does when nothing
    // is registered. For a registered source it does not, by either delivery.
    desk.script("newer/ob", r#"cat > /dev/null; echo '{"newer":true}'"#);
    desk.path = format!("{}:/bin:/usr/bin", desk.at("newer").display()).into();
    let ended = desk.call(By::Nothing, RUNTIME, &check);
    assert_eq!((ended.code, &*ended.out), (Some(0), "{\"newer\":true}\n"));
    assert_eq!(
        (ended.runs.len(), &*ended.starts),
        (0, &["newer/ob".to_owned()][..])
    );
    assert_eq!(desk.same(RUNTIME, &check, 1).code, Some(0));
}

/// Chosen before the start, with one run each.
#[test]
fn what_memory_would_change_goes_to_the_same_program() {
    let desk = Desk::new();
    let good = document(GOOD);
    let environment = desk.context(&json!({"environment": {"OB_CONFIG_DIR": desk.at("config")}}));
    for rest in [
        &["check", "--input", &good, "--context", &environment][..],
        &["show", "--input", r#"{"file":"good.json"}"#],
        &["public", "--input", &good],
        &["files", "--input", r#"{"files":["good.json"]}"#],
        &[
            "files",
            "--input",
            r#"{"files":["-","good.json"],"document":"{}"}"#,
        ],
    ] {
        let process = desk.call(By::Process, RUNTIME, rest);
        let memory = desk.call(By::Memory, RUNTIME, rest);
        assert_eq!(
            (memory.code, memory.by()),
            (Some(0), vec!["process"]),
            "{memory:?}"
        );
        assert_eq!(memory.starts, ["own/ob"]);
        assert_eq!(memory, process);
    }
}

/// The tool's words can name what a run in memory would wait for with no end, or
/// take from this ob: they go to a process, which can be stopped and has its own.
#[test]
fn a_run_that_opens_something_can_be_stopped_and_reads_its_own_input() {
    let desk = Desk::new();
    let pipe = std::ffi::CString::new(desk.at("pipe").to_str().unwrap()).unwrap();
    // SAFETY: a path that ends in a zero byte.
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    let files = |files: &str| json!({"files": [files], "document": GOOD}).to_string();
    let limited = |input: &str| {
        let rest = ["files", "--input", input, "--timeout", "3s"];
        let mut call = desk.command(By::Memory, RUNTIME, &rest);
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
    let ended = limited(&files("pipe"));
    assert_eq!(
        (ended.code, ended.by()),
        (Some(1), vec!["process"]),
        "{ended:?}"
    );
    assert!(ended.err.contains("deadline"), "{ended:?}");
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
fn wait(ready: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !ready() {
        assert!(Instant::now() < end, "it did not come");
        thread::sleep(Duration::from_millis(5));
    }
}

fn interrupt(call: &Child) {
    // SAFETY: the child has not been waited for, so its id is still its own.
    assert_eq!(
        unsafe { libc::kill(call.id().cast_signed(), libc::SIGINT) },
        0
    );
}

/// ob stops a program, and waits for a command inside itself. All else is the
/// same: one run, and an end that does not say that nothing happened.
#[test]
fn a_call_stopped_while_it_runs_may_have_taken_effect() {
    let desk = Desk::new();
    let good = document(GOOD);
    for (timeout, code) in [(false, 130), (true, 1)] {
        let mut ends = Vec::new();
        for by in [By::Process, By::Memory] {
            desk.write("record/hold", "");
            let mut rest = vec!["check", "--input", &good];
            if timeout {
                rest.extend(["--timeout", "3s"]);
            }
            let begun = Instant::now();
            let mut call = desk.command(by, RUNTIME, &rest).spawn().unwrap();
            wait(|| desk.at("record/runs").exists());
            if timeout {
                thread::sleep(Duration::from_millis(3500).saturating_sub(begun.elapsed()));
            } else {
                interrupt(&call);
            }
            if by == By::Memory {
                thread::sleep(Duration::from_millis(300));
                assert!(call.try_wait().unwrap().is_none(), "it did not wait");
                fs::remove_file(desk.at("record/hold")).unwrap();
            }
            let left = desk.left(call);
            let _ = fs::remove_file(desk.at("record/hold"));
            assert_eq!((left.code, &*left.out), (Some(code), ""), "{left:?}");
            assert_eq!(left.runs.len(), 1);
            assert!(left.err.contains("may have taken effect"), "{left:?}");
            ends.push(left.err);
        }
        let stopped = "ob stopped the program and its process group. Something the program started separately may still run";
        let waited = "The command ran inside this ob, which waited until it had ended";
        assert!(ends[0].contains(stopped), "{ends:?}");
        assert_eq!(ends[0].replace(stopped, waited), ends[1]);
    }
}

#[test]
fn a_call_stopped_before_it_runs_says_that_nothing_ran() {
    let desk = Desk::new();
    let mut ends = Vec::new();
    for by in [By::Process, By::Memory] {
        // The value does not come whole. More than a pipe holds has been
        // written once ob reads it, and by then ob handles signals.
        let mut call = desk.command(by, RUNTIME, &["check", "--input", "-"]);
        let mut call = call.stdin(Stdio::piped()).spawn().unwrap();
        let mut input = call.stdin.take().unwrap();
        input.write_all(&[b' '; 1 << 20]).unwrap();
        interrupt(&call);
        let left = desk.left(call);
        drop(input);
        assert_eq!(left.code, Some(130), "{left:?}");
        assert!(left.err.contains("nothing was run"), "{left:?}");
        assert_eq!((left.runs.len(), left.starts.len()), (0, 0));
        ends.push(left);
    }
    assert_eq!(ends[0], ends[1]);
}

/// Serve `body` at an address until the test process ends.
fn serve(body: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/runtime.obi.json", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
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
    url
}
