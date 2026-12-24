//! What a run of ob reads and writes, apart from its words: the process's own
//! standard streams and folder, or in their place what a caller in this
//! process gives.
//!
//! Only `ob validate` and `ob runtime validate-document` ask for them here.
//! The other commands use the process's own ([`crate::output`]), so
//! [`crate::enter`] takes no other command for a caller. The environment is
//! always the process's.
use crate::{
    obi,
    output::{self, Stderr, Stdout},
};
use std::{
    borrow::Cow,
    cell::{RefCell, RefMut},
    io::{self, IsTerminal, Read, Write},
    path::{Path, PathBuf},
};

/// By default the process's own.
#[derive(Default)]
pub(crate) struct Run(Option<Given>);

struct Given {
    folder: PathBuf,
    stdin: RefCell<Box<dyn Read>>,
    stdout: RefCell<Box<dyn Write>>,
    stderr: RefCell<Box<dyn Write>>,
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
        stdin: impl Read + 'static,
        stdout: impl Write + 'static,
        stderr: impl Write + 'static,
    ) -> Self {
        Self(Some(Given {
            folder,
            stdin: RefCell::new(Box::new(stdin)),
            stdout: RefCell::new(Box::new(stdout)),
            stderr: RefCell::new(Box::new(stderr)),
        }))
    }
    pub(crate) fn is_process(&self) -> bool {
        self.0.is_none()
    }
    pub(crate) fn stdin(&self) -> Box<dyn Read + '_> {
        match &self.0 {
            None => Box::new(io::stdin().lock()),
            Some(given) => Box::new(Lent(given.stdin.borrow_mut())),
        }
    }
    pub(crate) fn stdout(&self) -> Stdout<'_> {
        match &self.0 {
            None => output::stdout(),
            Some(given) => Stdout::given(Lent(given.stdout.borrow_mut())),
        }
    }
    pub(crate) fn stderr(&self) -> Stderr<'_> {
        match &self.0 {
            None => output::stderr(),
            Some(given) => Stderr::given(Lent(given.stderr.borrow_mut())),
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

/// A given stream, for as long as one use of it takes. Its errors are final:
/// what reads and writes through it would try again after
/// [`io::ErrorKind::Interrupted`], for ever if that is how the caller stops.
struct Lent<'a, T: ?Sized>(RefMut<'a, Box<T>>);
fn last<T>(done: io::Result<T>) -> io::Result<T> {
    done.map_err(|error| match error.kind() {
        io::ErrorKind::Interrupted => io::Error::other(obi::reason(&error)),
        _ => error,
    })
}
impl Read for Lent<'_, dyn Read> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        last(self.0.read(into))
    }
}
impl Write for Lent<'_, dyn Write> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        last(self.0.write(bytes))
    }
    fn flush(&mut self) -> io::Result<()> {
        last(self.0.flush())
    }
}
