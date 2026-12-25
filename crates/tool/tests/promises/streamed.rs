//! What a delivery promises beyond the eight, to a caller that uses the output
//! while the tool writes it. The witness is the tool.
use ob_tool::{Deliver, Limits, NotStarted, NotWhole, Outcome, Run, Status, Stream};
use std::{
    cell::Cell,
    fs,
    ops::ControlFlow::{Break, Continue},
    path::Path,
    time::Duration,
};

/// Collects the pieces of a stream into one output, up to the limit.
pub struct Collected<S>(pub S);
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

/// `run` gives a run of the witness with a folder for its record and words.
pub async fn kept_by(delivery: &impl Stream, run: impl Fn(&Path, &[&str]) -> Run) {
    all_of_the_output_is_handed_on_and_none_is_kept(delivery, &run).await;
    a_break_stops_the_run(delivery, &run).await;
    the_tool_waits_for_a_slow_caller(delivery, &run).await;
    a_dropped_stream_is_stopped(delivery, &run).await;
}

async fn all_of_the_output_is_handed_on_and_none_is_kept(
    delivery: &impl Stream,
    run: impl Fn(&Path, &[&str]) -> Run,
) {
    let folder = tempfile::tempdir().unwrap();
    // The limit on the output is for one that is kept.
    let limits = Limits {
        output: 1,
        messages: 10,
    };
    let mut output = Vec::new();
    let run = run(folder.path(), &["write", "300000", "20"]);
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

async fn a_break_stops_the_run(delivery: &impl Stream, run: impl Fn(&Path, &[&str]) -> Run) {
    let folder = tempfile::tempdir().unwrap();
    let limits = Limits::default();
    let mut pieces = 0;
    let end = delivery.stream(run(folder.path(), &["last"]), &limits, async |_| {
        pieces += 1;
        Break(())
    });
    let end = end.await.unwrap();
    assert_eq!((pieces, end.output), (1, Err(NotWhole::Open)));
    assert!(matches!(end.status, Status::Unknown(_)));
    let ticks = || fs::read(folder.path().join("ticks")).unwrap().len();
    let before = ticks();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(ticks(), before);
}

/// What was written and not yet used stays small: a pipe holds 64 KiB, and one
/// more piece of that size is on its way at each end.
async fn the_tool_waits_for_a_slow_caller(
    delivery: &impl Stream,
    run: impl Fn(&Path, &[&str]) -> Run,
) {
    let folder = tempfile::tempdir().unwrap();
    let written = || fs::read(folder.path().join("written")).map_or(0, |all| all.len());
    let (mut taken, mut ahead) = (0, 0);
    let limits = Limits::default();
    let run = run(folder.path(), &["lines", "100"]);
    let end = delivery.stream(run, &limits, async |piece| {
        tokio::time::sleep(Duration::from_millis(2)).await;
        // The tool notes each line of 16 KiB once it is written.
        ahead = ahead.max((written() * (16 << 10)).saturating_sub(taken));
        taken += piece.len();
        Continue(())
    });
    assert_eq!(end.await.unwrap().status, Status::Exit(0));
    assert_eq!((taken, written()), (100 * (16 << 10), 100));
    assert!(ahead <= 4 * (64 << 10), "{ahead} bytes ahead");
}

async fn a_dropped_stream_is_stopped(delivery: &impl Stream, run: impl Fn(&Path, &[&str]) -> Run) {
    let folder = tempfile::tempdir().unwrap();
    let limits = Limits::default();
    let ticks = || fs::read(folder.path().join("ticks")).map_or(0, |ticks| ticks.len());
    let has_a_piece = Cell::new(false);
    {
        // The caller has a piece, and does nothing with it any more.
        let call = delivery.stream(run(folder.path(), &["last"]), &limits, async |_| {
            has_a_piece.set(true);
            std::future::pending().await
        });
        let midway = async {
            while !has_a_piece.get() || ticks() == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::select! {
            ended = std::pin::pin!(call) => panic!("ended by itself: {ended:?}"),
            () = midway => {}
        }
    }
    let before = ticks();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(ticks(), before);
}
