//! The nine promises of a delivery (see the text of the crate), as tests that
//! any delivery can be put to. Each run names a folder of its own, where the
//! witness records what it saw, so what is checked is what reached the tool and
//! not what the delivery says about it.
//! `witness.rs` is the tool.
use ob_tool::{Deliver, Limits, NotStarted, NotWhole, Outcome, Run, Start, Status, Tool};
use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

/// A delivery and the witness as its tool.
pub trait Bench {
    /// The delivery, which asks `allow` before each start.
    fn asking<A: AsyncFn(&Start<'_>) -> Result<(), String>>(&self, allow: A) -> impl Deliver;
    fn delivery(&self) -> impl Deliver {
        self.asking(async |_: &Start<'_>| Ok(()))
    }
    fn tool(&self) -> Tool;
    /// The variable that the delivery gives beside those of `run`.
    fn adds(&self, _run: &Run) -> Option<(String, String)> {
        None
    }
}

/// Every promise in turn. Needs a tokio runtime with its I/O and time drivers.
pub async fn kept_by(bench: &impl Bench) {
    the_tool_gets_exactly_the_run(bench).await;
    a_run_starts_once(bench).await;
    not_started_means_not_started(bench).await;
    output_is_whole_or_said_not_to_be(bench).await;
    a_status_is_what_a_starter_would_see(bench).await;
    messages_keep_their_end(bench).await;
    a_dropped_call_is_stopped(bench).await;
    nothing_starts_before_the_host_agrees(bench).await;
    runs_go_on_side_by_side(bench).await;
    a_run_is_stopped_beside_another(bench).await;
}

struct Record(tempfile::TempDir);
impl Record {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn path(&self) -> &Path {
        self.0.path()
    }
    fn starts(&self) -> usize {
        self.size("starts")
    }
    fn size(&self, file: &str) -> usize {
        fs::read(self.path().join(file)).map_or(0, |bytes| bytes.len())
    }
}

fn run(bench: &impl Bench, record: &Record, words: &[&str]) -> Run {
    let words = std::iter::once(record.path().to_str().unwrap()).chain(words.iter().copied());
    Run {
        tool: bench.tool(),
        words: words.map(str::to_owned).collect(),
        input: None,
        folder: None,
        environment: None,
    }
}

async fn end(bench: &impl Bench, run: Run, limits: &Limits) -> Outcome {
    bench.delivery().deliver(run, limits).await.unwrap()
}

/// Promise 1. A run that the delivery will not carry as it is may be refused,
/// but then it did not start.
async fn the_tool_gets_exactly_the_run(bench: &impl Bench) {
    let words = [
        "",
        " a  b ",
        "$HOME `id` $(id) %PATH% * ? ~",
        "\"'\\",
        "\\\"",
        "line\nend\r\ttab",
        "héllo 🦀",
        "-x",
        "--",
        "--a=b",
    ];
    let folder = tempfile::tempdir().unwrap();
    let folder = as_seen(folder.path());
    let own_folder = std::env::current_dir().unwrap();
    let mut own_environment: Vec<_> = std::env::vars().collect();
    own_environment.sort_unstable();
    let given = vec![
        ("EMPTY".into(), String::new()),
        ("ONE".into(), "a = b\nc".into()),
    ];
    let inputs = [
        None,
        Some(Vec::new()),
        Some(b"a\0b\r\n\xff".to_vec()),
        Some(vec![b'x'; 3 << 20]),
    ];
    let mut plain = 0;
    for input in inputs {
        for folder in [None, Some(&folder)] {
            for environment in [None, Some(&given)] {
                let record = Record::new();
                let told: Vec<_> = std::iter::once("tell").chain(words).collect();
                let run = Run {
                    input: input.clone(),
                    folder: folder.cloned(),
                    environment: environment.cloned(),
                    ..run(bench, &record, &told)
                };
                let adds = bench.adds(&run);
                let ended = match bench.delivery().deliver(run, &Limits::default()).await {
                    Ok(ended) => ended,
                    Err(refused) => {
                        assert_eq!(record.starts(), 0, "{refused:?}");
                        continue;
                    }
                };
                assert_eq!(ended.status, Status::Exit(0));
                let folder_seen = folder.unwrap_or(&own_folder).display();
                let mut environment_seen = environment.unwrap_or(&own_environment).clone();
                environment_seen.extend(adds);
                environment_seen.sort_unstable();
                let expected =
                    format!("{words:?}\n{input:?}\nfalse\n{folder_seen}\n{environment_seen:?}");
                let saw = fs::read_to_string(record.path().join("saw")).unwrap();
                assert!(
                    saw == expected,
                    "saw {}\nnot {}",
                    start(&saw),
                    start(&expected)
                );
                plain += usize::from(folder.is_none() && environment.is_none());
            }
        }
    }
    assert!(plain > 1, "a run with nothing special was refused");
}

/// The folder as a program that runs in it sees it. macOS has a link in the way.
fn as_seen(folder: &Path) -> PathBuf {
    match cfg!(windows) {
        true => folder.to_owned(),
        false => folder.canonicalize().unwrap(),
    }
}

fn start(text: &str) -> String {
    text.chars().take(600).collect()
}

/// Promise 2, for an answer and for a failure of the tool.
async fn a_run_starts_once(bench: &impl Bench) {
    for status in [0, 1, 70, 126, 127] {
        let record = Record::new();
        let run = run(bench, &record, &["exit", &status.to_string()]);
        let ended = end(bench, run, &Limits::default()).await;
        assert_eq!(ended.status, Status::Exit(status));
        assert_eq!(ended.output, Ok(Vec::new()));
        assert_eq!(record.starts(), 1);
    }
}

/// Promise 3, for a tool that the delivery does not have, whose name is close,
/// and for a folder that is not there.
async fn not_started_means_not_started(bench: &impl Bench) {
    let record = Record::new();
    let mut run = run(bench, &record, &["exit", "0"]);
    run.tool = Tool {
        name: format!("{}-that-is-missing", run.tool.name),
        program: None,
    };
    let result = bench.delivery().deliver(run, &Limits::default()).await;
    assert_eq!(result, Err(NotStarted::NoTool));
    let mut run = self::run(bench, &record, &["exit", "0"]);
    run.folder = Some(record.path().join("missing"));
    let result = bench.delivery().deliver(run, &Limits::default()).await;
    assert!(matches!(result, Err(NotStarted::Refused(_))), "{result:?}");
    assert_eq!(record.starts(), 0);
}

/// Promises 4 and 6. A part is never given as the whole, and passing the limit
/// does not start the tool again.
async fn output_is_whole_or_said_not_to_be(bench: &impl Bench) {
    let limits = Limits {
        output: 200_000,
        messages: 10,
    };
    for (size, whole) in [
        (0, true),
        (200_000, true),
        (200_001, false),
        (3 << 20, false),
    ] {
        let record = Record::new();
        let run = run(bench, &record, &["write", &size.to_string(), "0"]);
        let ended = end(bench, run, &limits).await;
        match ended.output {
            Ok(output) => {
                assert!(whole, "{size}");
                assert_eq!(output.len(), size);
                assert!(
                    output
                        .iter()
                        .zip(0..)
                        .all(|(&b, i): (_, usize)| b == (i % 251) as u8)
                );
                assert_eq!(ended.status, Status::Exit(0));
            }
            Err(why) => {
                assert!(!whole, "{size}");
                assert_eq!(why, NotWhole::TooLong);
                assert!(matches!(ended.status, Status::Unknown(_)));
            }
        }
        assert_eq!(record.starts(), 1);
    }
}

/// Promise 5.
async fn a_status_is_what_a_starter_would_see(bench: &impl Bench) {
    let seen = |asked: i64| match cfg!(windows) {
        true => (asked as i32).cast_unsigned(),
        false => u32::from(asked as u8),
    };
    for asked in [255, 256, 257, -1] {
        let record = Record::new();
        let run = run(bench, &record, &["exit", &asked.to_string()]);
        let ended = end(bench, run, &Limits::default()).await;
        assert_eq!(ended.status, Status::Exit(seen(asked)), "{asked}");
    }
}

/// Promise 6, for the messages.
async fn messages_keep_their_end(bench: &impl Bench) {
    let limits = Limits {
        output: 10,
        messages: 100,
    };
    let record = Record::new();
    let run = run(bench, &record, &["write", "0", "300000"]);
    let ended = end(bench, run, &limits).await;
    assert_eq!(ended.status, Status::Exit(0));
    let last: Vec<_> = (299_900..300_000).map(|i| (i % 251) as u8).collect();
    assert_eq!(ended.messages.bytes, last);
    assert_eq!(ended.messages.omitted, 299_900);
}

/// Promise 7. The witness goes on for a minute unless it is stopped.
async fn a_dropped_call_is_stopped(bench: &impl Bench) {
    let record = Record::new();
    let delivery = bench.delivery();
    let limits = Limits::default();
    let call = delivery.deliver(run(bench, &record, &["last"]), &limits);
    let midway = async {
        while record.size("ticks") < 3 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    {
        let call = std::pin::pin!(call);
        tokio::select! {
            ended = call => panic!("ended by itself: {ended:?}"),
            () = midway => {}
        }
    }
    let ticks = record.size("ticks");
    assert!(ticks < 3000, "the drop waited for it to end by itself");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(record.size("ticks"), ticks, "it went on after the drop");
    assert_eq!(record.starts(), 1);
}

/// Promise 8.
async fn nothing_starts_before_the_host_agrees(bench: &impl Bench) {
    for answer in [Err("the host said no".to_owned()), Ok(())] {
        let record = Record::new();
        let folder = as_seen(record.path());
        let asked = RefCell::new(Vec::new());
        let delivery = bench.asking(async |start: &Start<'_>| {
            assert_eq!(record.starts(), 0);
            let input = start.input.map(<[u8]>::to_vec);
            asked
                .borrow_mut()
                .push((start.words.to_vec(), input, start.folder.to_owned()));
            answer.clone()
        });
        let run = Run {
            input: Some(b"given".to_vec()),
            folder: Some(folder.clone()),
            ..run(bench, &record, &["exit", "0"])
        };
        let (words, input) = (run.words.clone(), run.input.clone());
        let result = delivery.deliver(run, &Limits::default()).await;
        match &answer {
            Ok(()) => assert_eq!(result.unwrap().status, Status::Exit(0)),
            Err(why) => assert_eq!(result, Err(NotStarted::Refused(why.clone()))),
        }
        assert_eq!(record.starts(), usize::from(answer.is_ok()));
        assert_eq!(*asked.borrow(), [(words, input, folder)]);
    }
}

/// Promise 9. Each of the two ends only after the other has done something.
async fn runs_go_on_side_by_side(bench: &impl Bench) {
    let record = Record::new();
    let limits = Limits::default();
    let (one, two) = tokio::join!(
        end(bench, run(bench, &record, &["meet", "a", "b"]), &limits),
        end(bench, run(bench, &record, &["meet", "b", "a"]), &limits),
    );
    assert_eq!((one.status, two.status), (Status::Exit(0), Status::Exit(0)));
    assert_eq!(record.starts(), 2);
}

/// Promises 7 and 9. The other run is in the middle, and ends as it would alone.
async fn a_run_is_stopped_beside_another(bench: &impl Bench) {
    let record = Record::new();
    let delivery = bench.delivery();
    let limits = Limits::default();
    let mut stopped = Box::pin(delivery.deliver(run(bench, &record, &["last"]), &limits));
    let mut other = Box::pin(end(
        bench,
        run(bench, &record, &["meet", "a", "b"]),
        &limits,
    ));
    let both_are_there = async {
        while record.size("ticks") < 3 || record.size("a") == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::select! {
        ended = &mut stopped => panic!("ended by itself: {ended:?}"),
        ended = &mut other => panic!("ended alone: {ended:?}"),
        () = both_are_there => {}
    }
    drop(stopped);
    let ticks = record.size("ticks");
    fs::write(record.path().join("b"), "").unwrap();
    assert_eq!(other.await.status, Status::Exit(0));
    assert_eq!(record.size("ticks"), ticks, "it went on after the drop");
}
