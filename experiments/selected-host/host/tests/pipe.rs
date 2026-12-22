//! Transport behaviour with synthetic local `/bin/sh` providers. The child's
//! environment is empty, so scripts name utilities by absolute path.
use host13::config::{Entry, Limits};
use host13::pipe::{MAX_STDERR_BYTES, Outcome, run};
use std::fs;
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static NOT_CANCELLED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);

impl Sink {
    fn bytes(&self) -> Vec<u8> {
        self.0.lock().unwrap().clone()
    }
}

impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Output whose reader has gone away.
struct Broken;

impl Write for Broken {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Host stdin that never delivers a byte or EOF, or a sink nobody drains.
struct Blocked;

impl Read for Blocked {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        loop {
            thread::sleep(Duration::from_secs(3600));
        }
    }
}

impl Write for Blocked {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        loop {
            thread::sleep(Duration::from_secs(3600));
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Host input that delivers `prefix`, waits until the provider is `ready`,
/// then yields `extra` or, without it, a read error. It never reaches EOF.
struct Truncated {
    prefix: Option<Vec<u8>>,
    ready: PathBuf,
    extra: Option<Vec<u8>>,
}

impl Read for Truncated {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let bytes = match self.prefix.take() {
            Some(prefix) => prefix,
            None => {
                appears(&self.ready);
                self.extra
                    .take()
                    .ok_or_else(|| io::Error::other("synthetic read failure"))?
            }
        };
        buf[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}

/// Reads one line, marks `ready`, and marks `eof` if it ever reaches EOF:
/// the effect a truncated or cancelled stream must never trigger.
const SENTINEL: &str =
    r#"read -r line; : > "$1/ready"; while read -r line; do :; done; : > "$1/eof""#;

fn sentinel(dir: &Path, limits: Limits) -> Entry {
    Entry {
        args: vec![
            "-c".into(),
            SENTINEL.into(),
            "sh".into(),
            dir.to_str().unwrap().into(),
        ],
        ..sh("", limits)
    }
}

/// A fresh directory; each test removes only the directories it made.
fn scratch(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("host13-pipe-{name}-{}-{nanos}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    dir
}

fn appears(path: &Path) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while !path.exists() && Instant::now() < end {
        thread::sleep(Duration::from_millis(2));
    }
    path.exists()
}

fn sh(script: &str, limits: Limits) -> Entry {
    Entry {
        name: "t".into(),
        operation: "op".into(),
        program: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), script.into()],
        limits,
    }
}

fn call(script: &str, input: &[u8], limits: Limits) -> (Outcome, Vec<u8>, Vec<u8>) {
    let (out, err) = (Sink::default(), Sink::default());
    let outcome = run(
        &sh(script, limits),
        Cursor::new(input.to_vec()),
        out.clone(),
        err.clone(),
        &NOT_CANCELLED,
    );
    (outcome, out.bytes(), err.bytes())
}

fn limits() -> Limits {
    Limits::default()
}

#[test]
fn streams_exact_bytes_and_status() {
    let input = b"\x00binary\xff\nframes";
    let (outcome, out, _) = call("exec /bin/cat", input, limits());
    assert_eq!((outcome, out.as_slice()), (Outcome::Exited(0), &input[..]));
}

#[test]
fn late_failure_keeps_delivered_bytes_and_status() {
    let (outcome, out, err) = call("printf partial; echo oops >&2; exit 3", b"", limits());
    assert_eq!(outcome, Outcome::Exited(3));
    assert_eq!(outcome.exit_code(), 3);
    assert_eq!(
        (out.as_slice(), err.as_slice()),
        (&b"partial"[..], &b"oops\n"[..])
    );
}

#[test]
fn signal_is_reported() {
    let (outcome, _, _) = call("kill -TERM $$", b"", limits());
    assert_eq!(outcome, Outcome::Signaled(15));
    assert_eq!(outcome.exit_code(), 143);
}

#[test]
fn input_eof_is_independent_of_output() {
    let (outcome, out, _) = call("/bin/cat; echo done", b"in\n", limits());
    assert_eq!(
        (outcome, out.as_slice()),
        (Outcome::Exited(0), &b"in\ndone\n"[..])
    );
}

#[test]
fn early_and_large_output_before_reading_does_not_deadlock() {
    let input = vec![b'i'; 1 << 20];
    let (outcome, out, _) = call(
        "/usr/bin/head -c 1048576 /dev/zero; exec /bin/cat",
        &input,
        limits(),
    );
    assert_eq!(outcome, Outcome::Exited(0));
    assert_eq!(out.len(), 2 << 20);
    assert!(out[..1 << 20].iter().all(|b| *b == 0) && out[1 << 20..] == input[..]);
}

#[test]
fn provider_that_stops_reading_decides_by_its_status() {
    let input = vec![b'i'; 4 << 20];
    let (outcome, out, _) = call("exec 0<&-; echo ok", &input, limits());
    assert_eq!(
        (outcome, out.as_slice()),
        (Outcome::Exited(0), &b"ok\n"[..])
    );
}

#[test]
fn blocked_host_stdin_does_not_hold_a_finished_call() {
    let started = Instant::now();
    let out = Sink::default();
    let outcome = run(
        &sh("echo hi", limits()),
        Blocked,
        out.clone(),
        Sink::default(),
        &NOT_CANCELLED,
    );
    assert_eq!(
        (outcome, out.bytes()),
        (Outcome::Exited(0), b"hi\n".to_vec())
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn undrained_diagnostics_do_not_hold_a_finished_call() {
    let started = Instant::now();
    let out = Sink::default();
    let outcome = run(
        &sh("echo d >&2; echo ok", limits()),
        Cursor::new(Vec::new()),
        out.clone(),
        Blocked,
        &NOT_CANCELLED,
    );
    assert_eq!(
        (outcome, out.bytes()),
        (Outcome::Exited(0), b"ok\n".to_vec())
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// 50 trials each: the provider holds a valid prefix and waits, then host
/// input fails. It must be stopped before its stdin closes, every time.
fn truncated_input_never_reads_as_eof(name: &str, extra: Option<&[u8]>, max: u64, why: &str) {
    for trial in 0..50 {
        let dir = scratch(&format!("{name}-{trial}"));
        let input = Truncated {
            prefix: Some(b"prefix\n".to_vec()),
            ready: dir.join("ready"),
            extra: extra.map(<[u8]>::to_vec),
        };
        let limits = Limits {
            max_input_bytes: max,
            ..limits()
        };
        let outcome = run(
            &sentinel(&dir, limits),
            input,
            Sink::default(),
            Sink::default(),
            &NOT_CANCELLED,
        );
        assert!(
            matches!(&outcome, Outcome::Failed(w) if w.contains(why)),
            "trial {trial}: {outcome:?}"
        );
        assert!(
            dir.join("ready").exists(),
            "trial {trial}: provider never got the prefix"
        );
        assert!(
            !dir.join("eof").exists(),
            "trial {trial}: provider read EOF after a truncated prefix"
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn oversize_input_never_reaches_the_provider_as_eof() {
    truncated_input_never_reads_as_eof("oversize", Some(b"x"), 7, "maxInputBytes");
}

#[test]
fn input_read_failure_never_reaches_the_provider_as_eof() {
    truncated_input_never_reads_as_eof(
        "read-error",
        None,
        limits().max_input_bytes,
        "cannot read input",
    );
}

#[test]
fn cancellation_stops_the_provider_before_it_sees_eof() {
    let dir = scratch("cancel");
    let cancel = AtomicBool::new(false);
    let input = Cursor::new(b"prefix\n".to_vec()).chain(Blocked);
    let outcome = thread::scope(|s| {
        s.spawn(|| {
            appears(&dir.join("ready"));
            cancel.store(true, Ordering::SeqCst);
        });
        run(
            &sentinel(&dir, limits()),
            input,
            Sink::default(),
            Sink::default(),
            &cancel,
        )
    });
    assert!(
        matches!(&outcome, Outcome::Failed(w) if w.contains("cancelled")),
        "{outcome:?}"
    );
    assert!(dir.join("ready").exists(), "provider never got the prefix");
    assert!(
        !dir.join("eof").exists(),
        "provider read EOF after cancellation"
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn cancelled_before_start_runs_nothing() {
    let dir = scratch("precancel");
    let outcome = run(
        &sentinel(&dir, limits()),
        Cursor::new(Vec::new()),
        Sink::default(),
        Sink::default(),
        &AtomicBool::new(true),
    );
    assert!(matches!(&outcome, Outcome::Failed(_)), "{outcome:?}");
    assert!(!dir.join("ready").exists() && !dir.join("eof").exists());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn provider_runs_in_the_root_directory() {
    let (outcome, out, _) = call("pwd", b"", limits());
    assert_eq!((outcome, out.as_slice()), (Outcome::Exited(0), &b"/\n"[..]));
}

#[test]
fn environment_is_cleared() {
    let entry = Entry {
        program: PathBuf::from("/usr/bin/env"),
        args: Vec::new(),
        ..sh("", limits())
    };
    let out = Sink::default();
    let outcome = run(
        &entry,
        Cursor::new(Vec::new()),
        out.clone(),
        Sink::default(),
        &NOT_CANCELLED,
    );
    assert_eq!((outcome, out.bytes()), (Outcome::Exited(0), Vec::new()));
}

#[test]
fn timeout_kills_and_fails() {
    let started = Instant::now();
    let short = Limits {
        timeout: Duration::from_millis(200),
        ..limits()
    };
    let (outcome, out, _) = call("printf early; exec /bin/sleep 10", b"", short);
    assert!(
        matches!(&outcome, Outcome::Failed(why) if why.contains("timed out")),
        "{outcome:?}"
    );
    assert_eq!(outcome.exit_code(), host13::HOST_FAILURE);
    assert_eq!(out, b"early");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn output_limit_delivers_exactly_the_limit_then_fails() {
    let small = Limits {
        max_output_bytes: 10,
        ..limits()
    };
    let (outcome, out, _) = call("/usr/bin/head -c 100 /dev/zero", b"", small.clone());
    assert!(
        matches!(&outcome, Outcome::Failed(why) if why.contains("maxOutputBytes")),
        "{outcome:?}"
    );
    assert_eq!(out, vec![0; 10]);
    let (outcome, out, _) = call("/usr/bin/head -c 10 /dev/zero", b"", small);
    assert_eq!((outcome, out.len()), (Outcome::Exited(0), 10));
}

#[test]
fn input_limit_fails() {
    let small = Limits {
        max_input_bytes: 10,
        ..limits()
    };
    let (outcome, _, _) = call("exec /bin/cat", &[b'x'; 11], small.clone());
    assert!(
        matches!(&outcome, Outcome::Failed(why) if why.contains("maxInputBytes")),
        "{outcome:?}"
    );
    let (outcome, out, _) = call("exec /bin/cat", &[b'x'; 10], small);
    assert_eq!((outcome, out.len()), (Outcome::Exited(0), 10));
}

#[test]
fn broken_output_cancels_the_provider() {
    let started = Instant::now();
    let outcome = run(
        &sh("while :; do echo x; done", limits()),
        Cursor::new(Vec::new()),
        Broken,
        Sink::default(),
        &NOT_CANCELLED,
    );
    assert!(
        matches!(&outcome, Outcome::Failed(why) if why.contains("cannot write output")),
        "{outcome:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn stderr_is_bounded_and_drained() {
    let (outcome, out, err) = call(
        "/usr/bin/head -c 300000 /dev/zero >&2; echo ok",
        b"",
        limits(),
    );
    assert_eq!(
        (outcome, out.as_slice()),
        (Outcome::Exited(0), &b"ok\n"[..])
    );
    let note = &err[MAX_STDERR_BYTES as usize..];
    assert!(String::from_utf8_lossy(note).contains("truncated: 300000 bytes"));
}

#[test]
fn unstartable_program_fails() {
    let entry = Entry {
        program: PathBuf::from("/nonexistent/provider"),
        ..sh("", limits())
    };
    let outcome = run(
        &entry,
        Cursor::new(Vec::new()),
        Sink::default(),
        Sink::default(),
        &NOT_CANCELLED,
    );
    assert!(matches!(outcome, Outcome::Failed(_)));
}
