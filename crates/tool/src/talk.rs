//! A tool that something talks to while it runs. A [`Run`] has all of its input from the
//! start, and this has none. Only a program can be talked to. Of the promises of a run,
//! those about the start, the question before it, the messages and the stop hold here too.
use crate::{
    Limits, NotStarted, Process, Run, Start, Status, Tail, inside,
    process::{Added, DEEPEST, status, time_to_end},
};
use std::{io::PipeWriter, time::Duration};

/// How long a tool at this depth has to end by itself, and then as long again after it
/// was asked to. `stop` is what a run there has in all. Inside another run both parts
/// share that, since whoever stops the run around it gives it twice that, and no more.
fn part(stop: Duration, depth: usize) -> Duration {
    if depth == 1 { stop } else { stop / 2 }
}
fn both_parts(depth: usize) -> Duration {
    2 * part(time_to_end(ob_runner::Limits::default().stop, depth), depth)
}

/// How long [`Ending::end`] gives a tool that is started here, in all: two seconds, and
/// inside another run half of what whoever stops that run gives it.
#[must_use]
pub fn longest_end() -> Duration {
    both_parts(inside().min(DEEPEST) + 1)
}

pub use ob_runner::{Hurry, Output};

/// A started tool. A host can put an ending of its own around the one that it gets.
pub struct Talk<E = Ending> {
    /// Its standard input. Dropping this ends that. A write waits for the tool, so it is
    /// for a thread.
    pub input: PipeWriter,
    /// Its standard output, for another thread. The tool waits while nobody reads it.
    pub output: Output,
    pub messages: Messages,
    pub ending: E,
}

/// What the tool writes to standard error. It is read all the time.
#[derive(Clone, Debug)]
pub struct Messages(ob_runner::Messages);
impl Messages {
    /// The end of it, as far as it came.
    #[must_use]
    pub fn so_far(&self) -> Tail {
        self.0.so_far().into()
    }
    /// Whether nothing more can come. A process that the tool left behind can hold them
    /// open after its end.
    #[must_use]
    pub fn is_whole(&self) -> bool {
        self.0.is_whole()
    }
}

/// Ends the tool. Dropping this stops it at once.
pub struct Ending {
    program: ob_runner::Ending,
    alone: Duration,
}

/// How a tool that was talked to ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Over {
    /// Whether nothing of its process group still runs.
    pub gone: bool,
    pub status: Status,
}

impl Ending {
    /// What shortens this end from another thread: the tool is killed then.
    #[must_use]
    pub fn hurry(&self) -> Hurry {
        self.program.hurry()
    }

    /// Once its input has ended, the tool has a second to end by itself. Then it is
    /// asked to, and a second later it is killed. Inside another run it has less, so that
    /// all of it is over before that run is killed. This blocks the thread for as long,
    /// and for up to a second more, or five on macOS while its processes go on starting
    /// others. Its output has to be read meanwhile. [`Process::outlived`] is not called,
    /// since the answer says it.
    #[must_use]
    pub fn end(self) -> Over {
        let over = self.program.end(self.alone);
        let unknown = || Status::Unknown("ended in a way that is not known".into());
        Over {
            gone: over.gone,
            status: over.status.map_or_else(unknown, status),
        }
    }
}

impl<A: AsyncFn(&Start<'_>) -> Result<(), String>> Process<A> {
    /// Start the tool of `run` to talk to it, with the variables `added` beside those of
    /// the run. The input of the run does not count, and of the limits only
    /// [`Limits::messages`] holds.
    ///
    /// # Errors
    /// It did not start, or it was not allowed to.
    pub async fn talk(
        &self,
        run: Run,
        added: Added<'_>,
        limits: &Limits,
    ) -> Result<Talk, NotStarted> {
        let run = Run { input: None, ..run };
        let settled = self.settle(&run, Some(added)).await?;
        let mark = settled.depth.to_string();
        let mut limits = settled.limits(limits, self.outlived);
        limits.stop = part(limits.stop, settled.depth);
        let added = [added.withheld, added.shown].concat();
        let started = ob_runner::talk(&settled.program(&run, &mark, &added), &added, &limits);
        let started = started.map_err(|why| settled.failed(&run, &why))?;
        Ok(Talk {
            input: started.input,
            output: started.output,
            messages: Messages(started.messages),
            ending: Ending {
                program: started.ending,
                alone: limits.stop,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host inside a run is killed once the time of that is over, and has to be done
    /// with its own tool before. It has half of that time for it.
    #[test]
    fn a_tool_inside_a_run_is_ended_before_that_run() {
        let stop = |depth| time_to_end(ob_runner::Limits::default().stop, depth);
        assert_eq!(both_parts(1), Duration::from_secs(2));
        for depth in 2..=DEEPEST {
            assert_eq!(both_parts(depth), stop(depth - 1) / 2, "{depth}");
        }
    }
}
