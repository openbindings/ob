//! The delivery that hands a run to code in this process. The code is the
//! witness's own, so both deliveries have the same tool.
mod promises;
#[path = "promises/streamed.rs"]
mod streamed;
#[path = "promises/witness.rs"]
mod witness;

use ob_tool::{
    Code, DEPTH, Deliver, Entered, Limits, Memory, NotStarted, Outcome, Process, Run, Start,
    Status, Stream, Together, enter as enter_code, has_room,
};
use std::{
    future::{Ready, ready},
    io::{self, Read, Write},
    ops::ControlFlow::Continue,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::{Duration, Instant},
};

const WITNESS: &str = env!("CARGO_BIN_EXE_ob-tool-witness");

type Enter = fn(Entered) -> i32;

/// Asks `allow` about the program that a process would be started from.
fn asking<A>(allow: A, enter: Enter) -> Memory<A, impl Fn(&Start<'_>) -> Option<Code>> {
    Memory {
        program: Process {
            path: PathBuf::from(WITNESS).parent().unwrap().into(),
            outlived: || {},
            allow,
        },
        local: move |_: &Start<'_>| {
            Some(Code {
                enter: Box::new(enter),
                only_reads: false,
            })
        },
    }
}

type Allow = fn(&Start<'_>) -> Ready<Result<(), String>>;

fn delivery(enter: Enter) -> Memory<Allow, impl Fn(&Start<'_>) -> Option<Code>> {
    asking(|_| ready(Ok(())), enter)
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
    fn asking<A: AsyncFn(&Start<'_>) -> Result<(), String>>(&self, allow: A) -> impl Deliver {
        asking(allow, enter)
    }
    fn tool(&self) -> ob_tool::Tool {
        run(&[]).tool
    }
    fn adds(&self, run: &Run) -> Option<(String, String)> {
        // Such a run gets a process.
        (run.environment.is_some()).then(|| (DEPTH.into(), "1".into()))
    }
}

struct Streams;
impl promises::Bench for Streams {
    fn asking<A: AsyncFn(&Start<'_>) -> Result<(), String>>(&self, allow: A) -> impl Deliver {
        streamed::Collected(asking(allow, enter))
    }
    fn tool(&self) -> ob_tool::Tool {
        InMemory.tool()
    }
    fn adds(&self, run: &Run) -> Option<(String, String)> {
        InMemory.adds(run)
    }
}

#[tokio::test(flavor = "current_thread")]
async fn code_in_this_process_keeps_the_promises() {
    promises::kept_by(&InMemory).await;
    promises::kept_by(&Streams).await;
    let run = |folder: &Path, words: &[&str]| run(&[&[folder.to_str().unwrap()], words].concat());
    streamed::kept_by(&delivery(enter), run).await;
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

/// What a process of its own would see and this one cannot goes to a process,
/// and so does what the host does not know. Each runs once.
#[tokio::test(flavor = "current_thread")]
async fn what_is_not_in_this_process_goes_to_the_program() {
    let folder = tempfile::tempdir().unwrap();
    let starts = || std::fs::read(folder.path().join("starts")).map_or(0, |all| all.len());
    let plain = run(&[folder.path().to_str().unwrap(), "exit", "7"]);
    let mut other = plain.clone();
    other.environment = Some(Vec::new());
    let not_here: Enter = |_| panic!("it was entered here");
    let ended = end(not_here, other, Limits::default()).await.unwrap();
    assert_eq!((ended.status, starts()), (Status::Exit(7), 1));

    let Memory { program, .. } = delivery(not_here);
    let unknown = Memory {
        program,
        local: |_: &Start<'_>| None,
    };
    let limits = Limits::default();
    let ended = unknown.deliver(plain.clone(), &limits).await.unwrap();
    assert_eq!((ended.status, starts()), (Status::Exit(7), 2));
    let ended = unknown.stream(plain, &limits, async |_| Continue(()));
    assert_eq!(
        (ended.await.unwrap().status, starts()),
        (Status::Exit(7), 3)
    );
}

fn waits() -> tokio::runtime::Runtime {
    let mut runtime = tokio::runtime::Builder::new_current_thread();
    runtime.build().unwrap()
}

/// Too much output is a stop as any other: code that waits for one hears of it,
/// ends, and leaves what a program that is stopped does.
#[tokio::test(flavor = "current_thread")]
async fn too_much_output_stops_code_that_waits_for_a_stop() {
    for only_reads in [true, false] {
        let delivery = Memory {
            program: delivery(enter).program,
            local: |_: &Start<'_>| {
                let enter = |mut entered: Entered| {
                    write!(entered.messages, "before").unwrap();
                    let failed = entered.output.write_all(b"long").is_err();
                    // A write or a flush never fails without the stop.
                    assert!(failed && entered.stop.is_here());
                    assert!(entered.output.flush().is_err());
                    waits().block_on(entered.stop.comes());
                    write!(entered.messages, "after").unwrap();
                    0
                };
                Some(Code {
                    enter: Box::new(enter),
                    only_reads,
                })
            },
        };
        let limits = Limits {
            output: 3,
            messages: 6,
        };
        let run = run(&[]);
        let ended = tokio::time::timeout(Duration::from_secs(10), delivery.deliver(run, &limits));
        let ended = ended.await.expect("it hung").unwrap();
        let why = "was stopped because it wrote too much output";
        assert_eq!(ended.status, Status::Unknown(why.into()));
        assert_eq!(ended.output, Err(ob_tool::NotWhole::TooLong));
        assert_eq!(ended.messages.bytes, b"before");
    }
}

/// A stop does not wait for code that changes nothing, in either way to call,
/// and code that waits for something else hears of the stop.
#[tokio::test(flavor = "current_thread")]
async fn a_stopped_run_is_waited_for_only_if_it_can_change_something() {
    static ENTERED: AtomicBool = AtomicBool::new(false);
    static RELEASED: AtomicBool = AtomicBool::new(false);
    static ENDED: AtomicBool = AtomicBool::new(false);
    for only_reads in [true, false] {
        for streamed in [true, false] {
            for flag in [&ENTERED, &RELEASED, &ENDED] {
                flag.store(false, Ordering::SeqCst);
            }
            let delivery = Memory {
                program: delivery(enter).program,
                local: |_: &Start<'_>| {
                    let enter = move |mut entered: Entered| {
                        assert!(!entered.stop.is_here());
                        ENTERED.store(true, Ordering::SeqCst);
                        waits().block_on(entered.stop.comes());
                        assert!(entered.stop.is_here());
                        // A stop that waits for this is over only after it, and
                        // one that does not is over long before.
                        let more = Duration::from_millis(if only_reads { 2500 } else { 300 });
                        let end = Instant::now() + more;
                        while Instant::now() < end && !RELEASED.load(Ordering::SeqCst) {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        ENDED.store(true, Ordering::SeqCst);
                        0
                    };
                    Some(Code {
                        enter: Box::new(enter),
                        only_reads,
                    })
                },
            };
            let limits = Limits::default();
            let entered = async {
                while !ENTERED.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            let call = async {
                if streamed {
                    let call = delivery.stream(run(&[]), &limits, async |_| Continue(()));
                    call.await
                } else {
                    delivery.deliver(run(&[]), &limits).await
                }
            };
            let ended = tokio::select! {
                ended = call => Some(ended),
                () = entered => None,
            };
            assert!(ended.is_none(), "{ended:?}");
            assert_eq!(ENDED.load(Ordering::SeqCst), !only_reads);
            RELEASED.store(true, Ordering::SeqCst);
            let limit = Instant::now() + Duration::from_secs(30);
            while !ENDED.load(Ordering::SeqCst) {
                assert!(Instant::now() < limit, "it did not hear of the stop");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

/// Code that does not hear of a stop holds up nobody for long.
#[tokio::test(flavor = "current_thread")]
async fn code_that_does_not_end_is_left_behind() {
    let deaf = |mut entered: Entered| {
        let _ = entered.output.write_all(b"long");
        std::thread::sleep(Duration::from_secs(60));
        0
    };
    let limits = Limits {
        output: 3,
        messages: 0,
    };
    let begun = Instant::now();
    let ended = end(deaf, run(&[]), limits).await.unwrap();
    assert_eq!(ended.output, Err(ob_tool::NotWhole::TooLong));
    let limits = Limits::default();
    static OUTLIVED: AtomicBool = AtomicBool::new(false);
    let mut delivery = delivery(deaf);
    delivery.program.outlived = || OUTLIVED.store(true, Ordering::SeqCst);
    let call = delivery.deliver(run(&[]), &limits);
    let ended = tokio::time::timeout(Duration::from_millis(50), call).await;
    assert!(ended.is_err());
    assert!(OUTLIVED.load(Ordering::SeqCst), "the host hears of it");
    assert!(begun.elapsed() < Duration::from_secs(10));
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
        match waits().block_on(end(again, run(&[]), Limits::default())) {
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

/// Code that the host enters by itself is as deep as a program would be, also
/// where the two take turns, and the host can ask first whether there is room.
#[tokio::test(flavor = "current_thread")]
async fn code_that_the_host_enters_counts_as_one_more_run() {
    static ENTRIES: AtomicUsize = AtomicUsize::new(0);
    fn code() -> Code {
        Code {
            enter: Box::new(again),
            only_reads: false,
        }
    }
    fn again(_: Entered) -> i32 {
        let entries = ENTRIES.fetch_add(1, Ordering::Relaxed) + 1;
        let room = has_room("the code").is_ok();
        let ended = waits().block_on(async {
            if entries.is_multiple_of(2) {
                return end(again, run(&[]), Limits::default()).await;
            }
            let (limits, together) = (Limits::default(), Together::default());
            let here = std::env::temp_dir();
            enter_code("the code", code(), here, &limits, &together, async |_| {
                Continue(())
            })
            .await
        });
        assert_eq!(room, !matches!(ended, Err(NotStarted::Refused(_))));
        match ended {
            Ok(ended) if ended.status == Status::Exit(42) => 42,
            Err(NotStarted::Refused(_)) => 42,
            _ => 1,
        }
    }
    let ended = end(again, run(&[]), Limits::default()).await.unwrap();
    assert_eq!(ended.status, Status::Exit(42));
    assert_eq!(ENTRIES.load(Ordering::Relaxed), 8);
}

/// Runs that are stopped at the same moment are told at once, and waited for
/// together: for all of them no longer than for the slowest.
#[tokio::test(flavor = "current_thread")]
async fn runs_that_are_stopped_together_are_waited_for_together() {
    static ENTERED: AtomicUsize = AtomicUsize::new(0);
    static ENDED: AtomicUsize = AtomicUsize::new(0);
    let slow = |mut entered: Entered| {
        ENTERED.fetch_add(1, Ordering::SeqCst);
        waits().block_on(entered.stop.comes());
        std::thread::sleep(Duration::from_millis(700));
        ENDED.fetch_add(1, Ordering::SeqCst);
        0
    };
    let (limits, together) = (Limits::default(), Together::default());
    let call = || {
        let code = Code {
            enter: Box::new(slow),
            only_reads: false,
        };
        let here = std::env::temp_dir();
        enter_code("the code", code, here, &limits, &together, async |_| {
            Continue(())
        })
    };
    let entered = async {
        while ENTERED.load(Ordering::SeqCst) < 4 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::select! {
        ended = async { tokio::join!(call(), call(), call(), call()) } => panic!("{ended:?}"),
        () = entered => {}
    }
    let stopped = Instant::now();
    together.wait();
    assert_eq!(ENDED.load(Ordering::SeqCst), 4);
    assert!(stopped.elapsed() < Duration::from_secs(2));
}
