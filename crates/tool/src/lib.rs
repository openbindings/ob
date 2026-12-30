//! One run of a command-line tool: what the tool is given and what comes back.
//!
//! A [`Run`] says nothing about how it reaches the tool. That is a delivery,
//! [`Deliver`]. [`Process`] starts a program, and [`Memory`] hands the run to
//! the same program's code where the host says that it is in this process.
//! Whoever builds a run and reads its [`Outcome`] cannot tell which it was,
//! because every delivery keeps the same promises:
//!
//! 1. The tool gets exactly what is in the run. It can tell no input from an
//!    empty one and sees that its output is not a terminal. A delivery that
//!    cannot do this for a run refuses it. A process gets one variable more,
//!    [`DEPTH`], which says how deep it is inside runs of such tools.
//! 2. A run starts at most once. The delivery is chosen before the start, and a
//!    failure never leads to another start or to another delivery.
//! 3. [`NotStarted`] means that the tool surely got nothing. Where that is not
//!    sure, the outcome is [`Status::Unknown`].
//! 4. The output is whole, or said not to be.
//! 5. An exit status is the one that a program starting the tool on this system
//!    would see: 256 is 0 on Unix.
//! 6. The [`Limits`] hold. A tool that writes too much output is stopped, so it
//!    has no exit status.
//! 7. Dropping the call cancels it. That stops the run as far as possible, and
//!    returns only then or a few seconds later. After that a tool goes on only
//!    if it changes nothing or cannot be ended.
//! 8. The host is asked once about each run, with the [`Start`] that is about
//!    to happen, when everything else is settled. Until it agrees the tool gets
//!    nothing, and a no is [`NotStarted::Refused`] in the host's words.
//! 9. Runs go on side by side, also those that one thread asks for. None waits
//!    for the end of another, and stopping one leaves the others as they are.
//!
//! `tests/promises` holds these as tests for any delivery.
//!
//! [`Stream`] is for a caller that uses the output while the tool still writes
//! it. The promises hold there too, but for the limit on the output.
//!
//! Private to the ob workspace (`publish = false`), not an API commitment.
use std::{ops::ControlFlow, path::PathBuf};

mod memory;
mod process;
pub mod talk;
pub use memory::{
    Code, Entered, Memory, Messages, Output, Stop, Together, enter, enter_whole, has_room,
};
pub use process::{Added, DEPTH, Process, Start, inside};

/// One run of a tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub tool: Tool,
    /// The words after the tool's own name, each given to it as it is.
    pub words: Vec<String>,
    /// All of its standard input. `None` is no input, not an empty one.
    pub input: Option<Vec<u8>>,
    /// Where it resolves relative paths, an absolute path. `None` is the host's
    /// own folder.
    pub folder: Option<PathBuf>,
    /// All the variables it sees. `None` is the host's own.
    pub environment: Option<Vec<(String, String)>>,
}

/// Which tool a run is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tool {
    /// What it is called. This does not say where it is, and an equal name does
    /// not prove an equal tool.
    pub name: String,
    /// The program file that it is, an absolute path, if the caller named one.
    pub program: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The most bytes of output that [`Deliver::deliver`] takes.
    pub output: usize,
    /// How many bytes of the end of the messages it keeps.
    pub messages: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            output: 32 << 20,
            messages: 64 << 10,
        }
    }
}

/// What came of a run that started, or that may have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub status: Status,
    /// Everything the tool wrote to standard output, or why this is not known.
    /// It is empty where [`Stream::stream`] handed on all of it.
    pub output: Result<Vec<u8>, NotWhole>,
    pub messages: Tail,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// The tool ended with this exit status.
    Exit(u32),
    /// No exit status is known. The text goes on from the tool's name, such as
    /// "was ended by signal 9".
    Unknown(String),
}

/// Why the output of a run is not all there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotWhole {
    /// Something can still write to it, or its end was not seen.
    Open,
    /// It passed [`Limits::output`], and the tool was stopped.
    TooLong,
}

/// The end of what the tool wrote to standard error.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tail {
    pub bytes: Vec<u8>,
    /// How many bytes came before these.
    pub omitted: u64,
}

/// Why a run did not start. The tool got nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotStarted {
    /// The delivery has no tool of that name, and a program file would help.
    NoTool,
    /// Why, as a whole sentence without its period.
    Refused(String),
}

/// A way to give a run to its tool.
pub trait Deliver {
    /// Give `run` to its tool, once, and wait for its end. The promises in the
    /// text of this crate say what holds for the result.
    fn deliver(
        &self,
        run: Run,
        limits: &Limits,
    ) -> impl Future<Output = Result<Outcome, NotStarted>>;
}

/// A delivery that can hand on the output while the tool runs.
pub trait Stream {
    /// Give `run` to its tool as [`Deliver::deliver`] does, and give `take` the
    /// output as it comes, in pieces that end anywhere. The tool waits while
    /// `take` is busy, so the delivery keeps no output for it. A break stops
    /// the run as far as possible.
    fn stream(
        &self,
        run: Run,
        limits: &Limits,
        take: impl AsyncFnMut(&[u8]) -> ControlFlow<()>,
    ) -> impl Future<Output = Result<Outcome, NotStarted>>;
}
