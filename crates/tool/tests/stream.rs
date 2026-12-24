//! The delivery that starts a program, for a caller that uses the output while
//! the tool writes it.
#![cfg(unix)]
mod promises;

use ob_tool::{
    Deliver, Limits, NotStarted, NotWhole, Outcome, Process, Run, Start, Status, Stream, Tool,
};
use std::{
    fs,
    ops::ControlFlow::{Break, Continue},
    path::{Path, PathBuf},
};

fn run(folder: &Path, words: &[&str]) -> Run {
    let words = std::iter::once(folder.to_str().unwrap()).chain(words.iter().copied());
    Run {
        tool: Tool {
            name: "ob-tool-witness".into(),
            program: None,
        },
        words: words.map(str::to_owned).collect(),
        input: None,
        folder: None,
        environment: None,
    }
}

fn delivery(answer: Result<(), String>) -> Process<impl AsyncFn(&Start<'_>) -> Result<(), String>> {
    let path = PathBuf::from(env!("CARGO_BIN_EXE_ob-tool-witness"));
    Process {
        path: path.parent().unwrap().into(),
        allow: async move |_: &Start<'_>| answer.clone(),
    }
}

/// Collects the pieces of a stream into one output, up to the limit.
struct Collected<S>(S);
impl<S: Stream> Deliver for Collected<S> {
    async fn deliver(&self, run: Run, limits: &Limits) -> Result<Outcome, NotStarted> {
        let (mut output, mut too_long) = (Vec::new(), false);
        let outcome = self.0.stream(run, limits, async |piece| {
            too_long = piece.len() > limits.output - output.len();
            if too_long {
                return Break(());
            }
            output.extend_from_slice(piece);
            Continue(())
        });
        let outcome = outcome.await?;
        let whole = match too_long {
            true => Err(NotWhole::TooLong),
            false => outcome.output.map(|kept| {
                assert_eq!(kept, b"");
                output
            }),
        };
        Ok(Outcome {
            output: whole,
            ..outcome
        })
    }
}

struct Streams;
impl promises::Bench for Streams {
    fn asking<A: AsyncFn(&Start<'_>) -> Result<(), String>>(&self, allow: A) -> impl Deliver {
        let path = PathBuf::from(env!("CARGO_BIN_EXE_ob-tool-witness"));
        let path = path.parent().unwrap().into();
        Collected(Process { path, allow })
    }
    fn tool(&self) -> Tool {
        Tool {
            name: "ob-tool-witness".into(),
            program: None,
        }
    }
    fn adds(&self) -> Option<(String, String)> {
        Some((ob_tool::DEPTH.into(), "1".into()))
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_stream_keeps_the_promises_of_every_delivery() {
    promises::kept_by(&Streams).await;
}

#[tokio::test(flavor = "current_thread")]
async fn all_of_the_output_is_handed_on_and_none_is_kept() {
    let folder = tempfile::tempdir().unwrap();
    // The limit on the output is for one that is kept.
    let limits = Limits {
        output: 1,
        messages: 10,
    };
    let mut output = Vec::new();
    let run = run(folder.path(), &["write", "300000", "20"]);
    let delivery = delivery(Ok(()));
    let end = delivery.stream(run, &limits, async |piece| {
        output.extend_from_slice(piece);
        Continue(())
    });
    let end = end.await.unwrap();
    assert_eq!((end.status, end.output), (Status::Exit(0), Ok(vec![])));
    assert_eq!((end.messages.bytes.len(), end.messages.omitted), (10, 10));
    let expected: Vec<_> = (0..300_000).map(|i| (i % 251) as u8).collect();
    assert!(output == expected);
}

#[tokio::test(flavor = "current_thread")]
async fn a_break_stops_the_run_and_a_refusal_never_starts_it() {
    let folder = tempfile::tempdir().unwrap();
    let (allowed, limits) = (delivery(Ok(())), Limits::default());
    let mut pieces = 0;
    let end = allowed.stream(run(folder.path(), &["last"]), &limits, async |_| {
        pieces += 1;
        Break(())
    });
    let end = end.await.unwrap();
    assert_eq!((pieces, end.output), (1, Err(NotWhole::Open)));
    assert!(matches!(end.status, Status::Unknown(_)));
    let ticks = || fs::read(folder.path().join("ticks")).unwrap().len();
    let before = ticks();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(ticks(), before);

    let folder = tempfile::tempdir().unwrap();
    let refuses = delivery(Err("not this one".to_owned()));
    let run = run(folder.path(), &["exit", "0"]);
    let end = refuses.stream(run, &limits, async |_| panic!("nothing ran"));
    let refused = NotStarted::Refused("not this one".into());
    assert_eq!(end.await, Err(refused));
    assert!(!folder.path().join("starts").exists());
}
