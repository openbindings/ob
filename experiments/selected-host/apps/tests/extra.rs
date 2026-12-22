//! Additional tests for `apps13`, through the externally built host
//! (HOST13). Self-contained, and run with `--test-threads=1`, as the README
//! runs the others. Local synthetic fixtures only, in a scratch directory
//! this test created.
//!
//! - Concurrent host invocations with one idempotency key. Each invocation
//!   is its own `refund13` process, so the cross-process `create_new`
//!   reservation is what keeps the effect single. The reference only tested
//!   this with threads in one process.
//! - What reaches a configured program: its argv, environment and working
//!   directory, recorded by a synthetic `/bin/sh` probe. It must see the
//!   configured args only, and not the exposure, the operation, the OBI or
//!   config path, or the caller's environment. The working directory is
//!   printed, not asserted: `host/tests/pipe.rs` tests that it is `/`.
use refund_trial::native::provider_effects;
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    fs,
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const LIMIT: Duration = Duration::from_secs(60);
const CLERK: &str = "tok-extra-clerk-61c0";
const CANARY: &str = "AC13_EXTRA_CANARY";

static UNIQUE: AtomicUsize = AtomicUsize::new(0);

/// A directory this test created; only it is removed, when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        loop {
            let n = UNIQUE.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!(
                "apps13-extra-{}-{nanos}-{n}-{label}",
                std::process::id()
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(fs::canonicalize(&dir).unwrap()),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create {}: {error}", dir.display()),
            }
        }
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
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

fn host() -> PathBuf {
    let host = PathBuf::from(
        std::env::var_os("HOST13").expect("HOST13 must name the externally built generic host"),
    );
    assert!(host.is_absolute(), "HOST13 must be absolute: {}", host.display());
    host
}

fn obi(relative: &str) -> PathBuf {
    fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../reference").join(relative))
        .unwrap()
}

#[derive(Debug)]
struct Run {
    code: Option<i32>,
    stdout: Vec<u8>,
    /// Shown in failure messages only.
    #[allow(dead_code)]
    stderr: Vec<u8>,
}

/// `host13 OBI CONFIG EXPOSURE` in `cwd`, with only `envs` in its environment.
fn invoke(
    obi: &Path,
    config: &Path,
    exposure: &str,
    stdin: &[u8],
    envs: &[(&str, &str)],
    cwd: &Path,
) -> Run {
    let mut child = Command::new(host())
        .args([obi.as_os_str(), config.as_os_str(), OsStr::new(exposure)])
        .env_clear()
        .envs(envs.iter().copied())
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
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
        if started.elapsed() > LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            panic!("host did not finish within {LIMIT:?}");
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

fn config(entries: &[Value]) -> Vec<u8> {
    serde_json::to_vec_pretty(&json!({ "entries": entries })).unwrap()
}

#[test]
fn concurrent_host_invocations_with_one_key_make_one_effect() {
    let dir = Scratch::new("concurrent");
    let state = dir.0.join("state");
    let token = dir.write("clerk.token", format!("{CLERK}\n"));
    let provider = dir.write(
        "provider.json",
        serde_json::to_vec_pretty(&json!({
            "stateDir": state.to_str().unwrap(),
            "deadlineMs": 5000,
            "ioTimeoutMs": 2000,
            "callers": { CLERK: { "id": "clerk-1", "mayRefund": true } },
            "orders": { "ord-1": { "capturedCents": 5000, "recipient": "card-4242" } },
            "approval": { "local": { "maxAutoApproveCents": 3000 } },
        }))
        .unwrap(),
    );
    let host_config = dir.write(
        "host.json",
        config(&[json!({
            "name": "refund",
            "operation": "refundOrder",
            "program": env!("CARGO_BIN_EXE_refund13"),
            "args": [provider.to_str().unwrap(), token.to_str().unwrap()],
            "mode": "pipe",
        })]),
    );
    let obi = obi("refund/refund.obi.json");
    let body = br#"{"orderId":"ord-1","amountCents":900,"idempotencyKey":"k-c"}"#;

    let runs: Vec<Run> = thread::scope(|scope| {
        let attempts: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| invoke(&obi, &host_config, "refund", body, &[], &dir.0)))
            .collect();
        attempts.into_iter().map(|a| a.join().unwrap()).collect()
    });

    let mut fresh = 0;
    for run in &runs {
        assert!(!run.stdout.windows(CLERK.len()).any(|w| w == CLERK.as_bytes()), "{run:?}");
        let value: Value = serde_json::from_slice(&run.stdout)
            .unwrap_or_else(|error| panic!("stdout is not JSON ({error}): {run:?}"));
        match (run.code, value["problem"].as_str()) {
            (Some(0), None) => {
                assert_eq!(value["refundId"], "rf-k-c", "{run:?}");
                assert_eq!(value["amountCents"], 900, "{run:?}");
                if value["duplicate"] == false {
                    fresh += 1;
                }
            }
            (Some(1), Some("in-progress")) => {}
            _ => panic!("unexpected outcome: {run:?}"),
        }
    }
    assert_eq!(fresh, 1, "{runs:?}");
    assert_eq!(provider_effects(&state).len(), 1, "{runs:?}");

    // Afterwards the key answers from its record, with no second effect.
    let again = invoke(&obi, &host_config, "refund", body, &[], &dir.0);
    let value: Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!((again.code, &value["duplicate"]), (Some(0), &json!(true)), "{again:?}");
    assert_eq!(provider_effects(&state).len(), 1);
}

#[test]
fn a_configured_program_sees_only_its_configured_args() {
    let dir = Scratch::new("probe");
    // A synthetic provider that reports what it was given, then exits 0.
    let probe = dir.write(
        "probe.sh",
        "#!/bin/sh\nprintf 'argc=%s\\n' \"$#\"\nfor a in \"$@\"; do printf 'arg=%s\\n' \"$a\"; done\nprintf 'cwd=%s\\n' \"$(pwd -P)\"\n/usr/bin/env\n",
    );
    fs::set_permissions(&probe, fs::Permissions::from_mode(0o700)).unwrap();
    let exposure = "probe-exposure-3f9a";
    let host_config = dir.write(
        "host.json",
        config(&[json!({
            "name": exposure,
            "operation": "example.merchant.refundOrder",
            "program": probe.to_str().unwrap(),
            "args": ["fixed-one", "fixed two"],
            "mode": "pipe",
        })]),
    );
    let obi = obi("refund/refund.obi.json");
    let canary = format!("{CANARY}=canary-value-8d21");
    let run = invoke(
        &obi,
        &host_config,
        exposure,
        b"",
        &[(CANARY, "canary-value-8d21")],
        &dir.0,
    );
    let stdout = String::from_utf8_lossy(&run.stdout).into_owned();
    assert_eq!(run.code, Some(0), "{run:?}");
    let args: Vec<&str> = stdout.lines().filter(|l| l.starts_with("arg")).collect();
    assert_eq!(args, ["argc=2", "arg=fixed-one", "arg=fixed two"], "{stdout}");
    for hidden in [
        exposure,
        "refundOrder",
        obi.to_str().unwrap(),
        host_config.to_str().unwrap(),
        canary.as_str(),
    ] {
        assert!(!stdout.contains(hidden), "{hidden:?} reached the provider: {stdout}");
    }
    // The working directory and what the shell itself sets: printed only.
    for line in stdout.lines().filter(|l| !l.starts_with("arg")) {
        println!("note: provider context: {line}");
    }
}
