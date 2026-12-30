use crate::{
    Deliver, Limits, NotStarted, NotWhole, Outcome, Process, Run, Start, Status, Stream, Tail,
    Tool,
    process::{INSIDE, Settled, depth, failed},
};
use ob_runner::Program;
use std::{
    cell::RefCell,
    io::{self, Write},
    ops::ControlFlow,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{Notify, oneshot, watch};

/// Delivers a run to code in this process where the program about to start is
/// this one, and else starts it as `program` does.
///
/// Everything up to the start is that delivery's own: the file, the folder and
/// the question. Only then is `local` asked, once, and its answer is final.
#[derive(Clone, Debug)]
pub struct Memory<A, L> {
    pub program: Process<A>,
    /// The code that the start would lead to, if it is in this process. That it
    /// is, only the host can know: nothing here checks it. A run that
    /// [needs a process](Start::needs_a_process) gets one, and this is not asked.
    pub local: L,
}

/// Code of this process that does what a program would do for one run.
pub struct Code {
    /// Runs on a thread of its own, with the stack of a main thread. It gives
    /// the number that it would exit with.
    pub enter: Box<dyn FnOnce(Entered) -> i32 + Send>,
    /// Whether the run changes nothing. Dropping the call then does not wait for
    /// its end, and nobody sees what it still does. Other code must end soon once
    /// it is stopped: the wait for it is short, and it is left behind after that.
    pub only_reads: bool,
}

/// What the code gets, in place of a process's own.
pub struct Entered {
    pub words: Vec<String>,
    pub input: Option<Vec<u8>>,
    pub folder: PathBuf,
    pub output: Output,
    pub messages: Messages,
    /// Whether the run was stopped. A write to the output fails for that reason
    /// alone, so code that sees one fail finds the stop here.
    pub stop: Stop,
}

/// The stop of a run, for code that waits for something else than its output.
#[derive(Clone, Debug)]
pub struct Stop(watch::Receiver<Option<Why>>);
impl Stop {
    pub fn is_here(&self) -> bool {
        self.0.borrow().is_some()
    }
    pub async fn comes(&mut self) {
        // The other end is there for as long as the run has an output.
        let _ = self.0.wait_for(Option::is_some).await;
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Why {
    TooMuchOutput,
    NotWanted,
}

impl<A, L> Deliver for Memory<A, L>
where
    A: AsyncFn(&Start<'_>) -> Result<(), String>,
    L: Fn(&Start<'_>) -> Option<Code>,
{
    async fn deliver(&self, run: Run, limits: &Limits) -> Result<Outcome, NotStarted> {
        let settled = self.program.settle(&run, None).await?;
        let Some(code) = self.code(&run, &settled) else {
            let start = async |program: &Program<'_>, limits: &ob_runner::Limits| {
                ob_runner::run(program, limits).await
            };
            let outlived = self.program.outlived;
            return settled.start(&run, limits, outlived, start).await;
        };
        enter_whole(run, settled.folder, code, limits, self.program.outlived).await
    }
}

/// Does `run` in `folder` by `code`, for a host that made the run for its own
/// code, and keeps the output whole, where [`enter`] hands it on. No program file
/// is looked for, so none can take its place, and nothing is asked. `outlived` is
/// as for [`Process::outlived`].
///
/// # Errors
/// It did not start, as the system has no thread for it.
pub async fn enter_whole(
    run: Run,
    folder: PathBuf,
    code: Code,
    limits: &Limits,
    outlived: fn(),
) -> Result<Outcome, NotStarted> {
    let mut running = Running::start(run, folder, code, *limits, Mode::Kept, outlived)?;
    let status = tokio::select! {
        ended = &mut running.ended => ended.ok(),
        // There was too much.
        () = running.shared.changed.notified() => {
            running.stop();
            None
        }
    };
    Ok(running.outcome(status))
}

impl<A, L> Stream for Memory<A, L>
where
    A: AsyncFn(&Start<'_>) -> Result<(), String>,
    L: Fn(&Start<'_>) -> Option<Code>,
{
    async fn stream(
        &self,
        run: Run,
        limits: &Limits,
        take: impl AsyncFnMut(&[u8]) -> ControlFlow<()>,
    ) -> Result<Outcome, NotStarted> {
        let settled = self.program.settle(&run, None).await?;
        let Some(code) = self.code(&run, &settled) else {
            let start = async |program: &Program<'_>, limits: &ob_runner::Limits| {
                ob_runner::stream(program, limits, take).await
            };
            let outlived = self.program.outlived;
            return settled.start(&run, limits, outlived, start).await;
        };
        let outlived = self.program.outlived;
        let running = Running::start(run, settled.folder, code, *limits, Mode::HandedOn, outlived)?;
        Ok(running.hand_on(take).await)
    }
}

/// Runs `code`, which the host chose by itself, as [`Memory`] runs that of a
/// program, and hands on its output. It counts as one more run that everything
/// it starts is inside ([`DEPTH`](crate::DEPTH)). `name` is what messages call it.
///
/// If this is dropped, the run is stopped at once, and `together` has the wait for
/// its end. After that wait, `code` itself has to tell whether it ended.
///
/// # Errors
/// It did not start, as it would be too deep or the system has no thread for it.
pub async fn enter(
    name: &str,
    code: Code,
    folder: PathBuf,
    limits: &Limits,
    together: &Together,
    take: impl AsyncFnMut(&[u8]) -> ControlFlow<()>,
) -> Result<Outcome, NotStarted> {
    depth(name)?;
    let run = Run {
        tool: Tool {
            name: name.into(),
            program: None,
        },
        words: Vec::new(),
        input: None,
        folder: None,
        environment: None,
    };
    let mut running = Running::start(run, folder, code, *limits, Mode::HandedOn, || {})?;
    running.together = Some(together.clone());
    Ok(running.hand_on(take).await)
}

/// Whether a run that this thread starts now would not be too deep.
///
/// # Errors
/// It would.
pub fn has_room(name: &str) -> Result<(), NotStarted> {
    depth(name).map(drop)
}

/// Runs that can be stopped at the same moment, so that their ends are waited for
/// together, and not one after another.
#[derive(Clone, Default)]
pub struct Together(Rc<RefCell<Vec<mpsc::Receiver<()>>>>);
impl Together {
    /// Waits for the runs that were stopped, all in all no longer than for one.
    pub fn wait(&self) {
        let until = Instant::now() + STOP;
        for gone in self.0.take() {
            let _ = gone.recv_timeout(until.saturating_duration_since(Instant::now()));
        }
    }
}

impl<A, L: Fn(&Start<'_>) -> Option<Code>> Memory<A, L> {
    fn code(&self, run: &Run, at: &Settled) -> Option<Code> {
        let start = Start::of(run, &at.file, &at.folder);
        match start.needs_a_process() {
            Some(_) => None,
            None => (self.local)(&start),
        }
    }
}

/// How long a stop waits for code that does not end. A thread cannot be killed as
/// a program is, so after this it is left behind. This is longer than such code
/// needs to stop a program of its own, unless that one goes on starting others.
const STOP: Duration = Duration::from_secs(3);

/// One run, which is [stopped](Running::stop) when this is dropped.
struct Running {
    shared: Arc<Shared>,
    /// The number the code gave. Without one, its thread is gone.
    ended: oneshot::Receiver<i32>,
    /// Closes once the thread is done, if somebody waits for that.
    thread: Option<mpsc::Receiver<()>>,
    /// Who waits for that, if not the one that stops it.
    together: Option<Together>,
    outlived: fn(),
}
impl Running {
    fn start(
        run: Run,
        folder: PathBuf,
        Code { enter, only_reads }: Code,
        limits: Limits,
        mode: Mode,
        outlived: fn(),
    ) -> Result<Self, NotStarted> {
        let inside = INSIDE.get() + 1;
        let (stopped, stop) = watch::channel(None);
        let shared = Arc::new(Shared {
            limits,
            mode,
            state: Mutex::default(),
            stopped,
            changed: Notify::new(),
            used: Condvar::new(),
        });
        let (done, ended) = oneshot::channel();
        let entered = Entered {
            words: run.words,
            input: run.input,
            folder,
            output: Output(shared.clone()),
            messages: Messages(shared.clone()),
            stop: Stop(stop),
        };
        let (running, thread) = mpsc::channel();
        // The stack of a main thread. One that overflows ends the whole process.
        let started = thread::Builder::new().stack_size(8 << 20).spawn(move || {
            let _running = running;
            INSIDE.set(inside);
            // A program that panics exits with 101.
            let status = catch_unwind(AssertUnwindSafe(|| enter(entered)));
            let _ = done.send(status.unwrap_or(101));
        });
        started.map_err(|why| failed(&run.tool.name, &why.to_string()))?;
        Ok(Self {
            shared,
            ended,
            thread: (!only_reads).then_some(thread),
            together: None,
            outlived,
        })
    }

    /// Gives `take` the output piece by piece until the run has ended.
    async fn hand_on(mut self, mut take: impl AsyncFnMut(&[u8]) -> ControlFlow<()>) -> Outcome {
        let mut status = None;
        loop {
            // What came before the end is there when the end is.
            let piece = std::mem::take(&mut self.shared.lock().output);
            if !piece.is_empty() {
                if take(&piece).await.is_break() {
                    self.stop();
                    return self.outcome(None);
                }
                self.shared.used();
            } else if status.is_some() {
                return self.outcome(status.flatten());
            } else {
                tokio::select! {
                    ended = &mut self.ended => status = Some(ended.ok()),
                    () = self.shared.changed.notified() => {}
                }
            }
        }
    }

    /// Stops the run as far as possible, and waits for its thread if it has one
    /// to wait for, but no longer than [`STOP`].
    fn stop(&mut self) {
        self.shared.stop(&self.shared.lock(), Why::NotWanted);
        let thread = self.thread.take();
        if let Some(together) = &self.together {
            together.0.borrow_mut().extend(thread);
            return;
        }
        let gone = thread.map(|gone| gone.recv_timeout(STOP));
        if gone == Some(Err(mpsc::RecvTimeoutError::Timeout)) {
            (self.outlived)();
        }
    }

    /// What came of the run, given the number that its code gave, or of one that
    /// was stopped because its output was not wanted.
    fn outcome(&self, status: Option<i32>) -> Outcome {
        let mut state = self.shared.lock();
        let unknown = |why: &str| Status::Unknown(why.into());
        let (status, output) = match self.shared.stopped() {
            Some(Why::TooMuchOutput) => (
                unknown("was stopped because it wrote too much output"),
                Err(NotWhole::TooLong),
            ),
            Some(Why::NotWanted) => (
                unknown("was stopped because no more of its output was wanted"),
                Err(NotWhole::Open),
            ),
            None => {
                let status = match status {
                    // A program that starts another sees no more than this of it.
                    Some(status) if cfg!(windows) => Status::Exit(status.cast_unsigned()),
                    Some(status) => Status::Exit(u32::from(status as u8)),
                    None => unknown("ended in a way that is not known"),
                };
                (status, Ok(std::mem::take(&mut state.output)))
            }
        };
        Outcome {
            status,
            output,
            messages: std::mem::take(&mut state.messages),
        }
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What becomes of the output.
#[derive(PartialEq)]
enum Mode {
    /// It is kept whole, up to the limit.
    Kept,
    /// It is given to the caller piece by piece. The code waits with the next
    /// piece until the caller has used the last one.
    HandedOn,
}
/// The most bytes of one piece that is handed on, as much as a pipe holds.
const PIECE: usize = 64 << 10;

/// What the caller and the code share while it runs.
struct Shared {
    limits: Limits,
    mode: Mode,
    state: Mutex<State>,
    /// Why the run was stopped. This alone makes its writes fail, and it is what
    /// the code's [`Stop`] sees, so neither can be without the other. It changes
    /// only while `state` is held, for those who wait with it.
    stopped: watch::Sender<Option<Why>>,
    /// There is a piece to hand on, or too much output.
    changed: Notify,
    /// The last piece was used, or the run was stopped.
    used: Condvar,
}
#[derive(Default)]
struct State {
    /// All of it, or the piece to hand on next.
    output: Vec<u8>,
    /// The caller has not used the last piece yet.
    busy: bool,
    messages: Tail,
}
impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn stopped(&self) -> Option<Why> {
        *self.stopped.borrow()
    }
    /// Stops the run, for the first reason that there is.
    fn stop(&self, _held: &MutexGuard<'_, State>, why: Why) {
        self.stopped.send_if_modified(|stopped| {
            let first = stopped.is_none();
            stopped.get_or_insert(why);
            first
        });
        self.used.notify_all();
        self.changed.notify_one();
    }
    /// Not a broken pipe: code may take that for a reader that left, and go on
    /// to its answer.
    fn open(&self) -> io::Result<()> {
        match self.stopped() {
            Some(_) => Err(io::Error::other("the run was stopped")),
            None => Ok(()),
        }
    }
    fn used(&self) {
        self.lock().busy = false;
        self.used.notify_all();
    }
}

/// The standard output of code that runs in memory.
pub struct Output(Arc<Shared>);
impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let shared = &self.0;
        let mut state = shared.lock();
        if shared.mode == Mode::Kept {
            if bytes.len() > shared.limits.output - state.output.len() {
                shared.stop(&state, Why::TooMuchOutput);
            }
            shared.open()?;
            state.output.extend_from_slice(bytes);
            return Ok(bytes.len());
        }
        let full = |state: &mut State| state.busy && shared.stopped().is_none();
        let waited = shared.used.wait_while(state, full);
        state = waited.unwrap_or_else(PoisonError::into_inner);
        shared.open()?;
        let piece = &bytes[..bytes.len().min(PIECE)];
        state.output.extend_from_slice(piece);
        state.busy = !piece.is_empty();
        shared.changed.notify_one();
        Ok(piece.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.open()
    }
}

/// The standard error of code that runs in memory. A program that was stopped
/// says no more, so what comes after that is dropped.
pub struct Messages(Arc<Shared>);
impl Write for Messages {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut state = self.0.lock();
        if self.0.open().is_ok() {
            let tail = &mut state.messages;
            tail.bytes.extend_from_slice(bytes);
            let over = tail.bytes.len().saturating_sub(self.0.limits.messages);
            tail.bytes.drain(..over);
            tail.omitted += over as u64;
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
