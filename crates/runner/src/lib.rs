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
//! What a stop does not reach: a process that left the program's group, or one
//! that runs as another user. Leaving the group is usual. The jobs of a script
//! with `set -m` do it, and so does what `timeout` runs. Nor, on macOS, does it
//! surely reach a group that starts processes faster than they are killed: it
//! gives up after a second. If ob itself is killed outright, the program goes on.
//!
//! Private to the ob workspace (`publish = false`), not an API commitment.
use std::{io, ops::ControlFlow, path::Path, process::ExitStatus, time::Duration};

mod find;
pub use find::{NotFound, find, is_executable};
#[cfg(unix)]
mod unix;

/// One program to run. The system starts the file itself, and no shell reads it
/// or the words. A script needs a first line that names its interpreter.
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
    /// How long the program has to end once asked to, before it is killed. What
    /// it started has as long only while the program runs or one of its outputs
    /// is open. After that the rest is killed at once.
    pub stop: Duration,
    /// How long the outputs may stay open once the program has ended: what
    /// it started can hold them. A busy Mac has also been seen to end a pipe
    /// 100 ms after the last program that held it, so less is too short.
    pub linger: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            stdout: 32 << 20,
            stderr: 64 << 10,
            stop: Duration::from_secs(1),
            linger: Duration::from_secs(1),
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
#[derive(Debug, Default)]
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
    /// ob does not run programs on this system yet.
    Unsupported,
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
/// thread until it is gone: for [`Limits::stop`] and up to a second more. The
/// start blocks the thread too, until the system has loaded the file.
///
/// Needs a tokio runtime with its I/O and time drivers.
pub async fn run(program: &Program<'_>, limits: &Limits) -> Result<Ended, Failure> {
    #[cfg(unix)]
    return unix::run(program, limits).await;
    #[cfg(not(unix))]
    {
        let _ = (program, limits);
        Err(Failure::NotStarted(NotStarted::Unsupported))
    }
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
    #[cfg(unix)]
    return unix::stream(program, limits, take).await;
    #[cfg(not(unix))]
    {
        let _ = (program, limits, take);
        Err(Failure::NotStarted(NotStarted::Unsupported))
    }
}
