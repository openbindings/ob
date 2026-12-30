//! A tool that something talks to while it runs.
use ob_tool::{Added, DEPTH, Limits, NotStarted, Process, Run, Start, Status, Tool, talk::Talk};
use std::{
    cell::Cell,
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const WITNESS: &str = env!("CARGO_BIN_EXE_ob-tool-witness");

fn run(record: &Path, act: &[&str]) -> Run {
    let words = std::iter::once(record.to_str().unwrap()).chain(act.iter().copied());
    Run {
        tool: Tool {
            name: "witness".into(),
            program: Some(WITNESS.into()),
        },
        words: words.map(str::to_owned).collect(),
        // It would be the whole input of a run, and is none of this.
        input: Some(b"of a run\n".to_vec()),
        folder: None,
        environment: Some(vec![("OB_A".into(), "own".into())]),
    }
}
fn variable(name: &str, value: &str) -> [(String, String); 1] {
    [(name.to_owned(), value.to_owned())]
}
async fn talk(
    run: Run,
    allow: impl AsyncFn(&Start<'_>) -> Result<(), String>,
) -> Result<Talk, NotStarted> {
    let process = Process {
        path: std::ffi::OsString::new(),
        allow,
        outlived: || {},
    };
    let (withheld, shown) = (&variable("OB_B", "added"), &variable("OB_C", "in sight"));
    let depth = variable(DEPTH, "7");
    let withheld = &[&withheld[..], &depth].concat();
    let added = Added { withheld, shown };
    process.talk(run, added, &Limits::default()).await
}

/// Waits for the end of the tool, for as long as a slow computer may need.
/// [`ob_tool::talk::Ending`] would stop it after a second.
fn ends_by_itself(mut output: impl Read + Send + 'static) {
    let (send, end) = mpsc::channel();
    thread::spawn(move || send.send(output.read_to_end(&mut Vec::new()).is_ok()));
    let read = end.recv_timeout(Duration::from_secs(60));
    assert_eq!(read, Ok(true), "its output has no end");
}

/// The host is asked once and sees what is added. Then the tool answers while it runs,
/// and ends with its input.
#[tokio::test(flavor = "current_thread")]
async fn a_tool_that_is_allowed_answers_until_its_input_ends() {
    let record = tempfile::tempdir().unwrap();
    let asked = Cell::new(0);
    let allow = async |start: &Start<'_>| -> Result<(), String> {
        assert!(!record.path().join("starts").exists());
        asked.set(asked.get() + 1);
        assert_eq!(start.file, PathBuf::from(WITNESS));
        assert_eq!(start.words[1..], ["answer", "3"]);
        let added = start.talks.unwrap();
        assert_eq!(added.withheld[0], variable("OB_B", "added")[0]);
        assert_eq!(added.shown, variable("OB_C", "in sight"));
        assert!(start.input.is_none());
        // Code in this process has all of its input from the start.
        assert!(start.needs_a_process().is_some());
        Ok(())
    };
    let run = run(record.path(), &["answer", "3"]);
    let mut talk = talk(run, allow).await.unwrap();
    let mut output = BufReader::new(talk.output);
    for said in ["one", "two"] {
        talk.input
            .write_all(format!("{said}\n").as_bytes())
            .unwrap();
        let mut answer = String::new();
        output.read_line(&mut answer).unwrap();
        assert_eq!(answer, format!("{said}!\n"));
    }
    let messages = talk.messages.clone();
    drop(talk.input);
    ends_by_itself(output);
    let over = talk.ending.end();
    assert!(over.gone);
    assert_eq!(over.status, Status::Exit(3));
    // Its messages are read on a thread of their own.
    let begun = Instant::now();
    while messages.so_far().bytes != b"ended\n" {
        assert!(begun.elapsed() < Duration::from_secs(120));
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(asked.get(), 1);
    assert_eq!(fs::read(record.path().join("starts")).unwrap(), b".");
}

/// The added variables come beside those of the run, and none takes the place of the
/// mark by which a tool knows how deep it runs.
#[tokio::test(flavor = "current_thread")]
async fn a_tool_gets_the_added_variables_and_the_mark() {
    let record = tempfile::tempdir().unwrap();
    let allowed = async |_: &Start<'_>| -> Result<(), String> { Ok(()) };
    let talk = talk(run(record.path(), &["tell"]), allowed).await.unwrap();
    drop(talk.input);
    ends_by_itself(talk.output);
    assert_eq!(talk.ending.end().status, Status::Exit(0));
    let saw = fs::read_to_string(record.path().join("saw")).unwrap();
    for (name, value) in [
        ("OB_A", "own"),
        ("OB_B", "added"),
        ("OB_C", "in sight"),
        (DEPTH, "1"),
    ] {
        assert!(saw.contains(&format!("({name:?}, {value:?})")), "{saw}");
    }
    assert_eq!(saw.matches(DEPTH).count(), 1, "{saw}");
    // An input that is there and has nothing in it.
    assert!(saw.contains("\nSome([])\n"), "{saw}");
}

#[tokio::test(flavor = "current_thread")]
async fn a_tool_that_is_not_allowed_does_not_start() {
    let record = tempfile::tempdir().unwrap();
    let no = "witness was not allowed to run";
    let refused = async |_: &Start<'_>| -> Result<(), String> { Err(no.to_owned()) };
    let why = talk(run(record.path(), &["answer", "0"]), refused).await;
    assert_eq!(why.err(), Some(NotStarted::Refused(no.into())));
    assert!(!record.path().join("starts").exists());

    let mut missing = run(record.path(), &[]);
    missing.tool.program = Some(record.path().join("missing"));
    let allowed = async |_: &Start<'_>| -> Result<(), String> { Ok(()) };
    let why = talk(missing, allowed).await.err();
    let Some(NotStarted::Refused(why)) = why else {
        panic!("{why:?}")
    };
    // As for a run.
    assert!(why.starts_with("witness did not start: "), "{why}");
}
