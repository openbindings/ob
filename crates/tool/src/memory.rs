use crate::{
    Deliver, Limits, NotStarted, NotWhole, Outcome, Process, Run, Start, Status, Tail,
    process::failed,
};
use std::{
    cell::Cell,
    io::{self, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread::{self, JoinHandle},
};

/// Delivers a run to code in this process that is the program `program` finds.
/// That it is, only the host can know: nothing here checks it. Everything up to
/// the start is the other delivery's own: the file, the folder and the question.
///
/// The code runs on a thread of its own. It is stopped by failing its next
/// write to the output, so one that writes nothing goes on to its end, and
/// dropping the call waits for that.
#[derive(Clone, Debug)]
pub struct Memory<A, E> {
    pub program: Process<A>,
    /// The code. It gives the number that it would exit with.
    pub enter: E,
}

/// What the code gets, in place of a process's own.
pub struct Entered {
    pub words: Vec<String>,
    pub input: Option<Vec<u8>>,
    pub folder: PathBuf,
    pub output: Output,
    pub messages: Messages,
}

/// How deep a run in memory may be inside others.
const DEPTH: usize = 8;
thread_local! {
    static INSIDE: Cell<usize> = const { Cell::new(0) };
}

impl<A, E> Memory<A, E> {
    /// Whether this delivery can carry `run` without a difference. The
    /// variables of a process are the same for all of its threads, and a folder
    /// that nothing can be started in is for a start to report.
    #[must_use]
    pub fn takes(&self, run: &Run) -> bool {
        let folder = |folder: &PathBuf| folder.is_absolute() && folder.join(".").is_dir();
        run.environment.is_none() && run.folder.as_ref().is_none_or(folder)
    }
}

impl<A, E> Deliver for Memory<A, E>
where
    A: AsyncFn(&Start<'_>) -> Result<(), String>,
    E: FnOnce(Entered) -> i32 + Clone + Send + 'static,
{
    async fn deliver(&self, run: Run, limits: &Limits) -> Result<Outcome, NotStarted> {
        let name = &run.tool.name;
        if !self.takes(&run) {
            return Err(failed(name, "it needs a process with these surroundings"));
        }
        let depth = INSIDE.get() + 1;
        if depth > DEPTH {
            return Err(failed(name, "ob is already inside itself too often"));
        }
        let (_, folder) = self.program.settle(&run).await?;
        let Run {
            tool, words, input, ..
        } = run;
        let shared = Arc::new(Shared {
            limits: *limits,
            state: Mutex::default(),
        });
        let (done, ended) = tokio::sync::oneshot::channel();
        let entered = Entered {
            words,
            input,
            folder,
            output: Output(shared.clone()),
            messages: Messages(shared.clone()),
        };
        let enter = self.enter.clone();
        // The stack of a main thread. One that overflows ends the whole process.
        let thread = thread::Builder::new().stack_size(8 << 20).spawn(move || {
            INSIDE.set(depth);
            // A program that panics exits with 101.
            let status = catch_unwind(AssertUnwindSafe(|| enter(entered)));
            let _ = done.send(status.unwrap_or(101));
        });
        let running = Running {
            shared,
            thread: Some(thread.map_err(|why| failed(&tool.name, &why.to_string()))?),
        };
        let status = ended.await;
        let mut state = running.shared.lock();
        let unknown = |why: &str| Status::Unknown(why.into());
        Ok(Outcome {
            status: match status {
                _ if state.too_long => unknown("was stopped because it wrote too much output"),
                // A program that starts another sees no more than this of it.
                Ok(status) if cfg!(windows) => Status::Exit(status.cast_unsigned()),
                Ok(status) => Status::Exit(u32::from(status as u8)),
                Err(_) => unknown("ended in a way that is not known"),
            },
            output: match state.too_long {
                true => Err(NotWhole::TooLong),
                false => Ok(std::mem::take(&mut state.output)),
            },
            messages: std::mem::take(&mut state.messages),
        })
    }
}

/// The thread of one run. Dropped before the run's end, it stops the run and
/// waits for it.
struct Running {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl Drop for Running {
    fn drop(&mut self) {
        self.shared.lock().stopped = true;
        let _ = self.thread.take().map(JoinHandle::join);
    }
}

/// What the caller and the code share while it runs.
struct Shared {
    limits: Limits,
    state: Mutex<State>,
}
#[derive(Default)]
struct State {
    stopped: bool,
    too_long: bool,
    output: Vec<u8>,
    messages: Tail,
}
impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The standard output of code that runs in memory.
pub struct Output(Arc<Shared>);
impl Output {
    /// Not a broken pipe: code may take that for a reader that left, and go on
    /// to its answer.
    fn open(state: &State) -> io::Result<()> {
        match state.stopped || state.too_long {
            true => Err(io::Error::other("the run was stopped")),
            false => Ok(()),
        }
    }
}
impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut state = self.0.lock();
        state.too_long |= bytes.len() > self.0.limits.output - state.output.len();
        Self::open(&state)?;
        state.output.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Self::open(&self.0.lock())
    }
}

/// The standard error of code that runs in memory. A program that was stopped
/// says no more, so what comes after that is dropped.
pub struct Messages(Arc<Shared>);
impl Write for Messages {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut state = self.0.lock();
        if Output::open(&state).is_ok() {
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
