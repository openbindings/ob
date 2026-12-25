//! What a run of ob reads and writes, apart from its words: the process's own
//! standard streams and folder, or in their place what a caller in this
//! process gives.
//!
//! A run has a thread, and [`Run::here`] is the run of the thread that asks.
//! [`crate::output`] writes to it, so a thread that ob starts for a run gets
//! the run too ([`Run::within`]). The environment is always the process's, and
//! so is the folder, but for what [`Run::path`] finds: a caller gives another
//! folder only to a command that names no other file.
use crate::{
    install::applications::Taken,
    obi,
    output::{self, Stderr, Stdout},
    service::Step,
};
use ob_tool::Stop;
use std::{
    borrow::Cow,
    cell::RefCell,
    io::{self, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

/// By default the process's own.
#[derive(Clone, Default)]
pub(crate) struct Run(Option<Arc<Given>>, Option<Arc<Taken>>, Option<Arc<Step>>);

struct Given {
    folder: PathBuf,
    stdin: Mutex<Box<dyn Read + Send>>,
    stdout: Mutex<Box<dyn Write + Send>>,
    stderr: Mutex<Box<dyn Write + Send>>,
    stop: OnceLock<Stop>,
    around: OnceLock<Run>,
    gave_up: AtomicBool,
}

/// [`Run::gave_up`] of the process's own run.
static GAVE_UP: AtomicBool = AtomicBool::new(false);

thread_local! {
    static HERE: RefCell<Run> = const { RefCell::new(Run(None, None, None)) };
}

impl Run {
    /// Relative paths start at `folder`, an absolute path, and `stdout` is
    /// no terminal. `stdout` may hold back what it is given: it is flushed
    /// before the run ends, and a failed flush is a failed write.
    ///
    /// A caller stops a run by failing its next write to `stdout`, or that
    /// flush, with any error but [`io::ErrorKind::BrokenPipe`]. That one says
    /// that the reader left, and the run goes on to its answer, as a process
    /// does. The run asks for that failure between the entries of a document
    /// too ([`Run::going_on`]), and a failed write to `stderr` changes nothing.
    pub(crate) fn given(
        folder: PathBuf,
        stdin: impl Read + Send + 'static,
        stdout: impl Write + Send + 'static,
        stderr: impl Write + Send + 'static,
    ) -> Self {
        let given = Given {
            folder,
            stdin: Mutex::new(Box::new(stdin)),
            stdout: Mutex::new(Box::new(stdout)),
            stderr: Mutex::new(Box::new(stderr)),
            stop: OnceLock::new(),
            around: OnceLock::new(),
            gave_up: AtomicBool::new(false),
        };
        Self(Some(Arc::new(given)), None, None)
    }
    /// The run as it is, for words that were read with this document.
    pub(crate) fn with(self, taken: Option<Taken>) -> Self {
        Self(self.0, taken.map(Arc::new), self.2)
    }
    /// The run as it is, for one step of a graph whose call is the run `of`.
    pub(crate) fn for_step(self, step: Arc<Step>, of: &Run) -> Self {
        Self(self.0, of.1.clone(), Some(step))
    }
    /// The step that this run is, if a graph makes the call.
    pub(crate) fn step(&self) -> Option<&Step> {
        self.2.as_deref()
    }
    /// Tells the person who waits for this run what it waits for. A step of a graph
    /// says it through the call of the graph, with its name. What a program is
    /// given to run in this process says it to that program's caller.
    pub(crate) fn notice(&self, line: &str) {
        match self.step() {
            Some(step) => step.notice(line),
            // As with every notice, nothing depends on who reads it.
            None => drop(writeln!(self.stderr(), "{line}")),
        }
    }
    pub(crate) fn taken(&self) -> Option<&Taken> {
        self.1.as_deref()
    }
    /// A run that reads and writes nothing.
    pub(crate) fn silent() -> Self {
        Self::given(PathBuf::new(), io::empty(), io::sink(), io::sink())
    }
    /// The run as it is, whose caller also says when it stops it. That is for
    /// what waits for something else than its own output.
    pub(crate) fn stopped_by(self, stop: Stop) -> Self {
        if let Some(given) = &self.0 {
            let _ = given.stop.set(stop);
        }
        self
    }
    /// The run as it is, for one that the run `around` makes. That one also knows
    /// of what this one gives up on ([`Run::gives_up`]).
    pub(crate) fn inside(self, around: Run) -> Self {
        if let Some(given) = &self.0 {
            let _ = given.around.set(around);
        }
        self
    }
    fn stop(&self) -> Option<&Stop> {
        self.0.as_ref()?.stop.get()
    }
    /// Whether the caller of a given run says that it stopped it. Whoever waits
    /// for [`Run::stopped`] hears of it then.
    pub(crate) fn is_stopped(&self) -> bool {
        self.stop().is_some_and(Stop::is_here)
    }
    /// Waits for the caller of a given run to say that it stopped it. Nothing
    /// else ends this.
    pub(crate) async fn stopped(&self) {
        match self.stop().cloned() {
            Some(mut stop) => stop.comes().await,
            None => std::future::pending().await,
        }
    }
    /// Notes that this run stopped a program or a command and gave up on it. This
    /// is never taken back, because a run is one command line and answers for all
    /// that it started. So does each run [around](Run::inside) it: nobody hears
    /// what a run says once it is stopped. Runs side by side know nothing of each
    /// other. If the run around has ended, the note only comes too late.
    pub(crate) fn gives_up(&self) {
        self.mark().store(true, Relaxed);
        if let Some(around) = self.0.as_ref().and_then(|given| given.around.get()) {
            around.gives_up();
        }
    }
    /// Whether something that this run tried to stop may still go on.
    pub(crate) fn gave_up(&self) -> bool {
        self.mark().load(Relaxed)
    }
    fn mark(&self) -> &AtomicBool {
        self.0.as_ref().map_or(&GAVE_UP, |given| &given.gave_up)
    }
    /// The run of this thread.
    pub(crate) fn here() -> Self {
        // A thread that ends has none any more.
        let here = HERE.try_with(|here| here.borrow().clone());
        here.unwrap_or_default()
    }
    /// Does `work` as this run.
    pub(crate) fn within<T>(self, work: impl FnOnce() -> T) -> T {
        struct Before(Run);
        impl Drop for Before {
            fn drop(&mut self) {
                HERE.set(std::mem::take(&mut self.0));
            }
        }
        let _before = Before(HERE.replace(self));
        work()
    }
    pub(crate) fn is_process(&self) -> bool {
        self.0.is_none()
    }
    pub(crate) fn stdin(&self) -> Box<dyn Read> {
        match &self.0 {
            None => Box::new(io::stdin().lock()),
            Some(given) => Box::new(Lent(given.clone(), |given| &given.stdin)),
        }
    }
    pub(crate) fn stdout(&self) -> Stdout {
        match &self.0 {
            None => Stdout::process(),
            Some(given) => Stdout::given(Lent(given.clone(), |given| &given.stdout)),
        }
    }
    pub(crate) fn stderr(&self) -> Stderr {
        match &self.0 {
            None => Stderr::process(),
            Some(given) => Stderr::given(Lent(given.clone(), |given| &given.stderr)),
        }
    }
    pub(crate) fn stdout_is_terminal(&self) -> bool {
        self.is_process() && io::stdout().is_terminal()
    }
    /// Where the file a person names lies. An empty name stays empty, so it
    /// names no file rather than the folder.
    pub(crate) fn path<'a>(&self, name: &'a str) -> Cow<'a, Path> {
        match &self.0 {
            Some(given) if !name.is_empty() => given.folder.join(name).into(),
            _ => Path::new(name).into(),
        }
    }
    /// Whether the caller of a given run still wants it, asked before each
    /// piece of long work that writes nothing: an error says that it stopped.
    /// A process is ended from outside, so its run always goes on.
    pub(crate) fn going_on(&self) -> io::Result<()> {
        if self.is_process() {
            return Ok(());
        }
        output::unless_gone(self.stdout().flush())
    }
    /// Writes what the run left unwritten, once it is over.
    pub(crate) fn finish(&self) -> io::Result<()> {
        if self.is_process() {
            output::finish()
        } else {
            self.stdout().flush()
        }
    }
}

/// A given stream, held for each read or write alone. Its errors are final:
/// what reads and writes through it would try again after
/// [`io::ErrorKind::Interrupted`], for ever if that is how the caller stops.
struct Lent<T: ?Sized>(Arc<Given>, fn(&Given) -> &Mutex<Box<T>>);
impl<T: ?Sized> Lent<T> {
    fn with<R>(&self, work: impl FnOnce(&mut T) -> io::Result<R>) -> io::Result<R> {
        let stream = (self.1)(&self.0).lock();
        let done = work(&mut **stream.unwrap_or_else(PoisonError::into_inner));
        last(done)
    }
}
fn last<T>(done: io::Result<T>) -> io::Result<T> {
    done.map_err(|error| match error.kind() {
        io::ErrorKind::Interrupted => io::Error::other(obi::reason(&error)),
        _ => error,
    })
}
impl Read for Lent<dyn Read + Send> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        self.with(|stream| stream.read(into))
    }
}
impl Write for Lent<dyn Write + Send> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.with(|stream| stream.write(bytes))
    }
    fn flush(&mut self) -> io::Result<()> {
        self.with(|stream| stream.flush())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a run gives up on, each run around it knows too, and no other.
    #[test]
    fn a_run_answers_for_what_the_runs_inside_it_gave_up_on() {
        let outer = Run::silent();
        let [middle, beside] = [(); 2].map(|()| Run::silent().inside(outer.clone()));
        let [inner, other] = [(); 2].map(|()| Run::silent().inside(middle.clone()));
        let know = || [&outer, &middle, &beside, &inner, &other].map(Run::gave_up);
        assert_eq!(know(), [false; 5]);
        beside.clone().within(|| Run::here().gives_up());
        assert_eq!(know(), [true, false, true, false, false]);
        inner.clone().within(|| Run::here().gives_up());
        assert_eq!(know(), [true, true, true, true, false]);
        assert!(!Run::default().gave_up());
    }
}
