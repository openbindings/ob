//! Helpers for the integration tests: owned scratch directories under
//! `std::env::temp_dir()`, the externally built host named by HOST13, host
//! configs, bounded process runs and preserved evidence.
#![allow(dead_code)]
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// How long any one process may run before the test kills it and fails.
pub const PROCESS_LIMIT: Duration = Duration::from_secs(60);

static UNIQUE: AtomicUsize = AtomicUsize::new(0);

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

/// A directory this test created; only it is removed, when dropped.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new(label: &str) -> Self {
        let run = nanos();
        loop {
            let n = UNIQUE.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir()
                .join(format!("apps13-{}-{run}-{n}-{label}", std::process::id()));
            // `create_dir` fails on an existing path, so nothing is adopted.
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create {}: {error}", dir.display()),
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The externally built generic host. Its absence fails the test.
pub fn host() -> PathBuf {
    let Some(host) = std::env::var_os("HOST13") else {
        panic!("HOST13 must name the externally built generic host executable");
    };
    let host = PathBuf::from(host);
    assert!(
        host.is_absolute(),
        "HOST13 must be absolute: {}",
        host.display()
    );
    host
}

/// A path in `../reference`, which the tests only read.
pub fn reference(relative: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../reference")
        .join(relative);
    fs::canonicalize(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// One trusted config entry in pipe mode.
pub fn entry(name: &str, operation: &str, program: &Path, args: &[&str]) -> Value {
    json!({
        "name": name,
        "operation": operation,
        "program": program.to_str().unwrap(),
        "args": args,
        "mode": "pipe",
    })
}

pub fn with(mut entry: Value, field: &str, value: impl Into<Value>) -> Value {
    entry[field] = value.into();
    entry
}

pub fn config(entries: &[Value]) -> Vec<u8> {
    serde_json::to_vec_pretty(&json!({ "entries": entries })).unwrap()
}

pub fn contains(haystack: &[u8], needle: impl AsRef<[u8]>) -> bool {
    let needle = needle.as_ref();
    needle.is_empty()
        || haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

#[derive(Clone, Debug)]
pub struct Run {
    /// None when ended by a signal.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Run {
    pub fn failed(&self) -> bool {
        self.code != Some(0)
    }

    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.stdout)
            .unwrap_or_else(|error| panic!("stdout is not JSON ({error}): {self:?}"))
    }

    pub fn evidence(&self) -> Value {
        json!({ "code": self.code, "stdout": self.stdout_text(), "stderr": self.stderr_text() })
    }
}

/// `host13 OBI_FILE TRUSTED_CONFIG_FILE EXPOSURE` with a cleared environment,
/// so nothing reaches the host or its child but arguments and stdin.
pub fn invoke(obi: &Path, config: &Path, exposure: &str, stdin: &[u8]) -> Run {
    let args = [obi.as_os_str(), config.as_os_str(), OsStr::new(exposure)];
    let cwd = config.parent().unwrap_or(Path::new("/"));
    run(&host(), &args, stdin, None, cwd)
}

/// Run a program to its end within [`PROCESS_LIMIT`]. `envs` None clears the
/// environment; otherwise it is inherited with `envs` set.
pub fn run(
    program: &Path,
    args: &[&OsStr],
    stdin: &[u8],
    envs: Option<&[(&str, &OsStr)]>,
    cwd: &Path,
) -> Run {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match envs {
        None => {
            command.env_clear();
        }
        Some(envs) => {
            for (name, value) in envs {
                command.env(name, value);
            }
        }
    }
    let mut child = command
        .spawn()
        .unwrap_or_else(|error| panic!("cannot start {}: {error}", program.display()));
    let mut input = child.stdin.take().unwrap();
    let bytes = stdin.to_vec();
    let writer = thread::spawn(move || {
        let _ = input.write_all(&bytes);
    });
    let drain = |mut pipe: Box<dyn Read + Send>| {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            bytes
        })
    };
    let stdout = drain(Box::new(child.stdout.take().unwrap()));
    let stderr = drain(Box::new(child.stderr.take().unwrap()));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > PROCESS_LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "{} did not finish within {PROCESS_LIMIT:?}",
                program.display()
            );
        }
        thread::sleep(Duration::from_millis(5));
    };
    let _ = writer.join();
    Run {
        code: status.code(),
        stdout: stdout.join().unwrap(),
        stderr: stderr.join().unwrap(),
    }
}

/// Keep a report under Cargo's per-target test directory, not removed.
pub fn evidence(label: &str, report: &Value) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "ac13-evidence-{label}-{}-{}",
        std::process::id(),
        nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("report.json");
    fs::write(&path, serde_json::to_vec_pretty(report).unwrap()).unwrap();
    println!("evidence: {}", path.display());
    path
}
