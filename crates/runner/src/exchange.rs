//! What is the same on every system: the program's input and both of its outputs
//! pass at once, and it is stopped unless it ended by itself.
use crate::{
    Cause, Ended, Failure, Hurry, Limits, NotStarted, Program, Tail,
    system::{self, Process, Reader, Writer},
};
use std::{
    io,
    ops::ControlFlow,
    process::ExitStatus,
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, time::sleep};

/// How much of a pipe is read at once: what one holds.
pub(crate) const CHUNK: usize = 64 << 10;
/// The most that a pipe holds, unless the system is told otherwise. What comes
/// after this much once the program has ended is not the program's.
const PIPE: usize = 1 << 20;

/// This process's ends of the program's pipes.
pub(crate) struct Pipes {
    /// `None` if there is none, all of it is written, or the program stopped
    /// reading. Otherwise it stays open until the program is stopped: a closed
    /// input would tell it that what it had was all.
    pub stdin: Option<Writer>,
    /// `None` once it has ended, as is `stderr`.
    pub stdout: Option<Reader>,
    pub stderr: Option<Reader>,
}

pub async fn run(program: &Program<'_>, limits: &Limits) -> Result<Ended, Failure> {
    let mut stdout = Vec::new();
    let ended = exchange(program, limits, async |piece: &[u8]| {
        if piece.len() > limits.stdout - stdout.len() {
            return Err(Cause::TooMuchOutput);
        }
        stdout.extend_from_slice(piece);
        Ok(())
    });
    let (status, stderr) = ended.await?;
    Ok(Ended {
        status,
        stdout,
        stderr,
    })
}

pub async fn stream(
    program: &Program<'_>,
    limits: &Limits,
    mut take: impl AsyncFnMut(&[u8]) -> ControlFlow<()>,
) -> Result<Ended, Failure> {
    let ended = exchange(program, limits, async |piece: &[u8]| {
        match take(piece).await {
            ControlFlow::Continue(()) => Ok(()),
            ControlFlow::Break(()) => Err(Cause::Unwanted),
        }
    });
    let (status, stderr) = ended.await?;
    Ok(Ended {
        status,
        stdout: Vec::new(),
        stderr,
    })
}

async fn exchange(
    program: &Program<'_>,
    limits: &Limits,
    take: impl AsyncFnMut(&[u8]) -> Result<(), Cause>,
) -> Result<(ExitStatus, Tail), Failure> {
    let mut running = Running::start(program, limits).map_err(Failure::NotStarted)?;
    let mut stderr = Tail::default();
    let input = program.stdin.unwrap_or_default();
    match running.exchange(input, limits, take, &mut stderr).await {
        Ok(status) => Ok((status, stderr)),
        Err(cause) => Err(Failure::Started { cause, stderr }),
    }
}

/// What the system would not say as plainly.
pub(crate) fn check(program: &Program<'_>) -> Result<(), NotStarted> {
    if !program.file.is_absolute() {
        let why = "the program's file is not an absolute path";
        return Err(NotStarted::File(io::Error::new(
            io::ErrorKind::InvalidInput,
            why,
        )));
    }
    // The system reports either missing in the same way.
    if !program
        .folder
        .metadata()
        .map_err(NotStarted::Folder)?
        .is_dir()
    {
        return Err(NotStarted::Folder(io::ErrorKind::NotADirectory.into()));
    }
    Ok(())
}

/// A started program, stopped when this is dropped unless it was collected.
struct Running {
    process: Process,
    pipes: Pipes,
    collected: bool,
    limits: Limits,
}

impl Running {
    fn start(program: &Program<'_>, limits: &Limits) -> Result<Self, NotStarted> {
        check(program)?;
        let (process, pipes) = Process::start(program)?;
        Ok(Self {
            process,
            pipes,
            collected: false,
            limits: *limits,
        })
    }

    fn stop(&mut self) {
        if !(self.process).stop(self.limits.stop, &Hurry::default(), &mut self.pipes) {
            (self.limits.outlived)();
        }
    }

    /// Give the program its input and take its outputs, all at once, until it
    /// has ended and closed them. While `take` has a piece of standard output,
    /// the rest waits.
    async fn exchange(
        &mut self,
        mut input: &[u8],
        limits: &Limits,
        mut take: impl AsyncFnMut(&[u8]) -> Result<(), Cause>,
        stderr: &mut Tail,
    ) -> Result<ExitStatus, Cause> {
        let (mut out, mut err) = (vec![0; CHUNK], vec![0; CHUNK]);
        let mut ended = false;
        // Whether standard output was read last, so that it is another's turn.
        let mut others = false;
        let mut linger = std::pin::pin!(sleep(Duration::ZERO));
        // How much was read after the end.
        let mut late = 0;
        while !ended || self.pipes.stdout.is_some() || self.pipes.stderr.is_some() {
            if input.is_empty() {
                self.pipes.stdin = None;
            }
            // In this order nothing keeps the rest waiting for good. Standard
            // output can go on without end, so after each piece of it one of
            // the others has a turn. So can standard error, and it comes last.
            tokio::select! { biased;
                read = read(&mut self.pipes.stdout, &mut out), if !others => {
                    match read.map_err(Cause::Lost)? {
                        0 => self.pipes.stdout = None,
                        n => {
                            let given = Instant::now();
                            take(&out[..n]).await?;
                            others = true;
                            late += if ended { n } else { 0 };
                            // The program's own output is not lost because
                            // whoever takes it is slow.
                            if late <= PIPE {
                                let later = linger.deadline() + given.elapsed();
                                linger.as_mut().reset(later);
                            }
                        }
                    }
                }
                () = self.process.ended(), if !ended => {
                    ended = true;
                    linger.set(sleep(limits.linger));
                }
                () = &mut linger, if ended => break,
                wrote = write(&mut self.pipes.stdin, input) => match wrote {
                    Ok(n) => input = &input[n..],
                    // The program needed no more of it.
                    Err(e) if e.kind() == io::ErrorKind::BrokenPipe => input = &[],
                    Err(e) => return Err(Cause::Lost(e)),
                },
                read = read(&mut self.pipes.stderr, &mut err) => match read.map_err(Cause::Lost)? {
                    0 => self.pipes.stderr = None,
                    n => stderr.keep(&err[..n], limits.stderr),
                },
                // None of them had anything to do.
                () = std::future::ready(()), if others => others = false,
            }
        }
        let held = self.pipes.stdout.is_some();
        if held {
            self.stop();
        }
        let status = self.process.collect().map_err(Cause::Lost)?;
        self.collected = true;
        if held {
            return Err(Cause::OutputHeld(status));
        }
        Ok(status)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.collected {
            self.stop();
        }
    }
}

impl Tail {
    pub(crate) fn keep(&mut self, more: &[u8], limit: usize) {
        self.bytes.extend_from_slice(more);
        let over = self.bytes.len().saturating_sub(limit);
        self.bytes.drain(..over);
        self.omitted += over as u64;
    }
}

/// Read some of an open pipe. A closed one never gives more.
async fn read(pipe: &mut Option<Reader>, into: &mut [u8]) -> io::Result<usize> {
    match pipe {
        Some(pipe) => system::read(pipe, into).await,
        None => std::future::pending().await,
    }
}

async fn write(pipe: &mut Option<Writer>, from: &[u8]) -> io::Result<usize> {
    match pipe {
        Some(pipe) => pipe.write(&from[..from.len().min(CHUNK)]).await,
        None => std::future::pending().await,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    /// Whoever wants to know hears of a stop that gave up, and of no other. This
    /// one gives up because something else in this process collected the program.
    #[tokio::test(flavor = "current_thread")]
    async fn a_stop_that_gave_up_is_told_of() {
        static TOLD: AtomicUsize = AtomicUsize::new(0);
        let limits = Limits {
            outlived: || {
                TOLD.fetch_add(1, SeqCst);
            },
            ..Limits::default()
        };
        let folder = tempfile::tempdir().unwrap();
        let program = Program {
            file: std::path::Path::new("/bin/sleep"),
            words: &["20".to_owned()],
            stdin: None,
            folder: folder.path(),
            environment: None,
            nesting: None,
            mark: None,
        };
        drop(Running::start(&program, &limits).unwrap());
        assert_eq!(TOLD.load(SeqCst), 0);
        let running = Running::start(&program, &limits).unwrap();
        running.process.lose();
        drop(running);
        assert_eq!(TOLD.load(SeqCst), 1);
    }
}
