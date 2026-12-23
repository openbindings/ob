//! Runs one program for ob: its exact words, all of its standard input, and
//! back its exit status, its standard output and the end of its standard
//! error. However the call ends, by an answer, a limit or the caller dropping
//! it, a program that has not ended is stopped with everything it started. One
//! that has may leave something running, as a tool that starts a daemon does,
//! unless that still holds the program's standard output.
//!
//! A failure says whether the program started. One that did may have done
//! anything, whatever became of its answer. Nothing is worded here, and no
//! permission is asked: the caller has it before it calls [run].
//!
//! What this cannot stop: a process that leaves the program's session, or one
//! that runs as another user. If ob itself is killed outright, the program
//! goes on.
//!
//! Private to the ob workspace (`publish = false`), not an API commitment.
use std::{io, path::Path, process::ExitStatus, time::Duration};

mod find;
pub use find::{NotFound, find};
#[cfg(unix)]
mod unix;

/// One program to run. No shell reads the words. One can still read the file:
/// a script whose first line names no interpreter runs under `/bin/sh`, and is
/// given the same words.
#[derive(Clone, Copy, Debug)]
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
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The most bytes of standard output. One more ends the call.
    pub stdout: usize,
    /// How many bytes of the end of standard error are kept.
    pub stderr: usize,
    /// How long the program has to end once asked to, before it is killed.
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
    /// All of its standard output.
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
    /// The program ran, and there is no answer. It has been stopped.
    Started { cause: Cause, stderr: Tail },
}

#[derive(Debug)]
pub enum NotStarted {
    /// The system did not start the file: it is missing, say, or this user
    /// may not execute it, or the words are too long.
    File(io::Error),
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
    /// It ended, but something it started still held its standard output, so
    /// the output had no end.
    OutputHeld(ExitStatus),
    /// This process could not go on exchanging data with it.
    Lost(io::Error),
}

/// Run `program` to its end. Dropping the call stops it, which blocks the
/// thread until it is gone: for [`Limits::stop`] and up to a second more.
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
