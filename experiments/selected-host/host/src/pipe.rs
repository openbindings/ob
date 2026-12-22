//! Bounded POSIX pipe transport for one direct child, for this experiment only.
//!
//! Pump threads (input, output, stderr reader, stderr forwarder) report to a
//! supervisor that polls the child, the deadline and a cancellation flag.
//! Each pump holds one fixed buffer, so memory is bounded; framing is the
//! application's. Clean input EOF only closes the child's stdin, output keeps
//! flowing. On any host failure or cancellation the child is killed and
//! reaped, and a truncated input never reaches it as EOF: its stdin is closed
//! only after it stopped. Completion waits on the child's pipes, never on a
//! peer: pumps blocked on host stdin, host stdout or `diagnostics` are not
//! joined; the supervisor returns and the process exits.
use crate::config::Entry;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

const CHUNK: usize = 64 * 1024;
const POLL: Duration = Duration::from_millis(10);
/// How long a finished call waits for provider stderr to reach `diagnostics`.
const FLUSH_GRACE: Duration = Duration::from_millis(500);
/// Provider stderr forwarded at most; the rest is drained and discarded.
pub const MAX_STDERR_BYTES: u64 = 64 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The provider exited with this status after its output ended.
    Exited(i32),
    /// The provider was ended by this signal.
    Signaled(i32),
    /// A host failure or cancellation; the provider was killed and reaped.
    Failed(String),
}

impl Outcome {
    pub fn exit_code(&self) -> i32 {
        match self {
            Outcome::Exited(code) => *code,
            Outcome::Signaled(signal) => 128 + signal,
            Outcome::Failed(_) => crate::HOST_FAILURE,
        }
    }
}

enum Event {
    InputEnd,
    /// Over the limit or unreadable. Carries the provider's stdin so that it
    /// is closed only after the provider is stopped.
    InputFailed(String, ChildStdin),
    OutputEnd,
    OutputFailed(String),
    /// The provider's stderr reached EOF.
    StderrEnd,
    /// Everything queued for `diagnostics` was written.
    DiagnosticsFlushed,
}

/// Run `entry`'s program in `/` with a cleared environment, streaming `input`
/// to it and its stdout to `output`, its stderr (bounded) to `diagnostics`.
/// Setting `cancel` stops and reaps the provider.
pub fn run<I, O, D>(
    entry: &Entry,
    input: I,
    output: O,
    diagnostics: D,
    cancel: &AtomicBool,
) -> Outcome
where
    I: Read + Send + 'static,
    O: Write + Send + 'static,
    D: Write + Send + 'static,
{
    if cancel.load(Ordering::SeqCst) {
        return Outcome::Failed("cancelled before start".into());
    }
    let spawned = Command::new(&entry.program)
        .args(&entry.args)
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) => return Outcome::Failed(format!("cannot start provider: {e}")),
    };
    let deadline = Instant::now() + entry.limits.timeout;
    let (tx, rx) = mpsc::channel();
    let stdin = child.stdin.take().expect("piped");
    let stdout = child.stdout.take().expect("piped");
    let stderr = child.stderr.take().expect("piped");
    spawn_input(input, stdin, entry.limits.max_input_bytes, tx.clone());
    spawn_output(stdout, output, entry.limits.max_output_bytes, tx.clone());
    spawn_stderr(stderr, diagnostics, tx);

    let mut status: Option<ExitStatus> = None;
    let mut output_done = false;
    // Set when provider stderr ends: forwarding it gets until then.
    let mut flush_by: Option<Instant> = None;
    let mut flushed = false;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return fail(&mut child, "cancelled by signal".into());
        }
        if status.is_none() {
            match child.try_wait() {
                Ok(done) => status = done,
                Err(e) => return fail(&mut child, format!("cannot poll provider: {e}")),
            }
        }
        let now = Instant::now();
        if let (Some(status), true, Some(by)) = (status, output_done, flush_by)
            && (flushed || now >= by)
        {
            return finished(&mut child, status, &rx);
        }
        if now >= deadline {
            let why = if status.is_some() {
                "provider exited but its pipes stayed open past the timeout"
            } else {
                "provider timed out"
            };
            return fail(&mut child, why.into());
        }
        match rx.recv_timeout(POLL.min(deadline - now)) {
            Ok(Event::InputEnd) => {}
            Ok(Event::InputFailed(why, stdin)) => return fail_closing(&mut child, why, stdin),
            Ok(Event::OutputEnd) => output_done = true,
            Ok(Event::OutputFailed(why)) => return fail(&mut child, why),
            Ok(Event::StderrEnd) => flush_by = Some((Instant::now() + FLUSH_GRACE).min(deadline)),
            Ok(Event::DiagnosticsFlushed) => flushed = true,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => thread::sleep(POLL),
        }
    }
}

/// The provider ended and its pipes closed. An input failure the pump
/// already reported still wins: the provider never got all of its input.
fn finished(child: &mut Child, status: ExitStatus, rx: &Receiver<Event>) -> Outcome {
    while let Ok(event) = rx.try_recv() {
        if let Event::InputFailed(why, stdin) = event {
            return fail_closing(child, why, stdin);
        }
    }
    match (status.code(), status.signal()) {
        (Some(code), _) => Outcome::Exited(code),
        (None, Some(signal)) => Outcome::Signaled(signal),
        (None, None) => Outcome::Failed("provider ended without a status".into()),
    }
}

/// Kill (if still running) and reap the direct child.
fn fail(child: &mut Child, why: String) -> Outcome {
    let _ = child.kill();
    let _ = child.wait();
    Outcome::Failed(why)
}

/// Stop the provider first, then close its stdin, so it never reads EOF
/// after a truncated prefix.
fn fail_closing(child: &mut Child, why: String, stdin: ChildStdin) -> Outcome {
    let outcome = fail(child, why);
    drop(stdin);
    outcome
}

fn spawn_input<I: Read + Send + 'static>(
    mut input: I,
    mut sink: ChildStdin,
    max: u64,
    tx: Sender<Event>,
) {
    thread::spawn(move || {
        let mut buf = vec![0; CHUNK];
        let mut total = 0u64;
        let failure = loop {
            let n = match input.read(&mut buf) {
                Ok(0) => break None,
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => break Some(format!("cannot read input: {e}")),
            };
            total += n as u64;
            if total > max {
                break Some("input exceeds maxInputBytes".to_owned());
            }
            // A provider that stops reading (closes stdin or exits) ends
            // input without failing the call; its exit status decides.
            if sink.write_all(&buf[..n]).is_err() {
                break None;
            }
        };
        match failure {
            None => {
                drop(sink);
                let _ = tx.send(Event::InputEnd);
            }
            // The supervisor owns stdin from here and closes it after the kill.
            Some(why) => {
                let _ = tx.send(Event::InputFailed(why, sink));
            }
        }
    });
}

fn spawn_output<R: Read + Send + 'static, O: Write + Send + 'static>(
    mut source: R,
    mut output: O,
    max: u64,
    tx: Sender<Event>,
) {
    thread::spawn(move || {
        let mut buf = vec![0; CHUNK];
        let mut total = 0u64;
        let event = loop {
            let n = match source.read(&mut buf) {
                Ok(0) => break Event::OutputEnd,
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => break Event::OutputFailed(format!("cannot read provider output: {e}")),
            };
            // Deliver exactly the bytes within the limit, then fail.
            let allowed = n.min((max - total) as usize);
            total += n as u64;
            if let Err(e) = output
                .write_all(&buf[..allowed])
                .and_then(|()| output.flush())
            {
                break Event::OutputFailed(format!("cannot write output: {e}"));
            }
            if allowed < n {
                break Event::OutputFailed("provider output exceeds maxOutputBytes".into());
            }
        };
        let _ = tx.send(event);
    });
}

/// Reading provider stderr is separate from writing `diagnostics`, so a
/// diagnostics sink nobody drains cannot hold the call open. At most
/// MAX_STDERR_BYTES plus a note are ever queued.
fn spawn_stderr<R: Read + Send + 'static, D: Write + Send + 'static>(
    mut source: R,
    mut diagnostics: D,
    tx: Sender<Event>,
) {
    let (queue, queued) = mpsc::channel::<Vec<u8>>();
    let flushed = tx.clone();
    thread::spawn(move || {
        // Best effort; this thread is never waited on beyond FLUSH_GRACE.
        for chunk in queued {
            let _ = diagnostics.write_all(&chunk);
        }
        let _ = diagnostics.flush();
        let _ = flushed.send(Event::DiagnosticsFlushed);
    });
    thread::spawn(move || {
        let mut buf = vec![0; 8 * 1024];
        let mut total = 0u64;
        loop {
            let n = match source.read(&mut buf) {
                Ok(n) if n > 0 => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                _ => break,
            };
            let allowed = n.min(MAX_STDERR_BYTES.saturating_sub(total) as usize);
            total += n as u64;
            if allowed > 0 {
                let _ = queue.send(buf[..allowed].to_vec());
            }
        }
        if total > MAX_STDERR_BYTES {
            let note = format!(
                "\nhost13: provider stderr truncated: {total} bytes, {MAX_STDERR_BYTES} shown\n"
            );
            let _ = queue.send(note.into_bytes());
        }
        drop(queue);
        let _ = tx.send(Event::StderrEnd);
    });
}
