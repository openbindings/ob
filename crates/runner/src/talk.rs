//! A program that something talks to while it runs. Whoever does has its own ends of
//! the pipes, which block, so they are for threads. Here is the rest: its standard
//! error is read, and it is ended with its group.
use crate::{
    Limits, NotStarted, Program, Tail,
    exchange::{CHUNK, Pipes, check},
    system::{Output, Process},
};
use std::{
    io::{self, PipeWriter, Read},
    process::ExitStatus,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

/// How often a program that is to end by itself is looked at.
const LOOK: Duration = Duration::from_millis(5);

/// A started program.
pub struct Talk {
    /// Its standard input. Dropping this ends that.
    pub input: PipeWriter,
    /// Its standard output. The program waits while nobody reads it.
    pub output: Output,
    pub messages: Messages,
    pub ending: Ending,
}

/// What the program writes to standard error. It is read all the time, so the program
/// never waits for that.
#[derive(Clone, Debug, Default)]
pub struct Messages(Arc<Mutex<Tail>>, Arc<AtomicBool>);
impl Messages {
    /// The end of it, as far as it came.
    #[must_use]
    pub fn so_far(&self) -> Tail {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether nothing more can come. A process that the program left behind can hold
    /// them open after its end.
    #[must_use]
    pub fn is_whole(&self) -> bool {
        self.1.load(Ordering::Acquire)
    }

    /// Reads them on a thread of its own, which ends with the pipe.
    fn follow(&self, mut pipe: Output, limit: usize) -> io::Result<()> {
        let (tail, whole) = (self.0.clone(), self.1.clone());
        let read = move || {
            let mut piece = vec![0; CHUNK];
            loop {
                match pipe.read(&mut piece) {
                    Ok(0) => break,
                    Ok(n) => {
                        let mut tail = tail.lock().unwrap_or_else(PoisonError::into_inner);
                        tail.keep(&piece[..n], limit);
                    }
                    Err(why) if why.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            whole.store(true, Ordering::Release);
        };
        let thread = thread::Builder::new().name("ob-runner-messages".into());
        thread.spawn(read).map(drop)
    }
}

/// Ends the program. Dropping this stops it as dropping a call of [`crate::run`] does.
pub struct Ending {
    process: Process,
    limits: Limits,
    ended: bool,
    hurry: Hurry,
}

/// Lets another thread shorten an end, also one that has begun: the program gets no more
/// time to end by itself or because it was asked to, and is killed.
#[derive(Clone, Debug, Default)]
pub struct Hurry(Arc<AtomicBool>);
impl Hurry {
    pub fn up(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub(crate) fn is_on(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// How a program that was talked to ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Over {
    /// Nothing of its process group still runs, on Windows of its job.
    pub gone: bool,
    /// None where it is not known.
    pub status: Option<ExitStatus>,
}

impl Ending {
    /// What shortens this end.
    #[must_use]
    pub fn hurry(&self) -> Hurry {
        self.hurry.clone()
    }

    /// Waits for so long until the program and its group have ended by themselves, and
    /// stops what is left as dropping a call of [`crate::run`] does. A program ends when
    /// its input does, so that is over before, or soon after. Something should read its
    /// output meanwhile, since it can wait for that.
    ///
    /// This blocks the thread. [`Limits::outlived`] is not called: the answer says it.
    #[must_use]
    pub fn end(mut self, alone: Duration) -> Over {
        let until = Instant::now() + alone;
        while !self.process.is_over() && Instant::now() < until && !self.hurry.is_on() {
            thread::sleep(LOOK);
        }
        // Nobody is signalled where nobody is left.
        let gone = self.process.is_over() || self.stop();
        self.ended = true;
        let status = if gone {
            self.process.collect().ok()
        } else {
            None
        };
        Over { gone, status }
    }

    fn stop(&mut self) -> bool {
        // The outputs are read elsewhere.
        let mut pipes = Pipes {
            stdin: None,
            stdout: None,
            stderr: None,
        };
        self.process.stop(self.limits.stop, &self.hurry, &mut pipes)
    }
}
impl Drop for Ending {
    fn drop(&mut self) {
        if !self.ended && !self.stop() {
            (self.limits.outlived)();
        }
    }
}

pub fn talk(
    program: &Program<'_>,
    added: &[(String, String)],
    limits: &Limits,
) -> Result<Talk, NotStarted> {
    check(program)?;
    let messages = Messages::default();
    let read = |pipe| messages.follow(pipe, limits.stderr);
    let (process, (input, output)) = Process::talk(program, added, read)?;
    Ok(Talk {
        input,
        output,
        messages,
        ending: Ending {
            process,
            limits: *limits,
            ended: false,
            hurry: Hurry::default(),
        },
    })
}
