//! Runs one program for ob: its exact words, all of its standard input, and
//! back its exit status, its standard output and the end of its standard
//! error. However the call ends, by an answer, a limit or the caller dropping
//! it, a program that has not ended is stopped, and its process group with it.
//! One that has may leave something running, as a tool that starts a daemon
//! does, unless that still holds the program's standard output.
//!
//! A failure says whether the program started. One that did may have done
//! anything, whatever became of its answer. Nothing is worded here, and no
//! permission is asked: the caller has it before it calls [run].
//!
//! On Windows a job object has the place of the process group. No process in it
//! can leave it, and what is left in it ends with ob, also when ob is killed
//! outright.
//!
//! What a stop does not reach on macOS and Linux: a process that left the
//! program's group, or one that runs as another user. Leaving the group is usual.
//! The jobs of a script with `set -m` do it, and so does what `timeout` runs. Nor,
//! on macOS, does it surely reach a group that starts processes faster than they
//! are killed: it gives up after five seconds, or after some kills that found nobody
//! where a sandbox hides the list of processes. [`Limits::outlived`] tells of a
//! stop that gave up. If ob itself is killed outright, the program goes on.
//!
//! What it does not reach on Windows: a process that another one starts for the
//! program, which is then not its child. A service, a scheduled task, a program
//! started through WMI and what runs inside WSL are such.
//!
//! What a program leaves running there usually still holds its standard output,
//! also when it was given another. Windows hands on every handle that can be
//! inherited, unless the program prevents it.
//!
//! Private to the ob workspace (`publish = false`), not an API commitment.
use std::{io, ops::ControlFlow, path::Path, process::ExitStatus, time::Duration};

mod exchange;
mod find;
#[cfg(any(windows, test))]
mod line;
#[cfg(unix)]
mod session;
#[cfg(windows)]
#[path = "job_depth.rs"]
mod session;
pub use session::enclosing;
/// Deepest launch supported by this workspace and its private carriers.
pub const DEEPEST: usize = 8;
#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod system;
mod talk;
pub use find::{NotFound, find, is_executable};
pub use system::Output;
pub use talk::{Ending, Hurry, Messages, Over, Talk};

/// One program to run. The system starts the file itself, and no shell reads it
/// or the words. A script needs a first line that names its interpreter, and on
/// Windows it cannot be started at all.
///
/// Windows gives a program one line of text, not words. The line is written so
/// that the C runtime reads exactly these words from it, as nearly every program
/// does. One that reads the line by rules of its own, as cmd.exe does, can see
/// others.
#[derive(Clone, Copy)]
pub struct Program<'a> {
    /// The program's file, an absolute path. [find] gives one for a name.
    pub file: &'a Path,
    /// The words after the program's own, each given to it as it is.
    pub words: &'a [String],
    /// All of its standard input. `None` gives it the null device, which a
    /// program can tell from an empty input: some then read a folder instead.
    pub stdin: Option<&'a [u8]>,
    /// The folder it runs in.
    pub folder: &'a Path,
    /// All the variables it sees. `None` gives it this process's own.
    pub environment: Option<&'a [(String, String)]>,
    /// Optional nesting count published to cooperating runners outside the environment.
    /// It belongs to this launch only. It never selects a tool or grants permission.
    pub nesting: Option<usize>,
    /// One variable more, a name and a value. It takes the place of any other
    /// of its name.
    pub mark: Option<(&'a str, &'a str)>,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The most bytes of standard output that [run] keeps. One more ends the
    /// call. [stream] keeps none, so this does not hold there.
    pub stdout: usize,
    /// How many bytes of the end of standard error are kept.
    pub stderr: usize,
    /// How long the program and the rest of its process group have to end once
    /// asked to, before what is left is killed. Windows has no such request that
    /// every program hears, so there all of it is killed at once.
    pub stop: Duration,
    /// How long the outputs may stay open once the program has ended: what
    /// it started can hold them. A busy Mac has also been seen to end a pipe
    /// 100 ms after the last program that held it, so less is too short.
    pub linger: Duration,
    /// Called when a stop gave up, so that some of what it should have ended may
    /// still run. The call itself may be gone by then.
    pub outlived: fn(),
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            stdout: 32 << 20,
            stderr: 64 << 10,
            stop: Duration::from_secs(1),
            linger: Duration::from_secs(1),
            outlived: || {},
        }
    }
}

/// What a program that ended by itself left, whatever its exit status says.
#[derive(Debug)]
pub struct Ended {
    pub status: ExitStatus,
    /// All of its standard output, or nothing if it was handed on by [stream].
    pub stdout: Vec<u8>,
    pub stderr: Tail,
}

/// The end of what a program wrote to standard error.
#[derive(Clone, Debug, Default)]
pub struct Tail {
    pub bytes: Vec<u8>,
    /// How many bytes came before these.
    pub omitted: u64,
}

#[derive(Debug)]
pub enum Failure {
    /// Nothing ran.
    NotStarted(NotStarted),
    /// The program ran, and there is no answer. It was stopped with its process
    /// group. What it started outside that group may still run.
    Started { cause: Cause, stderr: Tail },
}

#[derive(Debug)]
pub enum NotStarted {
    /// The system did not start the file: it is missing, say, or this user
    /// may not execute it, or the words are too long.
    File(io::Error),
    /// The system cannot start a file like this. It is empty, for another kind
    /// of computer, or a script whose first line does not name an interpreter.
    NotAProgram,
    /// The folder to run in is not one this user can use.
    Folder(io::Error),
    /// This process could not get what running a program needs.
    Setup(io::Error),
    /// Windows would run this file through its shell, which reads the words
    /// again by its own rules.
    ShellScript,
}

#[derive(Debug)]
pub enum Cause {
    /// Its standard output passed [`Limits::stdout`].
    TooMuchOutput,
    /// Whoever [stream] handed its standard output to wanted no more of it.
    Unwanted,
    /// It ended, but something it started still held its standard output, so
    /// the output had no end.
    OutputHeld(ExitStatus),
    /// This process could not go on exchanging data with it.
    Lost(io::Error),
}

/// Run `program` to its end. Dropping the call stops it, which blocks the
/// thread until it is gone: for [`Limits::stop`] and up to a second more, or on
/// macOS five while its processes go on starting others. The start blocks the
/// thread too, until the system has loaded the file.
///
/// Needs a tokio runtime with its I/O and time drivers.
pub async fn run(program: &Program<'_>, limits: &Limits) -> Result<Ended, Failure> {
    exchange::run(program, limits).await
}

/// Run `program` as [run] does, and give `take` its standard output as it comes,
/// in pieces that end anywhere. While `take` has a piece, nothing more is read,
/// so a program that writes faster waits, and nothing is kept for it here. A
/// break stops the program.
pub async fn stream(
    program: &Program<'_>,
    limits: &Limits,
    take: impl AsyncFnMut(&[u8]) -> ControlFlow<()>,
) -> Result<Ended, Failure> {
    exchange::stream(program, limits, take).await
}

/// Start `program` to talk to it while it runs. It gets a pipe as its standard input,
/// whatever [`Program::stdin`] says, and beside its variables those of `added`, which
/// take the place of others of their names. Of the limits, [`Limits::stderr`],
/// [`Limits::stop`] and [`Limits::outlived`] hold.
///
/// Needs a tokio runtime with its I/O driver for the start alone.
pub fn talk(
    program: &Program<'_>,
    added: &[(String, String)],
    limits: &Limits,
) -> Result<Talk, NotStarted> {
    talk::talk(program, added, limits)
}
