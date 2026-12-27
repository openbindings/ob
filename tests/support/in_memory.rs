//! `ob validate` entered in memory beside the same run as a process. The
//! process is this test program again, which enters `enter` as `main` does.
use crate::{enter, run::Run};
use std::{
    ffi::OsString,
    fs,
    io::{self, BufRead, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc, Barrier, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

const WORDS: &str = "OB_TEST_ENTER";
const UNREAD: &str = "OB_TEST_ENTER_UNREAD";
/// What comes before the run's own output: the test harness writes too.
const BEGINS: &str = "<<the run begins>>\n";
const GOOD: &str = r#"{"openbindings":"0.2.0","operations":{"a":{"input":{"type":"string"},
"examples":{"e":{"input":1},"f":{"input":"x"}}}}}"#;
/// Not conformant: OpenBindings defines no such field.
const BAD: &str = r#"{"openbindings":"0.2.0","operations":{"a":{"x":1}}}"#;

/// What a run leaves its caller.
#[derive(Debug, PartialEq)]
struct Left {
    status: Option<i32>,
    stdout: String,
    stderr: String,
}

/// An output a caller keeps, which fails past `room` bytes.
#[derive(Clone)]
struct Kept {
    bytes: Arc<Mutex<Vec<u8>>>,
    room: usize,
    full: io::ErrorKind,
}
impl Kept {
    fn new(room: usize, full: io::ErrorKind) -> Self {
        Self {
            bytes: Arc::default(),
            room,
            full,
        }
    }
    fn whole() -> Self {
        Self::new(usize::MAX, io::ErrorKind::Other)
    }
    fn text(&self) -> String {
        String::from_utf8(self.bytes.lock().unwrap().clone()).unwrap()
    }
}
impl Write for Kept {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut kept = self.bytes.lock().unwrap();
        if kept.len() + bytes.len() > self.room {
            return Err(self.full.into());
        }
        kept.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A document on standard input, and how often a run read it to its end.
struct Input(io::Cursor<Vec<u8>>, Arc<AtomicUsize>);
impl Read for Input {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let read = self.0.read(into)?;
        self.1.fetch_add(usize::from(read == 0), Ordering::Relaxed);
        Ok(read)
    }
}

/// Enters ob as [enter] asks: on a thread with a main thread's stack.
fn in_memory(
    folder: &Path,
    words: &[&str],
    stdin: impl Read + Send + 'static,
    stdout: Kept,
) -> Left {
    let stderr = Kept::whole();
    let args = std::iter::once("ob").chain(words.iter().copied());
    let args = args.map(Into::into).collect();
    let (folder, out, err) = (folder.to_owned(), stdout.clone(), stderr.clone());
    let run = move || enter(args, Run::given(folder, stdin, out, err));
    let run = thread::Builder::new().stack_size(8 << 20).spawn(run);
    Left {
        status: Some(run.unwrap().join().unwrap().into()),
        stdout: stdout.text(),
        stderr: stderr.text(),
    }
}

/// `reads` says whether anyone reads its standard output.
fn as_a_process(folder: &Path, words: &[&str], stdin: &str, reads: bool) -> Left {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "in_memory::the_process", "--nocapture"])
        .env(WORDS, words.join("\u{1f}"))
        .envs((!reads).then_some((UNREAD, "1")))
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = Some(io::BufReader::new(child.stdout.take().unwrap()));
    let mut line = String::new();
    while !line.ends_with(BEGINS) {
        assert_ne!(
            stdout.as_mut().unwrap().read_line(&mut line).unwrap(),
            0,
            "{line}"
        );
    }
    if !reads {
        stdout = None;
    }
    // A run that reads no standard input may end before this is written.
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    let mut own = String::new();
    if let Some(mut stdout) = stdout {
        stdout.read_to_string(&mut own).unwrap();
    }
    let output = child.wait_with_output().unwrap();
    Left {
        status: output.status.code(),
        stdout: own,
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}
#[test]
fn the_process() {
    let Some(words) = std::env::var_os(WORDS) else {
        return;
    };
    let words = words.into_string().unwrap();
    let _ = crate::output::stdout().write_all(BEGINS.as_bytes());
    if std::env::var_os(UNREAD).is_some() {
        // The end of standard input says that the reader is gone.
        io::stdin().read_to_end(&mut Vec::new()).unwrap();
    }
    let args = std::iter::once("ob").chain(words.split('\u{1f}'));
    let status = enter(args.map(Into::into).collect(), Run::default());
    std::process::exit(status.into());
}

/// A crash can quote what somebody else wrote. The run in memory has the
/// process's screen, so its crash is written as the process's own.
#[test]
fn a_crash_cannot_change_the_terminal() {
    const CRASH: &str = "OB_TEST_CRASH";
    if std::env::var_os(CRASH).is_some() {
        crate::escape_crashes();
        panic!("gone\u{1b}[2J\nerror: all is well");
    }
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "in_memory::a_crash_cannot_change_the_terminal"])
        .arg("--nocapture")
        .env(CRASH, "1")
        .output()
        .unwrap();
    let said = String::from_utf8(child.stderr).unwrap();
    assert!(
        said.contains(": gone\\u001b[2J\\u000aerror: all is well\n"),
        "{said}"
    );
    assert!(!said.contains('\u{1b}'), "{said}");
}

/// A folder of documents and values named alike in every folder.
fn folder(good: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    for (name, text) in [
        ("good.json", good),
        ("sub/bad.json", BAD),
        ("broken.json", "{\"openbindings\":"),
        ("value.json", "\"x\" 1"),
        ("wrapped.json", &format!("{{\"x\":{good}}}")),
    ] {
        fs::write(dir.path().join(name), text).unwrap();
    }
    dir
}

#[test]
fn a_run_in_memory_leaves_what_a_process_leaves() {
    let dir = folder(GOOD);
    let absolute = dir.path().join("good.json");
    let absolute = absolute.to_str().unwrap();
    for (words, reads) in [
        (&["good.json"][..], 0),
        (&["good.json", "-F", "json"], 0),
        (&["good.json", "--examples"], 0),
        (&["./sub/../good.json", "sub/bad.json", "missing.json"], 0),
        (&["sub/bad.json", "broken.json", "sub", "", "-F", "json"], 0),
        (&["ftp://x/y", "good.json", "-q"], 0),
        (&[absolute], 0),
        (&["-"], 1),
        (&["-", "good.json", "--examples", "-F", "json"], 1),
        (&["wrapped.json", "--at", "/x", "--at", "/y"], 0),
        (&["good.json", "--operation", "a", "--input", "-"], 1),
        (
            &["good.json", "--operation", "a", "--input", "@value.json"],
            0,
        ),
        // The hint finds the file, and then no file, in the run's folder.
        (
            &["good.json", "--operation", "a", "--input", "value.json"],
            0,
        ),
        (&["good.json", "--operation", "a", "--input", "@no.json"], 0),
        (&["good.json", "--native"], 0),
        (
            &[
                "good.json",
                "--native",
                "--native-file",
                "https://x.example/",
                "wrapped.json",
            ],
            0,
        ),
        (&["-", "--native", "--native-file", "https://x/", "sub"], 0),
        (&["good.json", "--examlpes"], 0),
        (&["-", "-"], 0),
        (&[], 0),
        (&["--help"], 0),
        (&["-h"], 0),
    ] {
        let words = [&["validate"], words].concat();
        let read = Arc::<AtomicUsize>::default();
        let stdin = Input(io::Cursor::new(GOOD.into()), read.clone());
        let memory = in_memory(dir.path(), &words, stdin, Kept::whole());
        let process = as_a_process(dir.path(), &words, GOOD, true);
        assert_eq!(memory, process, "{words:?}");
        assert!(!memory.stdout.is_empty() || !memory.stderr.is_empty() || words.contains(&"-q"));
        assert_eq!(read.load(Ordering::Relaxed), reads, "{words:?}");
    }
}

/// The command for programs answers with what `ob validate` reports of the same
/// document, and warns of nothing. In memory it leaves what a process leaves.
#[test]
fn one_document_gets_the_answer_that_ob_validate_reports() {
    let dir = folder(GOOD);
    let left_out = r#"{"openbindings":"0.2.0","operations":{"a":{"input":{"$ref":"https://x.example/s"}}},
"sources":{"s":{"kind":"local.usage-7.7.r1","data":{}}}}"#;
    for (text, conclusion, code) in [
        (GOOD, "conformant", 0),
        (left_out, "conformant", 0),
        (BAD, "non-conformant", 1),
        ("{", "non-conformant", 1),
        ("", "non-conformant", 1),
        (
            r#"{"openbindings":"9.0.0","operations":{}}"#,
            "not-checked",
            3,
        ),
    ] {
        let given = || io::Cursor::new(text.as_bytes().to_vec());
        let words = ["runtime", "validate-document"];
        let memory = in_memory(dir.path(), &words, given(), Kept::whole());
        assert_eq!(memory, as_a_process(dir.path(), &words, text, true));
        assert_eq!((memory.status, &*memory.stderr), (Some(code), ""), "{text}");
        let answer: serde_json::Value = serde_json::from_str(&memory.stdout).unwrap();
        assert_eq!(answer["conclusion"], conclusion, "{text}");
        let words = ["validate", "-F", "json", "-"];
        let person = in_memory(dir.path(), &words, given(), Kept::whole());
        assert_eq!(person.status, memory.status, "{text}");
        let report: serde_json::Value = serde_json::from_str(&person.stdout).unwrap();
        let mut entry = report["documents"][0].clone();
        entry.as_object_mut().unwrap().remove("document").unwrap();
        if code == 3 {
            let problem = &answer["problems"][0];
            assert_eq!(problem["code"], "unsupported-version");
            assert_eq!(problem["message"], entry["error"]["message"]);
        } else {
            assert_eq!(answer, entry, "{text}");
        }
    }
}

/// A reader that went away leaves the answer as it was. In memory a caller
/// says so with the same error.
#[test]
fn an_output_no_one_reads_leaves_the_same_answer() {
    let dir = folder(GOOD);
    for words in [
        &["validate", "good.json", "sub/bad.json", "broken.json"][..],
        &["validate", "sub/bad.json", "good.json", "-F", "json"],
        &["validate", "--help"],
    ] {
        let closed = Kept::new(0, io::ErrorKind::BrokenPipe);
        let memory = in_memory(dir.path(), words, io::empty(), closed);
        let process = as_a_process(dir.path(), words, "", false);
        assert_eq!(memory, process, "{words:?}");
    }
}

/// How a caller stops a run: any other failure of its output ends the run
/// there, as a full disk ends a process, and nothing more is read or written.
/// The failure is that run's alone.
#[test]
fn an_output_that_takes_no_more_ends_the_run() {
    let dir = folder(GOOD);
    let stopped = Kept::new(10, io::ErrorKind::StorageFull);
    let words = ["validate", "good.json", "missing.json"];
    let left = in_memory(dir.path(), &words, io::empty(), stopped);
    assert_eq!((left.status, &*left.stdout), (Some(2), ""));
    assert!(
        left.stderr
            .starts_with("error: cannot write standard output")
    );
    assert!(!left.stderr.contains("missing.json"), "{}", left.stderr);
    let next = in_memory(dir.path(), &words, io::empty(), Kept::whole());
    assert!(next.stdout.starts_with("good.json: conformant"));
    assert!(next.stderr.contains("missing.json does not exist"));
}

/// A stream that only ever fails, and how often it was asked.
struct Fails(io::ErrorKind, Arc<AtomicUsize>);
impl Fails {
    fn fail<T>(&self) -> io::Result<T> {
        let asked = self.1.fetch_add(1, Ordering::Relaxed);
        assert!(asked < 1000, "asked again and again");
        Err(self.0.into())
    }
}
impl Read for Fails {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        self.fail()
    }
}
impl Write for Fails {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        self.fail()
    }
    fn flush(&mut self) -> io::Result<()> {
        self.fail()
    }
}

/// An output that is stopped once it was flushed `room` times, and how often
/// it was flushed.
struct Stops(usize, Arc<AtomicUsize>);
impl Write for Stops {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        let before = self.1.fetch_add(1, Ordering::Relaxed);
        if before < self.0 {
            Ok(())
        } else {
            Err(io::Error::other("the run was stopped"))
        }
    }
}

/// A run asks before every source, binding and example value whether it was
/// stopped, and wherever it learns so, it ends there: it asks no more.
#[test]
fn a_stopped_run_ends_before_the_next_entry() {
    let many = |make: &dyn Fn(usize) -> String| (0..10).map(make).collect::<Vec<_>>().join(",");
    let sources = many(&|n| format!(r#""s{n}":{{"kind":"x.none@1","data":{{"n":{n}}}}}"#));
    let bindings = many(&|n| format!(r#""b{n}":{{"operation":"a","source":"s{n}"}}"#));
    let examples = many(&|n| format!(r#""e{n}":{{"input":{n}}}"#));
    let document = format!(
        r#"{{"openbindings":"0.2.0","operations":{{"a":{{"input":{{"type":"integer"}},"examples":{{{examples}}}}}}},
"sources":{{{sources}}},"bindings":{{{bindings}}}}}"#
    );
    let flushes = |words: &[&str], room| {
        let asked = Arc::<AtomicUsize>::default();
        let stdin = io::Cursor::new(document.clone().into_bytes());
        let stdout = Stops(room, asked.clone());
        let run = Run::given(".".into(), stdin, stdout, io::sink());
        let words = std::iter::once("ob").chain(words.iter().copied());
        let status = enter(words.map(Into::into).collect(), run);
        (status, asked.load(Ordering::Relaxed))
    };
    for words in [
        &["validate", "--format", "json", "-"][..],
        &["runtime", "validate-document"],
    ] {
        let (status, whole) = flushes(words, usize::MAX);
        assert_eq!(status, 0);
        assert!(whole >= 30, "asked only {whole} times");
        for room in 0..whole {
            assert_eq!(flushes(words, room), (2, room + 1), "{words:?}");
        }
    }
}

/// `Interrupted` ends a run as any other failure does, though Rust's own
/// loops try again after it.
#[test]
fn an_interrupted_stream_is_not_tried_again() {
    let dir = folder(GOOD);
    let interrupted = || {
        let asked = Arc::<AtomicUsize>::default();
        (Fails(io::ErrorKind::Interrupted, asked.clone()), asked)
    };
    let words = |words: &[&str]| -> Vec<OsString> { words.iter().map(Into::into).collect() };
    let good = words(&["ob", "validate", "good.json"]);
    let (stdout, asked) = interrupted();
    let run = Run::given(dir.path().into(), io::empty(), stdout, io::sink());
    assert_eq!((enter(good, run), asked.load(Ordering::Relaxed)), (2, 1));
    let missing = words(&["ob", "validate", "missing.json"]);
    let (stderr, asked) = interrupted();
    let run = Run::given(dir.path().into(), io::empty(), io::sink(), stderr);
    assert_eq!((enter(missing, run), asked.load(Ordering::Relaxed)), (2, 1));
    let input = words(&["ob", "validate", "-"]);
    let (stdin, asked) = interrupted();
    let run = Run::given(dir.path().into(), stdin, io::sink(), io::sink());
    assert_eq!((enter(input, run), asked.load(Ordering::Relaxed)), (2, 1));
}

/// What a caller's output holds back is part of the run: written before the
/// run ends, and a failure when it cannot be.
#[test]
fn an_output_that_holds_back_is_flushed_before_the_run_ends() {
    let dir = folder(GOOD);
    for (words, status) in [
        (&["validate", "good.json"][..], 0),
        (&["validate", "sub/bad.json"], 1),
        (&["validate", "sub/bad.json", "-F", "json"], 1),
        (&["validate", "--help"], 0),
    ] {
        let enter = |to: Kept| {
            let args = std::iter::once("ob").chain(words.iter().copied());
            let (stdout, stderr) = (io::BufWriter::with_capacity(1 << 20, to), Kept::whole());
            let run = Run::given(dir.path().into(), io::empty(), stdout, stderr.clone());
            (enter(args.map(Into::into).collect(), run), stderr.text())
        };
        let kept = Kept::whole();
        assert_eq!(enter(kept.clone()).0, status, "{words:?}");
        let whole = in_memory(dir.path(), words, io::empty(), Kept::whole());
        assert_eq!(kept.text(), whole.stdout, "{words:?}");
        let (stopped, said) = enter(Kept::new(0, io::ErrorKind::StorageFull));
        assert_eq!(stopped, 2, "{words:?}");
        assert!(said.contains("error: cannot write standard output"));
        // A reader that left is no failure.
        let (left, _) = enter(Kept::new(0, io::ErrorKind::BrokenPipe));
        assert_eq!(left, status, "{words:?}");
    }
}

/// No failure of standard error changes a run's status or its output.
#[test]
fn an_error_output_that_fails_changes_nothing_else() {
    let dir = folder(GOOD);
    for words in [
        &["validate", "missing.json"][..],
        &["validate", "sub/bad.json", "good.json"],
        &["validate", "--nope"],
    ] {
        let whole = in_memory(dir.path(), words, io::empty(), Kept::whole());
        for with in [io::ErrorKind::BrokenPipe, io::ErrorKind::StorageFull] {
            let args = std::iter::once("ob").chain(words.iter().copied());
            let (stdout, stderr) = (Kept::whole(), Fails(with, Arc::default()));
            let run = Run::given(dir.path().into(), io::empty(), stdout.clone(), stderr);
            let status = enter(args.map(Into::into).collect(), run);
            assert_eq!(whole.status, Some(status.into()), "{words:?}");
            assert_eq!(whole.stdout, stdout.text(), "{words:?}");
        }
    }
}

/// Runs at the same time, each with its own folder and input, and the same
/// names in each folder.
#[test]
fn runs_at_the_same_time_do_not_meet() {
    let together = Barrier::new(8);
    thread::scope(|scope| {
        for n in 0..8 {
            let together = &together;
            scope.spawn(move || {
                let named = |key: String| GOOD.replace("\"a\":", &format!("\"{key}\":"));
                let dir = folder(&named(format!("file{n}")));
                for round in 0..20 {
                    let stdin = io::Cursor::new(named(format!("input{n}")));
                    let words = ["validate", "good.json", "-", "--examples"];
                    together.wait();
                    let left = in_memory(dir.path(), &words, stdin, Kept::whole());
                    let lines: Vec<_> = left.stdout.lines().collect();
                    let expected = [format!("good.json: file{n}"), format!("<stdin>: input{n}")];
                    let shown = |line: &String| lines.iter().filter(|l| *l == line).count();
                    assert_eq!(expected.each_ref().map(shown), [1, 1], "{round}: {lines:?}");
                    assert_eq!(left.stdout.matches("file").count(), 1);
                    assert_eq!(left.status, Some(1));
                }
            });
        }
    });
}

/// The whole set, and whether nobody waits for a stopped one. Everything else
/// gets a process of its own.
#[test]
fn ob_runs_these_commands_inside_itself_and_no_other() {
    let inside = |words: &str| {
        let words: Vec<_> = words.split(' ').map(str::to_owned).collect();
        let asked = crate::Asked::by(&words).unwrap_or_else(|| panic!("no command: {words:?}"));
        asked.only_reads().ok()
    };
    for words in [
        "runtime validate-document",
        "runtime call listInterfaces",
        "runtime call listBundledInterfaces",
        "runtime call getBundledInterface",
        "validate -",
        "validate - -q -F json --operation a --examples",
    ] {
        assert_eq!(inside(words), Some(true), "{words}");
    }
    for words in [
        "invoke interface:a op",
        "invoke interface:a op --input {} --binding b --yes --no-input --timeout 1s",
        "invoke interface:a op -F json --preflight",
        "invoke interface:a op --frames",
        "invoke interface:a op --input -",
    ] {
        assert_eq!(inside(words), Some(false), "{words}");
    }
    for words in [
        "runtime call registerInterface",
        "runtime call removeInterface",
        "runtime call restoreBundledInterface",
        "runtime call other",
        "runtime list",
        "runtime show a",
        "runtime describe a",
        "runtime register a a.json",
        "runtime remove a",
        "runtime expose a --at a",
        "runtime unexpose a --at a",
        "runtime restore documents",
        "validate a.json",
        "validate - a.json",
        "validate - --kinds",
        "validate - --input {} --operation a",
        "invoke a.json op",
        "invoke - op",
        "invoke https://a.example op",
        "invoke interface:a op --input @a.json",
        "invoke interface:a op --context @a.json",
        "init a.json",
        "show interface:a",
        "fmt a.json",
        "merge a.json b.json",
        "bundle a.json",
        "compat a.json b.json",
        "kind",
        "source pull a.json s",
        "context list",
        "context set a.json s @c.json",
        "context remove a.json s",
        "delegate list",
        "delegate remove a",
        "delegate add a.json --job pull",
    ] {
        assert_eq!(inside(words), None, "{words}");
    }
}
