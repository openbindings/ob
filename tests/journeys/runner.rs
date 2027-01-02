use super::{http::Origin, programs};
use serde_json::Value;
use std::{
    cell::RefCell,
    env, fs,
    io::{BufRead, BufReader, Read, Seek, Write},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub const DOC: &str = "journey.obi.json";

/// A lane supplies its own recorder and participates in the same per-command check.
pub trait LocalService {
    fn verify(&self, secrets: &[String]) -> Vec<String>;
    fn shutdown(&mut self) {}
    fn proxy_trap(&self) -> Option<&str> {
        None
    }
}

pub struct Journey<S = Origin> {
    name: String,
    work: tempfile::TempDir,
    binary: PathBuf,
    pub servers: Vec<S>,
    secrets: Vec<String>,
    checked: RefCell<Vec<String>>,
}

impl Journey {
    pub fn new(name: impl Into<String>, servers: usize) -> Self {
        Self::with_services(name, (0..servers).map(|_| Origin::start()).collect())
    }
}

impl<S: LocalService> Journey<S> {
    pub fn with_services(name: impl Into<String>, servers: Vec<S>) -> Self {
        let binary = env::var_os("OB_JOURNEYS_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_ob")));
        let mut folder = tempfile::Builder::new();
        folder.prefix("ob-journey-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            folder.permissions(fs::Permissions::from_mode(0o700));
        }
        let journey = Self {
            name: name.into(),
            work: folder.tempdir().unwrap(),
            binary: binary
                .canonicalize()
                .unwrap_or_else(|e| panic!("{}: {e}", binary.display())),
            servers,
            secrets: vec![],
            checked: RefCell::default(),
        };
        journey.run(&["init", DOC], 0);
        journey
    }

    pub fn protect(&mut self, secrets: &[&str]) {
        self.secrets.extend(secrets.iter().map(|s| s.to_string()));
    }
    pub fn file(&self, name: &str, bytes: impl AsRef<[u8]>) {
        let path = self.work.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    pub fn path(&self, name: &str) -> PathBuf {
        self.work.path().join(name)
    }
    pub fn obi(&self) -> Value {
        serde_json::from_slice(&fs::read(self.work.path().join(DOC)).unwrap()).unwrap()
    }

    pub fn run(&self, args: &[&str], code: i32) -> Report {
        self.input(args, None, code)
    }
    pub fn merged(&self, args: &[&str], code: i32) -> String {
        let mut command = Command::new(&self.binary);
        command.args(args).stdin(Stdio::null());
        self.execute_captured(command, args, code, None, |_| (), true)
            .out
    }
    pub fn at_columns(&self, args: &[&str], columns: &str) -> Report {
        let mut command = Command::new(&self.binary);
        command
            .args(args)
            .env("COLUMNS", columns)
            .stdin(Stdio::null());
        self.execute(command, args, 0, None, |_| ())
    }
    pub fn input(&self, args: &[&str], input: Option<&str>, code: i32) -> Report {
        let mut command = Command::new(&self.binary);
        command.args(args).stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        self.execute(command, args, code, input, |_| ())
    }
    pub fn terminal(&self, args: &[&str], steps: &[(&str, &str)], code: i32) -> Report {
        self.terminal_with_env(args, steps, code, &[])
    }
    pub fn terminal_with_env(
        &self,
        args: &[&str],
        steps: &[(&str, &str)],
        code: i32,
        env: &[(&str, &str)],
    ) -> Report {
        let mut command = programs::at_a_terminal();
        command
            .arg(&self.binary)
            .args(args)
            .envs(env.iter().copied())
            .env(
                "OB_SERVICE_TTY_STEPS",
                serde_json::to_string(steps).unwrap(),
            );
        self.execute(command, args, code, None, |_| ())
    }

    /// Stops ob once `ready`: with SIGTERM, or on Windows with Ctrl-C.
    #[cfg(unix)]
    pub fn stop_after(&self, args: &[&str], ready: impl Fn() -> bool) -> Report {
        self.signal_after(args, rustix::process::Signal::TERM, false, ready)
    }
    #[cfg(windows)]
    pub fn stop_after(&self, args: &[&str], ready: impl Fn() -> bool) -> Report {
        let desk = self.work.path();
        let mut command = programs::with_ctrl_c(desk, self.binary.to_str().unwrap());
        command.args(args).stdin(Stdio::null());
        let mut pressed = false;
        let report = self.execute(command, args, 130, None, |child| {
            if !pressed && ready() {
                programs::press_ctrl_c(desk, child.id());
                pressed = true;
            }
        });
        assert!(pressed, "the call ended before Ctrl-C was pressed");
        report
    }

    #[cfg(unix)]
    pub fn signal_after(
        &self,
        args: &[&str],
        signal: rustix::process::Signal,
        ignored: bool,
        ready: impl Fn() -> bool,
    ) -> Report {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new(&self.binary);
        command.args(args).stdin(Stdio::null());
        let number = signal.as_raw();
        // SAFETY: signal is async-signal-safe between fork and exec.
        unsafe {
            command.pre_exec(move || {
                libc::signal(
                    number,
                    if ignored {
                        libc::SIG_IGN
                    } else {
                        libc::SIG_DFL
                    },
                );
                Ok(())
            });
        }
        let mut signalled = false;
        let code = if ignored { 0 } else { 128 + number };
        let report = self.execute(command, args, code, None, |child| {
            if !signalled && ready() {
                let pid = rustix::process::Pid::from_raw(child.id().try_into().unwrap()).unwrap();
                rustix::process::kill_process(pid, signal).unwrap();
                signalled = true;
            }
        });
        assert!(signalled, "the call ended before the signal was sent");
        report
    }

    /// Run ob and give `seen` each line of its output as it is printed.
    pub fn follow(&self, args: &[&str], mut seen: impl FnMut(&str)) {
        let mut command = Command::new(&self.binary);
        command.args(args).stdin(Stdio::null());
        self.place(&mut command);
        let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
        for line in BufReader::new(child.stdout.take().unwrap()).lines() {
            seen(&line.unwrap());
        }
        assert!(child.wait().unwrap().success(), "{}: {args:?}", self.name);
        for (i, server) in self.servers.iter().enumerate() {
            for request in server.verify(&self.secrets) {
                self.checked
                    .borrow_mut()
                    .push(format!("origin {} {request}", i + 1));
            }
        }
    }

    /// The journey's folder and an environment without the caller's settings.
    fn place(&self, command: &mut Command) {
        let dir = self.work.path();
        command
            .current_dir(dir)
            .env("OB_CONFIG_DIR", dir.join("config"));
        for (key, _) in env::vars_os() {
            let key_upper = key.to_string_lossy().to_ascii_uppercase();
            if key_upper.ends_with("_PROXY")
                || key_upper.starts_with("OB_TEST_")
                || key_upper == "OB_SERVICE_FIXTURE_HTTP"
            {
                command.env_remove(key);
            }
        }
        // A regression that consults an environment proxy will reach a recorder,
        // where an absolute-form request fails the origin's wire expectation.
        if let Some(proxy) = self.servers.iter().find_map(LocalService::proxy_trap) {
            command
                .env("HTTP_PROXY", proxy)
                .env("HTTPS_PROXY", proxy)
                .env("ALL_PROXY", proxy)
                .env("NO_PROXY", "");
        }
    }

    #[track_caller]
    fn execute(
        &self,
        command: Command,
        args: &[&str],
        code: i32,
        input: Option<&str>,
        while_running: impl FnMut(&std::process::Child),
    ) -> Report {
        self.execute_captured(command, args, code, input, while_running, false)
    }

    #[track_caller]
    fn execute_captured(
        &self,
        mut command: Command,
        args: &[&str],
        code: i32,
        input: Option<&str>,
        mut while_running: impl FnMut(&std::process::Child),
        merge: bool,
    ) -> Report {
        let dir = self.work.path();
        self.place(&mut command);
        // Capture to files so a full output pipe can never stall the child.
        let mut stdout = tempfile::tempfile_in(dir).unwrap();
        let mut stderr = tempfile::tempfile_in(dir).unwrap();
        let mut child = command
            .stdout(stdout.try_clone().unwrap())
            .stderr(if merge {
                stdout.try_clone().unwrap()
            } else {
                stderr.try_clone().unwrap()
            })
            .spawn()
            .unwrap();
        let writer = input.map(|text| {
            let mut pipe = child.stdin.take().unwrap();
            let bytes = text.as_bytes().to_owned();
            thread::spawn(move || pipe.write_all(&bytes))
        });
        let deadline = Instant::now() + Duration::from_secs(45);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!(
                    "{}: {} timed out",
                    self.name,
                    masked(&format!("{args:?}"), &self.secrets)
                );
            }
            while_running(&child);
            thread::sleep(Duration::from_millis(5));
        };
        if let Some(writer) = writer
            && let Err(err) = writer.join().unwrap()
        {
            assert_eq!(
                err.kind(),
                std::io::ErrorKind::BrokenPipe,
                "writing ob stdin: {err}"
            );
        }
        let report = Report {
            out: read(&mut stdout),
            err: read(&mut stderr),
        };
        if !self.secrets.is_empty() {
            let mut outputs = vec![report.out.as_str(), report.err.as_str()];
            let documents: Vec<_> = dir
                .read_dir()
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| {
                    let name = p.file_name().unwrap().to_string_lossy();
                    name.ends_with(".obi") || name.ends_with(".obi.json")
                })
                .map(|p| fs::read_to_string(p).unwrap())
                .collect();
            outputs.extend(documents.iter().map(String::as_str));
            for (index, secret) in self.secrets.iter().enumerate() {
                if let Some(found) = outputs.iter().position(|s| s.contains(secret)) {
                    let channel = match found {
                        0 => "stdout",
                        1 => "stderr",
                        _ => "saved OBI",
                    };
                    panic!(
                        "{}: protected value {} in {channel} after {} prior checked requests (exit {:?}, expected {code})",
                        self.name,
                        index + 1,
                        self.checked.borrow().len(),
                        status.code()
                    );
                }
            }
        }
        assert_eq!(
            status.code(),
            Some(code),
            "{}: ob {}\n{}",
            self.name,
            masked(&format!("{args:?}"), &self.secrets),
            report.diagnostic()
        );
        for (i, server) in self.servers.iter().enumerate() {
            for request in server.verify(&self.secrets) {
                self.checked
                    .borrow_mut()
                    .push(format!("origin {} {request}", i + 1));
            }
        }
        report
    }
    pub fn finish(mut self) {
        for server in &mut self.servers {
            server.shutdown();
            assert!(server.verify(&self.secrets).is_empty());
        }
        let checked = self.checked.into_inner();
        println!(
            "journey {}: {} requests checked\n  {}",
            self.name,
            checked.len(),
            checked.join("\n  ")
        );
    }
}

pub fn masked(text: &str, secrets: &[String]) -> String {
    let mut safe = text.to_owned();
    for secret in secrets {
        safe = safe.replace(secret, "[masked]");
    }
    safe
}

fn read(file: &mut fs::File) -> String {
    file.rewind().unwrap();
    let mut s = String::new();
    file.read_to_string(&mut s).unwrap();
    s
}

pub struct Report {
    pub out: String,
    pub err: String,
}
impl Report {
    fn diagnostic(&self) -> String {
        format!(
            "stdout: {}\nstderr: {}",
            self.out.chars().take(1800).collect::<String>(),
            self.err.chars().take(3200).collect::<String>()
        )
    }
    #[track_caller]
    pub fn says(&self, parts: &[&str]) {
        for part in parts {
            assert!(
                self.err.contains(part) || self.out.contains(part),
                "missing {part:?}\n{}",
                self.diagnostic()
            );
        }
    }
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.out).unwrap()
    }
}

pub fn check_report_schema(report: &Value, file: &str) {
    use openbindings::{ExternalSchema, ExternalSchemas, JsonValue, ValueOutcome};
    use openbindings_json_schema_evaluator::DefaultEvaluator;
    let uri = |name| format!("https://reports.test/1/{name}");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("schemas/reports/1");
    let set = ExternalSchemas::new(
        [file, "common.json", "source-edit.json", "source-pull.json"]
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .map(|name| ExternalSchema {
                uri: uri(name),
                document: JsonValue::parse(fs::read_to_string(root.join(name)).unwrap()).unwrap(),
            }),
    )
    .unwrap();
    let value = JsonValue::from_serializable(report).unwrap();
    let validator = set.prepare(&uri(file), &DefaultEvaluator::new()).unwrap();
    assert!(
        matches!(validator.evaluate(&value), ValueOutcome::Satisfies),
        "{file} rejects {report}"
    );
}
