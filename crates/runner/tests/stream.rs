//! Standard output that is handed on while the program runs.
#![cfg(unix)]
use ob_runner::{Cause, Ended, Failure, Limits, Program, stream};
use rustix::process::{Pid, test_kill_process};
use std::{
    fs,
    ops::ControlFlow::{self, Break, Continue},
    path::Path,
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};

const PROBE: &str = env!("CARGO_BIN_EXE_ob-runner-probe");
const LIMITS: Limits = Limits {
    // It does not hold for what is handed on.
    stdout: 1,
    stderr: 64 << 10,
    stop: Duration::from_secs(5),
    linger: Duration::from_millis(500),
};

async fn call(
    file: &str,
    words: &[&str],
    folder: &Path,
    take: impl AsyncFnMut(&[u8]) -> ControlFlow<()>,
) -> Result<Ended, Failure> {
    let words: Vec<_> = words.iter().map(|word| (*word).to_owned()).collect();
    let program = Program {
        file: Path::new(file),
        words: &words,
        stdin: None,
        folder,
        environment: None,
        mark: None,
    };
    let call = stream(&program, &LIMITS, take);
    timeout(Duration::from_secs(20), call)
        .await
        .expect("the call ends")
}

/// Every process that noted its start in the folder has gone.
async fn assert_gone(folder: &Path, starts: usize) {
    let noted = fs::read_to_string(folder.join("starts")).unwrap();
    let started = noted.lines().map(|id| Pid::from_raw(id.parse().unwrap()));
    let started: Vec<_> = started.map(Option::unwrap).collect();
    assert_eq!(started.len(), starts);
    for _ in 0..400 {
        if started.iter().all(|&id| test_kill_process(id).is_err()) {
            return;
        }
        sleep(Duration::from_millis(5)).await;
    }
    panic!("something is left of {started:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn a_piece_comes_while_the_program_runs_and_a_break_stops_it() {
    let folder = tempfile::tempdir().unwrap();
    let mut seen = Vec::new();
    let end = call(PROBE, &["say=one", "sleep"], folder.path(), async |piece| {
        seen.extend_from_slice(piece);
        Break(())
    });
    let end = end.await;
    let unwanted = matches!(
        &end,
        Err(Failure::Started {
            cause: Cause::Unwanted,
            ..
        })
    );
    assert!(unwanted, "{end:?}");
    assert_eq!(seen, b"one");
    assert_gone(folder.path(), 1).await;
}

/// It counts the blocks that it could write.
const COUNTS: &str = "i=0; while [ $i -lt 400 ]; do printf '%4096s' ''; i=$((i+1)); echo $i > now; mv now count; done; echo gone >&2; exit 4";

#[tokio::test(flavor = "current_thread")]
async fn the_program_waits_for_a_slow_taker_and_nothing_is_lost() {
    let folder = tempfile::tempdir().unwrap();
    let count = || {
        let count = fs::read_to_string(folder.path().join("count")).unwrap();
        count.trim().parse::<usize>().unwrap()
    };
    let (mut taken, mut waited) = (0, false);
    let end = call("/bin/sh", &["-c", COUNTS], folder.path(), async |piece| {
        taken += piece.len();
        if !waited {
            waited = true;
            sleep(Duration::from_secs(1)).await;
            let before = count();
            sleep(Duration::from_millis(500)).await;
            assert_eq!(count(), before, "it went on");
            // What one piece and the pipe hold, at most.
            assert!(before * 4096 <= 3 * (64 << 10), "{before}");
        }
        Continue(())
    });
    let end = end.await.unwrap();
    assert_eq!((end.status.code(), taken), (Some(4), 400 * 4096));
    assert!(end.stdout.is_empty());
    assert_eq!(end.stderr.bytes, b"gone\n");
}

/// The time that the taker needs is not time in which the output stayed open.
#[tokio::test(flavor = "current_thread")]
async fn a_slow_taker_still_gets_all_of_a_program_that_has_ended() {
    let folder = tempfile::tempdir().unwrap();
    let mut taken = 0;
    let steps = ["fill=100000", "exit=3"];
    let end = call(PROBE, &steps, folder.path(), async |piece| {
        taken += piece.len();
        sleep(LIMITS.linger * 3).await;
        Continue(())
    });
    assert_eq!(end.await.unwrap().status.code(), Some(3));
    assert_eq!(taken, 100_000);
}

#[tokio::test(flavor = "current_thread")]
async fn endless_output_of_what_is_left_behind_does_not_hide_the_end() {
    let folder = tempfile::tempdir().unwrap();
    let steps = ["child=flood", "exit=3"];
    // The pipe is full again whenever it is read.
    let end = call(PROBE, &steps, folder.path(), async |_| {
        sleep(Duration::from_millis(5)).await;
        Continue(())
    });
    let end = end.await;
    assert!(
        matches!(&end, Err(Failure::Started { cause: Cause::OutputHeld(status), .. })
            if status.code() == Some(3)),
        "{end:?}"
    );
    assert_gone(folder.path(), 2).await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_call_dropped_while_the_taker_waits_stops_the_program() {
    let folder = tempfile::tempdir().unwrap();
    let call = call(PROBE, &["flood"], folder.path(), async |_| {
        std::future::pending().await
    });
    let ended = timeout(Duration::from_secs(1), call).await;
    assert!(ended.is_err());
    assert_gone(folder.path(), 1).await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_call_dropped_while_the_program_is_silent_stops_it() {
    let folder = tempfile::tempdir().unwrap();
    let mut seen = Vec::new();
    let call = call(PROBE, &["say=one", "sleep"], folder.path(), async |piece| {
        seen.extend_from_slice(piece);
        Continue(())
    });
    let ended = timeout(Duration::from_secs(1), call).await;
    assert!(ended.is_err());
    assert_eq!(seen, b"one");
    assert_gone(folder.path(), 1).await;
}

/// A flood of messages does not keep the output waiting.
#[tokio::test(flavor = "current_thread")]
async fn lines_come_while_standard_error_is_flooded() {
    let folder = tempfile::tempdir().unwrap();
    let words = [
        "-c",
        "yes >&2 & for i in 1 2 3; do sleep 0.2; echo $i; done; kill $!; wait $!; exit 5",
    ];
    let begun = Instant::now();
    let mut came = Vec::new();
    let end = call("/bin/sh", &words, folder.path(), async |piece| {
        came.push((piece.to_vec(), begun.elapsed()));
        Continue(())
    });
    assert_eq!(end.await.unwrap().status.code(), Some(5));
    let lines: Vec<_> = came.iter().flat_map(|(line, _)| line).copied().collect();
    assert_eq!(lines, b"1\n2\n3\n");
    // They did not all come at the end.
    let apart = came[came.len() - 1].1 - came[0].1;
    assert!(apart > Duration::from_millis(100), "{apart:?}");
}
