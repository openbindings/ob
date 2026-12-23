//! The delivery that hands a run to code in this process. The code is the
//! witness's own, so both deliveries have the same tool.
#![cfg(unix)]
mod promises;
#[path = "promises/witness.rs"]
mod witness;

use ob_tool::{Deliver, Entered, Limits, Memory, NotStarted, Outcome, Process, Run, Start, Status};
use std::{
    future::{Ready, ready},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

const WITNESS: &str = env!("CARGO_BIN_EXE_ob-tool-witness");

type Allow = fn(&Start<'_>) -> Ready<Result<(), String>>;
type Enter = fn(Entered) -> i32;

fn delivery(enter: Enter) -> Memory<Allow, Enter> {
    Memory {
        program: Process {
            path: PathBuf::from(WITNESS).parent().unwrap().into(),
            allow: |_| ready(Ok(())),
        },
        enter,
    }
}

fn enter(mut entered: Entered) -> i32 {
    let mut input = entered.input.map(io::Cursor::new);
    witness::witness(witness::Given {
        words: entered.words,
        input: input.as_mut().map(|input| input as &mut dyn Read),
        output: &mut entered.output,
        messages: &mut entered.messages,
        terminal: false,
        folder: entered.folder.to_str().unwrap().into(),
        environment: std::env::vars().collect(),
    })
}

struct InMemory;
impl promises::Bench for InMemory {
    fn delivery(&self) -> impl Deliver {
        delivery(enter)
    }
    fn tool(&self) -> ob_tool::Tool {
        run(&[]).tool
    }
}

#[tokio::test(flavor = "current_thread")]
async fn code_in_this_process_keeps_the_promises() {
    promises::kept_by(&InMemory).await;
}

fn run(words: &[&str]) -> Run {
    Run {
        tool: ob_tool::Tool {
            name: "ob-tool-witness".into(),
            program: None,
        },
        words: words.iter().map(|&word| word.to_owned()).collect(),
        input: None,
        folder: None,
        environment: None,
    }
}

async fn end(enter: Enter, run: Run, limits: Limits) -> Result<Outcome, NotStarted> {
    delivery(enter).deliver(run, &limits).await
}

/// Both deliveries are asked in the same place, about the same file.
#[tokio::test(flavor = "current_thread")]
async fn code_runs_only_once_it_is_allowed() {
    let folder = tempfile::tempdir().unwrap();
    let words = [folder.path().to_str().unwrap(), "exit", "0"];
    for answer in [Err("no".to_owned()), Ok(())] {
        let memory = Memory {
            program: Process {
                path: PathBuf::from(WITNESS).parent().unwrap().into(),
                allow: async |start: &Start<'_>| {
                    assert_eq!(start.file, Path::new(WITNESS));
                    assert!(!folder.path().join("starts").exists());
                    answer.clone()
                },
            },
            enter,
        };
        let result = memory.deliver(run(&words), &Limits::default()).await;
        assert_eq!(result.is_ok(), answer.is_ok());
        assert_eq!(folder.path().join("starts").exists(), answer.is_ok());
    }
}

/// What a process of its own would see and this one cannot is refused.
#[tokio::test(flavor = "current_thread")]
async fn a_run_that_memory_would_change_does_not_start() {
    let folder = tempfile::tempdir().unwrap();
    let plain = run(&[folder.path().to_str().unwrap(), "exit", "0"]);
    let mut other = plain.clone();
    other.environment = Some(Vec::new());
    let mut relative = plain.clone();
    relative.folder = Some("src".into());
    for run in [other, relative] {
        assert!(!delivery(enter).takes(&run));
        let result = end(enter, run, Limits::default()).await;
        assert!(matches!(result, Err(NotStarted::Refused(_))), "{result:?}");
    }
    assert!(!folder.path().join("starts").exists());
    assert!(delivery(enter).takes(&plain));
}

#[tokio::test(flavor = "current_thread")]
async fn code_that_panics_ends_as_a_program_that_does() {
    let panics = |mut entered: Entered| {
        write!(entered.output, "part").unwrap();
        panic!("on purpose")
    };
    let ended = end(panics, run(&[]), Limits::default()).await.unwrap();
    assert_eq!(ended.status, Status::Exit(101));
    assert_eq!(ended.output, Ok(b"part".to_vec()));
}

/// A program that was stopped would say no more either.
#[tokio::test(flavor = "current_thread")]
async fn what_code_says_after_it_was_stopped_is_dropped() {
    let talks = |mut entered: Entered| {
        write!(entered.messages, "before").unwrap();
        assert!(entered.output.write_all(b"long").is_err());
        write!(entered.messages, "after").unwrap();
        1
    };
    let limits = Limits {
        output: 3,
        messages: 100,
    };
    let ended = end(talks, run(&[]), limits).await.unwrap();
    assert!(matches!(ended.status, Status::Unknown(_)));
    assert_eq!(ended.messages.bytes, b"before");
}

/// Code that calls itself is refused at some depth, and not for ever.
#[tokio::test(flavor = "current_thread")]
async fn code_that_calls_itself_comes_to_an_end() {
    static ENTRIES: AtomicUsize = AtomicUsize::new(0);
    fn again(_: Entered) -> i32 {
        ENTRIES.fetch_add(1, Ordering::Relaxed);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        match runtime.block_on(end(again, run(&[]), Limits::default())) {
            Ok(ended) => match ended.status {
                Status::Exit(status) => status as i32,
                Status::Unknown(_) => 1,
            },
            Err(NotStarted::Refused(_)) => 42,
            Err(NotStarted::NoTool) => 2,
        }
    }
    for _ in 0..2 {
        ENTRIES.store(0, Ordering::Relaxed);
        let ended = end(again, run(&[]), Limits::default()).await.unwrap();
        assert_eq!(ended.status, Status::Exit(42));
        assert_eq!(ENTRIES.load(Ordering::Relaxed), 8);
    }
}
