use crate::{Deliver, Limits, NotStarted, NotWhole, Outcome, Run, Status, Stream, Tail};
use ob_runner::{Cause, Ended, Failure, NotFound, Program};
use std::{
    cell::Cell,
    env,
    ffi::{OsStr, OsString},
    io,
    ops::ControlFlow,
    path::{Path, PathBuf},
    process::ExitStatus,
    time::Duration,
};

/// Delivers a run by starting a program on this computer. A tool without a
/// program file of its own is the first program of its name on `path`.
#[derive(Clone, Debug)]
pub struct Process<A> {
    pub path: OsString,
    /// Asked once for each run, when everything else is settled and just before
    /// the start. An error says why the program may not run, and nothing starts.
    pub allow: A,
    /// Called when a run was stopped and some of it may still go on.
    pub outlived: fn(),
}

/// The program that a run is about to start, exactly.
#[derive(Clone, Copy)]
pub struct Start<'a> {
    /// The tool's name, which can differ from that of the file.
    pub name: &'a str,
    pub file: &'a Path,
    pub words: &'a [String],
    pub input: Option<&'a [u8]>,
    pub folder: &'a Path,
    pub environment: Option<&'a [(String, String)]>,
    /// What a tool that is [talked to](Process::talk) gets beside those. None for a run,
    /// which has all of its input from the start.
    pub talks: Option<Added<'a>>,
}
/// The variables, by name and value, that a tool gets beside those of its run. The host
/// shows them to a person before the start. No name is in both.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Added<'a> {
    /// Their values can be secrets, so only the names are for a person to see.
    pub withheld: &'a [(String, String)],
    /// Their values were chosen by whoever named the tool, and can decide what it does.
    pub shown: &'a [(String, String)],
}
impl<'a> Start<'a> {
    /// The start of `run` from `file` in `folder`.
    #[must_use]
    pub fn of(run: &'a Run, file: &'a Path, folder: &'a Path) -> Self {
        Self {
            name: &run.tool.name,
            file,
            words: &run.words,
            input: run.input.as_deref(),
            folder,
            environment: run.environment.as_deref(),
            talks: None,
        }
    }
    /// Why nothing but a process can do it, if that is so. The variables of a
    /// process are the same for all of its threads, and a folder that nothing can
    /// be started in is for a start to report.
    #[must_use]
    pub fn needs_a_process(&self) -> Option<&'static str> {
        if self.talks.is_some() {
            Some("ob talks to it while it runs")
        } else if self.environment.is_some() {
            Some("it has environment variables of its own")
        } else if !self.folder.is_absolute() || !self.folder.join(".").is_dir() {
            Some("nothing can start in its folder")
        } else {
            None
        }
    }
}

/// The variable given with an inherited environment: how many runs it
/// is inside, itself included. A host reads it from its own surroundings, so a
/// host that is started again by its own tool finds out, and calls in a circle
/// come to an end. Clearing it can reset a count carried only by inheritance.
pub const DEPTH: &str = "OB_PROGRAM_DEPTH";
/// How deep a run may be inside others.
pub(crate) use ob_runner::DEEPEST;
thread_local! {
    /// The runs in this process that this thread is inside.
    pub(crate) static INSIDE: Cell<usize> = const { Cell::new(0) };
}

/// How many enclosing calls, including in-memory ones. A launch with a
/// supplied environment uses the runner's out-of-band count instead of
/// interpreting a caller's variable as host state. An unreadable count
/// uses the most conservative scheduling limits and blocks new starts.
pub fn inside() -> usize {
    checked_inside().map_or(DEEPEST, |(count, _)| count)
}

fn checked_inside() -> io::Result<(usize, bool)> {
    let private = ob_runner::enclosing()?;
    let around = match private {
        None => env::var(DEPTH)
            .ok()
            .and_then(|depth| depth.parse().ok())
            .unwrap_or(0),
        Some(n) => n,
    };
    Ok((around.saturating_add(INSIDE.get()), private.is_some()))
}

/// How deep a run of `name` started here would be, unless that is too deep.
pub(crate) fn depth(name: &str) -> Result<usize, NotStarted> {
    next(name).map(|(depth, _)| depth)
}

fn next(name: &str) -> Result<(usize, bool), NotStarted> {
    let (depth, private) = checked_inside()
        .map_err(|_| failed(name, "cannot tell how many calls contain this one"))?;
    if depth >= DEEPEST {
        return Err(failed(
            name,
            &format!("this call is already inside {depth} others, so they may go in a circle"),
        ));
    }
    Ok((depth + 1, private))
}

/// How long a program at this depth has to end once asked to. A host inside a
/// run is killed when its own time is over, and then it can no longer kill what
/// it started, which no signal to the host reaches. So each has half the time of
/// the one around it, and is done with its program before that.
pub(crate) fn time_to_end(outermost: Duration, depth: usize) -> Duration {
    outermost / (1 << (depth - 1))
}

impl<A: AsyncFn(&Start<'_>) -> Result<(), String>> Deliver for Process<A> {
    async fn deliver(&self, run: Run, limits: &Limits) -> Result<Outcome, NotStarted> {
        let start = async |program: &Program<'_>, limits: &ob_runner::Limits| {
            ob_runner::run(program, limits).await
        };
        self.start(run, limits, start).await
    }
}

impl<A: AsyncFn(&Start<'_>) -> Result<(), String>> Stream for Process<A> {
    async fn stream(
        &self,
        run: Run,
        limits: &Limits,
        take: impl AsyncFnMut(&[u8]) -> ControlFlow<()>,
    ) -> Result<Outcome, NotStarted> {
        let start = async |program: &Program<'_>, limits: &ob_runner::Limits| {
            ob_runner::stream(program, limits, take).await
        };
        self.start(run, limits, start).await
    }
}

impl<A: AsyncFn(&Start<'_>) -> Result<(), String>> Process<A> {
    /// Settle and ask everything, and only then start the program.
    async fn start(
        &self,
        run: Run,
        limits: &Limits,
        start_program: impl AsyncFnOnce(&Program<'_>, &ob_runner::Limits) -> Result<Ended, Failure>,
    ) -> Result<Outcome, NotStarted> {
        let settled = self.settle(&run, None).await?;
        settled
            .start(&run, limits, self.outlived, start_program)
            .await
    }

    /// Everything before the start: how deep it would be, the program, and
    /// whether it may run.
    pub(crate) async fn settle(
        &self,
        run: &Run,
        talks: Option<Added<'_>>,
    ) -> Result<Settled, NotStarted> {
        let (depth, private) = next(&run.tool.name)?;
        let (file, folder) = self.place(run)?;
        let start = Start {
            talks,
            ..Start::of(run, &file, &folder)
        };
        let allowed = (self.allow)(&start).await;
        allowed.map_err(NotStarted::Refused)?;
        Ok(Settled {
            file,
            folder,
            depth,
            private,
        })
    }
}

#[cfg(not(windows))]
fn depth_name(key: &str) -> bool {
    key == DEPTH
}

// Use the same case comparison as the runner's environment block.
#[cfg(windows)]
fn depth_name(key: &str) -> bool {
    std::process::Command::new("")
        .env_clear()
        .env(DEPTH, "")
        .env(key, "")
        .get_envs()
        .count()
        == 1
}

/// Where a run that the host allowed is about to start.
pub(crate) struct Settled {
    pub file: PathBuf,
    pub folder: PathBuf,
    pub depth: usize,
    private: bool,
}
impl Settled {
    pub fn program<'a>(
        &'a self,
        run: &'a Run,
        mark: &'a str,
        added: &[(String, String)],
    ) -> Program<'a> {
        // A caller's environment belongs to its program. A supplied value can even
        // have the same name as the inherited counter. Carry depth separately then.
        let separate = run.environment.is_some() || added.iter().any(|(key, _)| depth_name(key));
        Program {
            file: &self.file,
            words: &run.words,
            stdin: run.input.as_deref(),
            folder: &self.folder,
            environment: run.environment.as_deref(),
            mark: (!separate).then_some((DEPTH, mark)),
            // On Unix a waiting intermediary can start a fresh session. Publish
            // inherited launches inside a private one too, so parent lookup
            // cannot mistakenly pick an older depth.
            nesting: (separate || (cfg!(unix) && self.private)).then_some(self.depth),
        }
    }
    pub fn limits(&self, limits: &Limits, outlived: fn()) -> ob_runner::Limits {
        let usual = ob_runner::Limits::default();
        ob_runner::Limits {
            stdout: limits.output,
            stderr: limits.messages,
            stop: time_to_end(usual.stop, self.depth),
            outlived,
            ..usual
        }
    }
    pub fn failed(&self, run: &Run, why: &ob_runner::NotStarted) -> NotStarted {
        failed(&run.tool.name, &reason(&self.file, &self.folder, why))
    }

    pub async fn start(
        self,
        run: &Run,
        limits: &Limits,
        outlived: fn(),
        start_program: impl AsyncFnOnce(&Program<'_>, &ob_runner::Limits) -> Result<Ended, Failure>,
    ) -> Result<Outcome, NotStarted> {
        let mark = self.depth.to_string();
        let limits = self.limits(limits, outlived);
        let program = self.program(run, &mark, &[]);
        match start_program(&program, &limits).await {
            Ok(ended) => Ok(Outcome {
                status: status(ended.status),
                output: Ok(ended.stdout),
                messages: ended.stderr.into(),
            }),
            Err(Failure::NotStarted(why)) => Err(self.failed(run, &why)),
            Err(Failure::Started { cause, stderr }) => {
                let (status, output) = match cause {
                    Cause::TooMuchOutput => (
                        Status::Unknown("was stopped because it wrote too much output".into()),
                        NotWhole::TooLong,
                    ),
                    // Whoever took the output knows why.
                    Cause::Unwanted => (
                        Status::Unknown(
                            "was stopped because no more of its output was wanted".into(),
                        ),
                        NotWhole::Open,
                    ),
                    Cause::OutputHeld(ended) => (status(ended), NotWhole::Open),
                    Cause::Lost(error) => (
                        Status::Unknown(format!(
                            "was stopped because ob lost touch with it: {error}"
                        )),
                        NotWhole::Open,
                    ),
                };
                Ok(Outcome {
                    status,
                    output: Err(output),
                    messages: stderr.into(),
                })
            }
        }
    }
}

impl<A> Process<A> {
    /// The file a run would start and the folder it would run in, without
    /// starting or asking anything.
    pub fn place(&self, run: &Run) -> Result<(PathBuf, PathBuf), NotStarted> {
        let name = &run.tool.name;
        let file = match &run.tool.program {
            Some(file) => file.clone(),
            None => ob_runner::find(name, &self.path).map_err(|why| match why {
                NotFound::Name | NotFound::Missing => NotStarted::NoTool,
                NotFound::NotExecutable(file) => failed(name, &not_executable(&file)),
                NotFound::NotAllowed(file, why) => failed(
                    name,
                    &not_allowed(&file, &io::Error::from_raw_os_error(why)),
                ),
                NotFound::ShellScript(file) => failed(name, &shell_script(&file)),
            })?,
        };
        let folder = match &run.folder {
            Some(folder) => folder.clone(),
            None => env::current_dir()
                .map_err(|error| failed(name, &format!("ob's folder: {}", said(&error))))?,
        };
        Ok((file, folder))
    }

    /// Whether a file that the run names itself can be started, as far as it shows, in the
    /// words of its start. [`Self::place`] takes such a file as it is.
    pub fn is_there(&self, run: &Run) -> Result<(), NotStarted> {
        let Some(file) = &run.tool.program else {
            return Ok(());
        };
        let why = match file.metadata() {
            _ if self.is_shell_script(run) => ob_runner::NotStarted::ShellScript,
            // Windows can add an ending to a name that has none.
            Err(_) if cfg!(windows) && file.extension().is_none() => return Ok(()),
            Err(why) if why.kind() == io::ErrorKind::NotFound => ob_runner::NotStarted::File(why),
            Ok(it) if it.is_file() && !ob_runner::is_executable(file) => {
                ob_runner::NotStarted::File(io::ErrorKind::PermissionDenied.into())
            }
            _ => return Ok(()),
        };
        Err(failed(&run.tool.name, &reason(file, Path::new(""), &why)))
    }

    /// Whether Windows would run this tool through its shell, so that it does not start.
    pub fn is_shell_script(&self, run: &Run) -> bool {
        match &run.tool.program {
            Some(file) => {
                let script = |ending: &OsStr| {
                    ending.eq_ignore_ascii_case("cmd") || ending.eq_ignore_ascii_case("bat")
                };
                cfg!(windows) && file.extension().is_some_and(script)
            }
            None => matches!(
                ob_runner::find(&run.tool.name, &self.path),
                Err(NotFound::ShellScript(_))
            ),
        }
    }
}

pub(crate) fn failed(name: &str, reason: &str) -> NotStarted {
    NotStarted::Refused(format!("{name} did not start: {reason}"))
}

fn not_executable(file: &Path) -> String {
    format!("{} is not executable", file.display())
}
fn not_allowed(file: &Path, why: &io::Error) -> String {
    let file = file.display();
    format!(
        "the system did not allow the start of {file}: {}",
        said(why)
    )
}

fn shell_script(file: &Path) -> String {
    format!(
        "{} is a script that Windows runs through its shell, which can change the words",
        file.display()
    )
}

fn reason(file: &Path, folder: &Path, why: &ob_runner::NotStarted) -> String {
    use ob_runner::NotStarted::*;
    match why {
        // It was there a moment ago, so this is about what should start it.
        File(error) if error.kind() == io::ErrorKind::NotFound && file.exists() => format!(
            "what starts {} is missing, such as the interpreter that its first line names",
            file.display()
        ),
        File(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            match file.is_file() && !ob_runner::is_executable(file) {
                true => not_executable(file),
                false => not_allowed(file, error),
            }
        }
        File(error) | Setup(error) => said(error),
        NotAProgram if cfg!(windows) => format!(
            "{} is not a program that this computer can start",
            file.display()
        ),
        NotAProgram => format!(
            "{} is not a program that this computer can start. If it is a script, its first line must name its interpreter, such as #!/bin/sh",
            file.display()
        ),
        Folder(error) => format!("folder {}: {}", folder.display(), said(error)),
        ShellScript => shell_script(file),
    }
}

/// An error in the system's words, without its number.
fn said(error: &io::Error) -> String {
    let said = error.to_string();
    match said.rfind(" (os error ") {
        Some(end) => said[..end].to_owned(),
        None => said,
    }
}

impl From<ob_runner::Tail> for Tail {
    fn from(tail: ob_runner::Tail) -> Self {
        Self {
            bytes: tail.bytes,
            omitted: tail.omitted,
        }
    }
}

pub(crate) fn status(status: ExitStatus) -> Status {
    match status.code() {
        // Windows has unsigned statuses, which the standard library gives as
        // the signed number of the same bits.
        Some(code) => Status::Exit(code.cast_unsigned()),
        None => Status::Unknown(ended_by(status)),
    }
}

#[cfg(unix)]
fn ended_by(status: ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    status.signal().map_or_else(
        || "ended in a way that is not known".into(),
        |signal| format!("was ended by signal {signal}"),
    )
}
#[cfg(not(unix))]
fn ended_by(_: ExitStatus) -> String {
    "ended in a way that is not known".into()
}

/// A sandbox forbids a start with another error than a missing permission. Unix
/// only: Windows has no permission to execute that a file could lack.
#[cfg(all(test, unix))]
#[test]
fn a_start_that_the_system_forbids_is_not_put_on_the_file() {
    use std::os::unix::fs::PermissionsExt;
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("tool");
    std::fs::write(&file, "").unwrap();
    for (mode, number, says) in [
        (
            0o755,
            1,
            "the system did not allow the start of FILE: Operation not permitted",
        ),
        (
            0o011,
            13,
            "the system did not allow the start of FILE: Permission denied",
        ),
        (0o644, 13, "FILE is not executable"),
    ] {
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        let why = ob_runner::NotStarted::File(io::Error::from_raw_os_error(number));
        let says = says.replace("FILE", file.to_str().unwrap());
        assert_eq!(reason(&file, folder.path(), &why), says);
    }
}
