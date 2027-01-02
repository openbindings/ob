//! Programs that something talks to while they run.
mod common;
use common::Folder;
use ob_runner::{Limits, NotStarted, Output, Over, Program, Talk, talk};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const PROBE: &str = env!("CARGO_BIN_EXE_ob-runner-probe");
/// Much longer than a program needs on a slow computer too, so that whoever waits for all
/// of it is found.
const LONG: Duration = Duration::from_secs(300);
/// Much shorter than the minute that the probe sleeps, so that whoever only waits for the
/// end of that is found too.
const SOON: Duration = Duration::from_secs(30);
const SHORT: Duration = Duration::from_millis(100);

fn started(folder: &Folder, words: &[&str], limits: Limits) -> Talk {
    let words: Vec<_> = words.iter().map(|&word| word.to_owned()).collect();
    let program = Program {
        file: Path::new(PROBE),
        words: &words,
        // This does not count here.
        stdin: None,
        folder: folder.path(),
        environment: None,
        nesting: None,
        mark: None,
    };
    talk(&program, &[], &limits).unwrap()
}
fn patient() -> Limits {
    Limits {
        stop: LONG,
        ..Limits::default()
    }
}
/// All that is left of an output. It has an end, and that comes soon.
fn rest_of(mut output: Output) -> Vec<u8> {
    let (send, rest) = mpsc::channel();
    thread::spawn(move || {
        let mut all = Vec::new();
        output.read_to_end(&mut all).unwrap();
        send.send(all).unwrap();
    });
    rest.recv_timeout(SOON).expect("the output has no end")
}
fn wait_for(folder: &Folder, starts: usize) {
    let begun = Instant::now();
    while folder.started().len() < starts {
        assert!(begun.elapsed() < LONG);
        thread::sleep(Duration::from_millis(5));
    }
}
/// It was stopped, and did not end by itself.
fn assert_stopped(over: Over) {
    assert!(over.gone);
    let status = over.status.unwrap();
    assert!(!status.success() && status.code() != Some(7), "{status}");
}

/// Each answer comes while the program still runs, and the end of the input is enough
/// for its own end. It gets no signal then, or it would have no exit code.
#[tokio::test(flavor = "current_thread")]
async fn a_program_answers_while_it_runs_and_ends_with_its_input() {
    let folder = Folder::new();
    let talk = started(&folder, &["answer", "exit=7"], patient());
    let mut output = BufReader::new(talk.output);
    // The last one is longer than a pipe holds.
    for said in ["one".to_owned(), String::new(), "x".repeat(3 << 20)] {
        thread::scope(|scope| {
            let mut input = &talk.input;
            let line = format!("{said}\n");
            scope.spawn(move || input.write_all(line.as_bytes()).unwrap());
            let mut answer = String::new();
            output.read_line(&mut answer).unwrap();
            assert!(answer == format!("{said}!\n"), "{} bytes", answer.len());
        });
    }
    assert_eq!(folder.alive().len(), 1);
    drop(talk.input);
    let begun = Instant::now();
    let over = talk.ending.end(LONG);
    assert!(over.gone && begun.elapsed() < SOON);
    assert_eq!(over.status.unwrap().code(), Some(7));
    assert_eq!(output.read(&mut [0]).unwrap(), 0);
    folder.assert_gone(1);
}

/// One that does not end with its input has the time that it is given, and no more.
#[tokio::test(flavor = "current_thread")]
async fn a_program_that_goes_on_is_stopped() {
    // One reads nothing, and one writes without end though nobody reads that.
    for words in [["sleep", "exit=7"], ["flood", "exit=7"]] {
        let folder = Folder::new();
        let talk = started(&folder, &words, patient());
        wait_for(&folder, 1);
        drop(talk.input);
        let begun = Instant::now();
        let over = talk.ending.end(SHORT);
        assert!((SHORT..SOON).contains(&begun.elapsed()), "{words:?}");
        assert_stopped(over);
        folder.assert_gone(1);
        drop(talk.output);
    }
}

/// Windows has no request to end that every program hears, and none to ignore.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn a_program_that_ignores_everything_is_killed() {
    use std::os::unix::process::ExitStatusExt;
    let folder = Folder::new();
    let limits = Limits {
        stop: SHORT,
        ..Limits::default()
    };
    let talk = started(&folder, &["deaf", "sleep"], limits);
    wait_for(&folder, 1);
    drop(talk.input);
    let begun = Instant::now();
    let over = talk.ending.end(SHORT);
    assert!((2 * SHORT..SOON).contains(&begun.elapsed()));
    assert_eq!(over.status.unwrap().signal(), Some(9));
    folder.assert_gone(1);
}

/// Another thread can shorten the end, before the program was asked to end as well as
/// after that.
#[tokio::test(flavor = "current_thread")]
async fn an_end_in_a_hurry_leaves_no_time() {
    for alone in [LONG, Duration::ZERO] {
        let folder = Folder::new();
        let talk = started(&folder, &["deaf", "sleep"], patient());
        wait_for(&folder, 1);
        drop(talk.input);
        let (hurry, ending) = (talk.ending.hurry(), talk.ending);
        let begun = Instant::now();
        let ended = thread::spawn(move || ending.end(alone));
        thread::sleep(SHORT);
        hurry.up();
        assert_stopped(ended.join().unwrap());
        assert!(begun.elapsed() < SOON, "{alone:?}");
        folder.assert_gone(1);
    }
}

/// What it left in its group is stopped, also where it ended by itself.
#[tokio::test(flavor = "current_thread")]
async fn a_child_that_is_left_behind_is_stopped() {
    let folder = Folder::new();
    let words = ["child-apart=sleep", "answer", "exit=7"];
    let talk = started(&folder, &words, patient());
    wait_for(&folder, 2);
    drop(talk.input);
    // The child has none of its streams, so this is the end of the program itself.
    rest_of(talk.output);
    // The child goes on, so all of this passes.
    let begun = Instant::now();
    let over = talk.ending.end(Duration::from_secs(1));
    assert!(over.gone && begun.elapsed() < SOON);
    assert_eq!(over.status.unwrap().code(), Some(7));
    folder.assert_gone(2);
}

/// A program that waited for its messages to be read would never answer.
#[tokio::test(flavor = "current_thread")]
async fn messages_are_read_all_the_time_and_their_end_is_kept() {
    let folder = Folder::new();
    let limits = Limits {
        stderr: 10,
        ..patient()
    };
    let mut talk = started(&folder, &["flood-stderr-beside", "answer"], limits);
    let begun = Instant::now();
    // More than any pipe holds.
    while talk.messages.so_far().omitted < 4 << 20 {
        assert!(begun.elapsed() < LONG);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(talk.messages.so_far().bytes, [b'x'; 10]);
    assert!(!talk.messages.is_whole());
    talk.input.write_all(b"one\n").unwrap();
    let mut answer = [0; 5];
    talk.output.read_exact(&mut answer).unwrap();
    assert_eq!(&answer, b"one!\n");
    drop(talk.input);
    assert!(talk.ending.end(LONG).gone);
    // Its end closed them, and the thread that reads them still has to see that.
    while !talk.messages.is_whole() {
        assert!(begun.elapsed() < LONG);
        thread::sleep(Duration::from_millis(5));
    }
    folder.assert_gone(1);
}

#[tokio::test(flavor = "current_thread")]
async fn a_program_that_nobody_ends_is_stopped() {
    let folder = Folder::new();
    let talk = started(&folder, &["child-apart=sleep", "sleep"], patient());
    wait_for(&folder, 2);
    let begun = Instant::now();
    drop(talk);
    assert!(begun.elapsed() < SOON);
    folder.assert_gone(2);
}

/// The ending needs no runtime.
#[tokio::test(flavor = "current_thread")]
async fn another_thread_can_end_it() {
    let folder = Folder::new();
    let talk = started(&folder, &["answer"], patient());
    drop(talk.input);
    let ending = talk.ending;
    let ended = thread::spawn(move || ending.end(LONG));
    assert!(ended.join().unwrap().status.unwrap().success());
    folder.assert_gone(1);
}

#[cfg(unix)]
const PRINTS_VARIABLES: (&str, &str) = ("/usr/bin/env", "-0");
#[cfg(windows)]
const PRINTS_VARIABLES: (&str, &str) = (PROBE, "variables");

/// Added ones come beside the program's own, or in the place of one of that name. The
/// mark has the last word.
#[tokio::test(flavor = "current_thread")]
async fn added_variables_come_beside_the_others() {
    let folder = Folder::new();
    let pairs = |all: &[(&str, &str)]| -> Vec<(String, String)> {
        let owned = |&(name, value): &(&str, &str)| (name.to_owned(), value.to_owned());
        all.iter().map(owned).collect()
    };
    let given = pairs(&[("OB_A", "given"), ("OB_B", "given")]);
    let added = pairs(&[("OB_B", "added"), ("OB_C", "this = one"), ("OB_D", "added")]);
    for environment in [Some(&given[..]), None] {
        let program = Program {
            file: Path::new(PRINTS_VARIABLES.0),
            words: &[PRINTS_VARIABLES.1.to_owned()],
            stdin: None,
            folder: folder.path(),
            environment,
            nesting: None,
            mark: Some(("OB_D", "mark")),
        };
        let talk = talk(&program, &added, &Limits::default()).unwrap();
        let seen = rest_of(talk.output);
        let seen: Vec<_> = seen.split(|&byte| byte == 0).collect();
        let named = |name: &str| -> Vec<_> {
            let all = seen.iter().filter(|line| line.starts_with(name.as_bytes()));
            all.map(|line| String::from_utf8_lossy(line)).collect()
        };
        assert_eq!(named("OB_B="), ["OB_B=added"]);
        assert_eq!(named("OB_C="), ["OB_C=this = one"]);
        assert_eq!(named("OB_D="), ["OB_D=mark"]);
        // Without a given environment, those of this process are there.
        assert_eq!(named("OB_A=").len(), usize::from(environment.is_some()));
        let own = std::env::var_os("CARGO_MANIFEST_DIR").is_some() && environment.is_none();
        assert_eq!(named("CARGO_MANIFEST_DIR=").len(), usize::from(own));
        drop(talk.input);
        assert!(talk.ending.end(LONG).gone);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn what_cannot_start_says_so() {
    let folder = Folder::new();
    let missing = folder.path().join("missing");
    let mut program = Program {
        file: &missing,
        words: &[],
        stdin: None,
        folder: folder.path(),
        environment: None,
        nesting: None,
        mark: None,
    };
    let why = talk(&program, &[], &Limits::default()).err();
    assert!(matches!(why, Some(NotStarted::File(_))), "{why:?}");
    program.file = Path::new(PROBE);
    program.folder = &missing;
    let why = talk(&program, &[], &Limits::default()).err();
    assert!(matches!(why, Some(NotStarted::Folder(_))), "{why:?}");
    folder.assert_gone(0);
}
