//! The host13 binary end to end: signal cancellation, descriptor hygiene,
//! regular setup files and host streams nobody reads. Synthetic files in a
//! fresh directory under CARGO_TARGET_TMPDIR; `/bin/sh` providers.
use nix::sys::signal::{Signal, kill};
use nix::sys::stat::Mode;
use nix::unistd::{Pid, mkfifo, pipe};
use std::fs;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HOST: &str = env!("CARGO_BIN_EXE_host13");
const OBI: &str = r#"{"openbindings":"0.2.0","operations":{"lookup":{}}}"#;

/// Reads one line, records its pid and readiness, and marks `eof` if it
/// ever reaches EOF: the effect a cancelled call must never trigger.
const SENTINEL: &str = r#"read -r line; echo $$ > "$1/pid"; : > "$1/ready"; while read -r line; do :; done; : > "$1/eof""#;

/// A fresh directory for one test; dropping it removes only that directory.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("host13-cli-{name}-{}-{nanos}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("app.obi.json"), OBI).unwrap();
        Scratch(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// A config whose one entry `p` runs `script` with this directory as `$1`.
    /// Debug quoting is valid JSON for these ASCII strings.
    fn config(&self, script: &str, extra: &str) -> PathBuf {
        let dir = self.0.to_str().unwrap();
        let text = format!(
            r#"{{"entries":[{{"name":"p","operation":"lookup","program":"/bin/sh","args":["-c",{script:?},"sh",{dir:?}],"mode":"pipe"{extra}}}]}}"#
        );
        let path = self.path("config.json");
        fs::write(&path, text).unwrap();
        path
    }

    fn host(&self, obi: &Path, config: &Path) -> Command {
        let mut host = Command::new(HOST);
        host.arg(obi).arg(config).arg("p");
        host.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        host
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The host's status; kills it and panics if it outlives `bound`.
fn exits_within(host: &mut Child, bound: Duration) -> ExitStatus {
    let end = Instant::now() + bound;
    loop {
        if let Some(status) = host.try_wait().unwrap() {
            return status;
        }
        if Instant::now() >= end {
            let _ = host.kill();
            let _ = host.wait();
            panic!("host still running after {bound:?}");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn appears(path: &Path, within: Duration) -> bool {
    let end = Instant::now() + within;
    while !path.exists() && Instant::now() < end {
        thread::sleep(Duration::from_millis(5));
    }
    path.exists()
}

#[test]
fn sigterm_and_sigint_stop_the_provider_before_it_sees_eof() {
    for signal in [Signal::SIGTERM, Signal::SIGINT] {
        let s = Scratch::new("cancel");
        let mut host = s
            .host(&s.path("app.obi.json"), &s.config(SENTINEL, ""))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        // Held open throughout: the only EOF the provider could see is the host's.
        let mut input = host.stdin.take().unwrap();
        input.write_all(b"prefix\n").unwrap();
        assert!(
            appears(&s.path("ready"), Duration::from_secs(5)),
            "provider never got the prefix"
        );
        kill(Pid::from_raw(host.id() as i32), signal).unwrap();
        assert_eq!(
            exits_within(&mut host, Duration::from_secs(5)).code(),
            Some(125),
            "{signal:?}"
        );
        drop(input);
        assert!(
            !appears(&s.path("eof"), Duration::from_millis(500)),
            "{signal:?}: provider read EOF"
        );
        let pid: i32 = fs::read_to_string(s.path("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            kill(Pid::from_raw(pid), None).is_err(),
            "{signal:?}: provider outlived the host"
        );
    }
}

#[test]
fn inherited_descriptors_do_not_reach_the_provider() {
    let s = Scratch::new("fds");
    // nix's pipe is not close-on-exec, so the host inherits both ends.
    let (leaked, _other) = pipe().unwrap();
    let fd = leaked.as_raw_fd();
    let script =
        format!("for fd in 0 {fd}; do [ -e /dev/fd/$fd ] && printf '%s ' $fd; done; exit 0");
    let out = s
        .host(&s.path("app.obi.json"), &s.config(&script, ""))
        .stdout(Stdio::piped())
        .output()
        .unwrap();
    // fd 0 is the positive control for the probe itself.
    assert_eq!(
        (out.status.code(), out.stdout.as_slice()),
        (Some(0), &b"0 "[..])
    );
}

#[test]
fn setup_files_must_be_regular_and_never_block() {
    let s = Scratch::new("setup");
    let fifo = s.path("setup.fifo");
    mkfifo(fifo.as_path(), Mode::S_IRWXU).unwrap();
    let (obi, config) = (s.path("app.obi.json"), s.config(r#": > "$1/ran""#, ""));
    for (obi, config) in [(&fifo, &config), (&obi, &fifo), (&s.0, &config)] {
        let mut host = s.host(obi, config).spawn().unwrap();
        assert_eq!(
            exits_within(&mut host, Duration::from_secs(5)).code(),
            Some(125),
            "{obi:?} {config:?}"
        );
    }
    assert!(!s.path("ran").exists(), "provider started");
}

#[test]
fn host_streams_nobody_reads_do_not_keep_the_host_alive() {
    let s = Scratch::new("stuck");
    // More than a pipe holds once forwarded: 64 KiB of stderr plus the note.
    let flood = "/usr/bin/head -c 200000 /dev/zero";
    let cases = [
        // (script, timeoutMs, stderr is the stuck stream, expected status)
        (format!("{flood} >&2; echo ok"), 2000, true, 0),
        (format!("{flood} >&2; exec /bin/sleep 10"), 300, true, 125),
        (flood.to_owned(), 300, false, 125),
    ];
    for (script, timeout, stuck_stderr, code) in cases {
        let mut host = s.host(
            &s.path("app.obi.json"),
            &s.config(&script, &format!(r#","timeoutMs":{timeout}"#)),
        );
        if stuck_stderr {
            host.stderr(Stdio::piped());
        } else {
            host.stdout(Stdio::piped());
        }
        let started = Instant::now();
        // The piped end is held by `host` and never read.
        let mut host = host.spawn().unwrap();
        assert_eq!(
            exits_within(&mut host, Duration::from_secs(5)).code(),
            Some(code),
            "{script}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{script}: {:?}",
            started.elapsed()
        );
    }
}
