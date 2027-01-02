//! Shared text output for the CLI. Callers choose stdout or stderr and
//! supply the content specific to the command.
use crate::{json::Json, obi, run::Run, text};
use std::{
    cell::{Cell, RefCell},
    fmt,
    io::{self, IsTerminal, Write},
    rc::Rc,
    sync::{
        Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

/// The process's own streams while ob makes a call, each written by a thread of its own.
/// A write waits for as long as nobody reads. On the thread of the call it would keep the
/// deadline and the signals waiting with it.
struct Lanes {
    stdout: Lane,
    /// A terminal is always read, and what a person is asked there comes before the answer.
    stderr: Option<Lane>,
}
static LANES: OnceLock<Lanes> = OnceLock::new();
/// How many parts of a call's output are not all written.
static UNDELIVERED: AtomicUsize = AtomicUsize::new(0);
pub(crate) fn undelivered() -> bool {
    UNDELIVERED.load(Ordering::Acquire) > 0
}
/// When ob stops waiting for them.
static UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

struct Lane {
    work: mpsc::Sender<(Vec<u8>, Written)>,
    /// Something was given to it that nobody waited for.
    owes: AtomicBool,
}
type Written = Box<dyn FnOnce(io::Result<()>) + Send>;
impl Lane {
    fn new(mut to: impl Write + Send + 'static) -> io::Result<Self> {
        let (work, given) = mpsc::channel::<(Vec<u8>, Written)>();
        let write = move || {
            for (bytes, written) in given {
                written(to.write_all(&bytes).and_then(|()| to.flush()));
            }
        };
        let thread = std::thread::Builder::new().name("ob write".into());
        let owes = AtomicBool::new(false);
        thread.spawn(write).map(|_| Self { work, owes })
    }
    fn begin(&self, bytes: Vec<u8>, written: impl FnOnce(io::Result<()>) + Send + 'static) {
        // Its thread ends with the process.
        let _ = self.work.send((bytes, Box::new(written)));
    }
    /// `done` comes from the thread, which goes on where nobody waits any more.
    async fn write(&self, bytes: Vec<u8>, done: impl FnOnce() + Send + 'static) -> io::Result<()> {
        let (tell, written) = tokio::sync::oneshot::channel();
        self.begin(bytes, |it| {
            if it.is_ok() {
                done();
            }
            drop(tell.send(it));
        });
        written.await.unwrap_or_else(|_| Err(unread()))
    }
    /// The same after the call.
    fn write_now(&self, bytes: Vec<u8>) -> io::Result<()> {
        let (tell, written) = mpsc::channel();
        self.begin(bytes, move |it| drop(tell.send(it)));
        loop {
            let until = *UNTIL.lock().unwrap_or_else(PoisonError::into_inner);
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));
            // What can be written at once still is where no time is left.
            let wait = left.map_or(LAST_WORDS, |left| {
                left.clamp(Duration::from_millis(100), LAST_WORDS)
            });
            match written.recv_timeout(wait) {
                Ok(written) => return written,
                Err(mpsc::RecvTimeoutError::Timeout) if left != Some(Duration::ZERO) => {
                    // After a signal that ended the call, another one ends ob only now.
                    #[cfg(unix)]
                    crate::signals::give_back();
                }
                Err(_) => return Err(unread()),
            }
        }
    }
}
fn unread() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "nobody reads it")
}
/// Where the threads write.
struct Queued {
    lane: &'static Lane,
    waits: bool,
}
impl Write for Queued {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self.waits {
            true => self.lane.write_now(bytes.into())?,
            false => {
                self.lane.begin(bytes.into(), drop);
                self.lane.owes.store(true, Ordering::Release);
            }
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.lane.write_now(Vec::new())
    }
}

/// Gives the process's own streams their threads, for a call.
pub(crate) fn begin_call() -> io::Result<()> {
    if LANES.get().is_none() {
        let own = !io::stderr().is_terminal();
        let _ = LANES.set(Lanes {
            stdout: Lane::new(io::stdout())?,
            stderr: own.then(|| Lane::new(io::stderr())).transpose()?,
        });
    }
    Ok(())
}
/// After a call: what is still to be written has at least a second, and time until `end`.
/// Without an end ob waits for whoever reads, and a signal ends that.
pub(crate) fn end_call(end: Option<Instant>) {
    let until = end.map(|end| end.max(Instant::now() + LAST_WORDS));
    *UNTIL.lock().unwrap_or_else(PoisonError::into_inner) = until;
}
const LAST_WORDS: Duration = Duration::from_secs(1);
/// Waits for what the process said on standard error.
pub(crate) fn said() {
    if let Some(stderr) = LANES.get().and_then(|lanes| lanes.stderr.as_ref()) {
        let _ = stderr.write_now(Vec::new());
    }
}

/// Standard output, as every command writes it: what it cannot write is
/// [`Unwritten`], told apart from any other failure of the run. A line is
/// written as it ends; [`Write::flush`] writes what is left.
pub(crate) struct Stdout {
    to: Box<dyn Write>,
    /// Whether it is the process's own, whose failure [`finish`] asks for.
    process: bool,
}
/// The standard output of the run of this thread.
pub(crate) fn stdout() -> Stdout {
    Run::here().stdout()
}
impl Stdout {
    pub(crate) fn process() -> Self {
        let to: Box<dyn Write> = match LANES.get() {
            Some(Lanes { stdout: lane, .. }) => Box::new(Queued { lane, waits: true }),
            None => Box::new(io::stdout().lock()),
        };
        Self { to, process: true }
    }
    /// Writes a part of a call's output after what the run said before it. Whoever waits
    /// for this can stop waiting.
    pub(crate) async fn deliver(&mut self, part: Vec<u8>) -> io::Result<()> {
        let Some(lanes) = LANES.get().filter(|_| self.process) else {
            return self.write_all(&part).and_then(|()| self.flush());
        };
        UNDELIVERED.fetch_add(1, Ordering::AcqRel);
        if let Some(stderr) = &lanes.stderr
            && stderr.owes.swap(false, Ordering::AcqRel)
        {
            let _ = stderr.write(Vec::new(), || ()).await;
        }
        let done = || {
            UNDELIVERED.fetch_sub(1, Ordering::AcqRel);
        };
        let written = lanes.stdout.write(part, done).await;
        written.map_err(|cause| self.unwritten(cause))
    }
    /// The standard output a caller gives a run ([`Run::given`]).
    pub(crate) fn given(to: impl Write + 'static) -> Self {
        Self {
            to: Box::new(to),
            process: false,
        }
    }
    fn unwritten(&self, cause: io::Error) -> io::Error {
        if self.process && cause.kind() != io::ErrorKind::Interrupted {
            UNWRITTEN.store(true, Ordering::Relaxed);
        }
        io::Error::new(cause.kind(), Unwritten { cause, done: None })
    }
}
impl Write for Stdout {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.to.write(bytes).map_err(|cause| self.unwritten(cause))
    }
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        let written = self.to.write_all(bytes);
        written.map_err(|cause| self.unwritten(cause))
    }
    fn flush(&mut self) -> io::Result<()> {
        self.to.flush().map_err(|cause| self.unwritten(cause))
    }
}

/// A failed write to standard output (R8, STYLE S4), in the [`io::Error`] of
/// its kind: ob's sentence, and what the run did all the same.
#[derive(Debug)]
struct Unwritten {
    cause: io::Error,
    done: Option<String>,
}
static UNWRITTEN: AtomicBool = AtomicBool::new(false);
/// Whether `error` is that standard output's reader went away, as `grep -q`
/// or `head` does once it has read enough. Nothing says so: the run stops
/// writing standard output, and its exit status stays the answer it
/// reached (ob help exit-codes). A call ob could not finish has no answer,
/// and fails.
pub(crate) fn gone(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::BrokenPipe
}
/// `written`, with a reader that went away taken as having read it, for a
/// run that goes on to reach its answer, such as the check of the next
/// document.
pub(crate) fn unless_gone(written: io::Result<()>) -> io::Result<()> {
    match written {
        Err(error) if gone(&error) => Ok(()),
        written => written,
    }
}
/// Writes what a run that is over left unwritten, unless it has met the
/// failure already. Whoever ends the process has to come by here, since what a call said
/// on standard error may still be on its way.
pub(crate) fn finish() -> io::Result<()> {
    said();
    // A call waited for each write of its output, or was ended while it did.
    if UNWRITTEN.load(Ordering::Relaxed) || LANES.get().is_some() {
        return Ok(());
    }
    Stdout::process().flush()
}
impl std::error::Error for Unwritten {}
impl fmt::Display for Unwritten {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "cannot write standard output: {}",
            obi::reason(&self.cause)
        )?;
        self.done
            .as_ref()
            .map_or(Ok(()), |done| write!(f, "; {done}"))
    }
}
/// Whether `error` is that standard output could not be written, whose text
/// is the whole sentence.
pub(crate) fn unwritten(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|e| e.is::<Unwritten>())
}
/// `error`, saying where standard output could not be written what the run
/// did all the same, if it did anything.
pub(crate) fn after(mut error: io::Error, done: Option<String>) -> io::Error {
    let unwritten = error.get_mut().and_then(|e| e.downcast_mut::<Unwritten>());
    if let Some(unwritten) = unwritten {
        unwritten.done = done;
    }
    error
}
/// That the run wrote `files`, for [`after`]: `tasks.obi.json was written`.
pub(crate) fn written<S: AsRef<str>>(files: &[S]) -> Option<String> {
    let verb = match files {
        [] => return None,
        [_] => "was",
        _ => "were",
    };
    Some(format!("{} {verb} written", text::series(files, "and")))
}

/// Standard error, each text formatted to it written at once, so the lines
/// of runs that share it never mix. A partial write is the system's.
///
/// No write to it fails. There is nowhere left to say so, and the run does
/// what it does when nobody reads the text (`2>/dev/null`): its exit status
/// stays its answer.
pub(crate) struct Stderr(Box<dyn Write>);
/// The standard error of the run of this thread.
pub(crate) fn stderr() -> Stderr {
    Run::here().stderr()
}
impl Stderr {
    pub(crate) fn process() -> Self {
        match LANES.get().and_then(|lanes| lanes.stderr.as_ref()) {
            Some(lane) => Self(Box::new(Queued { lane, waits: false })),
            None => Self(Box::new(io::stderr().lock())),
        }
    }
    /// The standard error a caller gives a run ([`Run::given`]).
    pub(crate) fn given(to: impl Write + 'static) -> Self {
        Self(Box::new(to))
    }
}
impl Write for Stderr {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let _ = self.0.write_all(bytes);
        Ok(bytes.len())
    }
    fn write_fmt(&mut self, text: fmt::Arguments<'_>) -> io::Result<()> {
        self.write_all(text.to_string().as_bytes())
    }
    fn flush(&mut self) -> io::Result<()> {
        let _ = self.0.flush();
        Ok(())
    }
}

/// A line on standard error, written at once: a summary, or progress.
pub(crate) fn summary(out: &mut impl Write, message: impl fmt::Display) -> io::Result<()> {
    out.write_all(format!("{message}\n").as_bytes())
}

/// A verb of a change summary, its base form and its past tense.
pub(crate) type Verb = (&'static str, &'static str);
pub(crate) const ADD: Verb = ("add", "added");
pub(crate) const APPLY: Verb = ("apply", "applied");
pub(crate) const DROP: Verb = ("drop", "dropped");
pub(crate) const EMBED: Verb = ("embed", "embedded");
pub(crate) const FORMAT: Verb = ("format", "formatted");
pub(crate) const KEEP: Verb = ("keep", "kept");
pub(crate) const PRUNE: Verb = ("prune", "pruned");
pub(crate) const REPLACE: Verb = ("replace", "replaced");
pub(crate) const SKIP: Verb = ("skip", "skipped");

/// Whether a change summary says what a change did or, for `--dry-run`,
/// what it would do: one summary, its verbs in the past tense or in the
/// conditional (R5, STYLE S7 and S10).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tense {
    Done,
    Would,
}
impl Tense {
    pub(crate) fn of(dry: bool) -> Self {
        if dry { Self::Would } else { Self::Done }
    }
    /// `added`, or `would add`.
    pub(crate) fn verb(self, (base, past): Verb) -> String {
        match self {
            Self::Done => past.to_owned(),
            Self::Would => format!("would {base}"),
        }
    }
}

/// An `error:` or `hint:` line. A `warning:` line is [`Warnings`]'s alone.
pub(crate) fn diagnostic(
    out: &mut impl Write,
    label: &str,
    message: impl fmt::Display,
) -> io::Result<()> {
    self::message(out, label, message, &[], &[])
}

/// A message: its line, the detail lines that belong to it and the hints that
/// explain it (STYLE S2), none with its prefix or indent, written at once.
pub(crate) fn message(
    out: &mut impl Write,
    label: &str,
    line: impl fmt::Display,
    details: &[String],
    hints: &[String],
) -> io::Result<()> {
    let mut text = format!("{label}: {line}\n");
    for detail in details {
        text.push_str(&format!("  {detail}\n"));
    }
    for hint in hints {
        text.push_str(&format!("hint: {hint}\n"));
    }
    out.write_all(text.as_bytes())
}

/// The text of an `error:` line (R7, STYLE S4): ob's sentence, then the
/// failure's code in a final parenthesis when it has one, an interface's,
/// a kind's or one of ob's, as the JSON carries it. A usage error has none
/// (an empty code) and stays bare. Every error line is made here.
pub(crate) fn error_line(message: &str, code: &str) -> String {
    if code.is_empty() {
        message.to_owned()
    } else {
        format!("{message} ({})", crate::text::visible(code))
    }
}

/// The most detail lines a capped warning shows in text.
pub(crate) const SHOWN: usize = 10;

/// Keep one last item when its count would take as much room as the item.
pub(crate) fn shown_items<T>(items: &[T]) -> (&[T], usize) {
    if items.len() > SHOWN + 1 {
        (&items[..SHOWN], items.len() - SHOWN)
    } else {
        (items, 0)
    }
}

/// The first [SHOWN] of `lines`, then a line counting the rest, worded by
/// `rest` from how many there are, such as `and 5 more; -F json lists them
/// all`, naming where they all are. A line counting one more line would
/// take that line's place, so all of them show then.
pub(crate) fn capped(
    lines: &[String],
    rest: impl FnOnce(usize) -> String,
) -> std::borrow::Cow<'_, [String]> {
    let (items, remaining) = shown_items(lines);
    if remaining == 0 {
        return std::borrow::Cow::Borrowed(lines);
    }
    let mut shown = items.to_vec();
    shown.push(rest(remaining));
    std::borrow::Cow::Owned(shown)
}

/// A warning (STYLE S5): its sentence, the detail lines that belong to it
/// and the hints that explain it, none with its prefix or indent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Warning {
    message: String,
    details: Vec<String>,
    /// Optional layout of the details for text output, before the display cap.
    text_details: Option<Vec<String>>,
    hints: Vec<String>,
    /// Whether text shows only the first [SHOWN] details.
    capped: bool,
}
impl Warning {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            details: Vec::new(),
            text_details: None,
            hints: Vec::new(),
            capped: false,
        }
    }
    #[cfg(test)]
    pub(crate) fn message(&self) -> &str {
        &self.message
    }
    /// The same warning of a part of the run, which `part` names.
    pub(crate) fn of(mut self, part: &str) -> Self {
        self.message = format!("{part}: {}", self.message);
        self
    }
    pub(crate) fn detail(&mut self, line: impl Into<String>) {
        self.details.push(line.into());
    }
    pub(crate) fn with_text_details(mut self, lines: Vec<String>) -> Self {
        self.text_details = Some(lines);
        self
    }
    pub(crate) fn details_for_hint(&self, hint: &str) -> Option<&[String]> {
        self.hints
            .iter()
            .any(|h| h == hint)
            .then_some(&self.details)
    }
    pub(crate) fn hints(mut self, hints: Vec<String>) -> Self {
        self.hints = hints;
        self
    }
    /// Text shows the first [SHOWN] details, then a line counting the rest
    /// and naming where they all are: the JSON report, which lists every
    /// one. For a warning whose details can run to hundreds of the same
    /// kind, in a command that takes -F json.
    pub(crate) fn capped(mut self) -> Self {
        self.capped = true;
        self
    }
    /// The `warning:` line, its details and its hints (STYLE S2). A line
    /// counting one more detail would take the place of that detail, so
    /// it shows instead.
    fn print(&self, err: &mut impl Write) -> io::Result<()> {
        let lines = self.text_details.as_deref().unwrap_or(&self.details);
        let details = match self.capped {
            true => capped(lines, |n| format!("and {n} more; -F json lists them all")),
            false => std::borrow::Cow::Borrowed(lines),
        };
        message(err, "warning", &self.message, &details, &self.hints)
    }
    /// Its entry in a report, which has no hints (section 5).
    fn json(&self) -> Json {
        Json::Object(vec![
            ("message", Json::string(&self.message)),
            (
                "details",
                Json::Array(self.details.iter().map(Json::string).collect()),
            ),
        ])
    }
}
impl From<crate::kinds::SourceNote> for Warning {
    fn from(note: crate::kinds::SourceNote) -> Self {
        Self {
            message: note.message,
            details: note.details,
            text_details: None,
            hints: note.hints,
            capped: false,
        }
    }
}
impl From<String> for Warning {
    fn from(message: String) -> Self {
        Self::new(message)
    }
}

/// Write what a command prints as it is (a diff, a value, a frame or a report):
/// its bytes, unless standard output is a terminal, where the characters a
/// text view escapes are JSON escapes and the run's last warning says so (R6,
/// choice 77).
pub(crate) fn display(
    out: &mut impl Write,
    text: impl AsRef<[u8]>,
    warnings: &Warnings,
) -> io::Result<()> {
    if !warnings.terminal {
        return out.write_all(text.as_ref());
    }
    let (shown, escaped) = text::displayed(&String::from_utf8_lossy(text.as_ref()));
    warnings.escaped.set(warnings.escaped.get() + escaped);
    out.write_all(shown.as_bytes())
}

/// Write a whole result to standard output with [display], to its last byte.
pub(crate) fn result(text: impl AsRef<[u8]>, warnings: &Warnings) -> io::Result<()> {
    let mut out = stdout();
    display(&mut out, text, warnings)?;
    out.flush()
}

/// The warnings of one run, in the order it prints them, made where the run
/// starts and passed to whatever may warn. A warning has one way out: added
/// here, it is printed as its line and is an entry of the JSON report, which
/// [`crate::json`] writes only with these (section 5, choice 76). Added, it
/// waits for [`Warnings::print`], so a report written before the line holds
/// it already (STYLE S2).
#[derive(Default)]
pub(crate) struct Warnings {
    run: Rc<Run>,
    quiet: bool,
    /// Whether standard output is a terminal.
    terminal: bool,
    /// The characters [display] escaped, until their warning is added.
    escaped: Cell<usize>,
    added: RefCell<Vec<Warning>>,
    printed: Cell<usize>,
    reported: Cell<bool>,
}
impl Warnings {
    /// With `quiet` (`-q`), a run prints no warning and no report (STYLE
    /// S11), so it takes none. `terminal` says whether standard output is one.
    pub(crate) fn new(quiet: bool, terminal: bool, run: Rc<Run>) -> Self {
        Self {
            run,
            quiet,
            terminal,
            ..Self::default()
        }
    }
    /// The run they are of.
    pub(crate) fn run(&self) -> &Run {
        &self.run
    }
    /// Takes a warning, which [`Warnings::print`] prints.
    pub(crate) fn add(&self, warning: impl Into<Warning>) {
        debug_assert!(
            !self.reported.get(),
            "a warning added after the report is written is not in it"
        );
        if !self.quiet {
            self.added.borrow_mut().push(warning.into());
        }
    }
    /// Show this warning ahead of pending warnings and keep it in the report
    /// in that order. The pending warnings still print at their usual point.
    pub(crate) fn show_first(&self, warning: Warning, out: &mut impl Write) -> io::Result<()> {
        if !self.quiet {
            debug_assert!(!self.reported.get());
            warning.print(out)?;
            let at = self.printed.get();
            self.added.borrow_mut().insert(at, warning);
            self.printed.set(at + 1);
        }
        Ok(())
    }
    /// All of them, for the run that made this one.
    pub(crate) fn into_added(self) -> Vec<Warning> {
        self.added.into_inner()
    }
    /// Takes a warning a command prints as it goes, on standard error at
    /// once.
    pub(crate) fn warn(&self, warning: impl Into<Warning>) {
        self.add(warning);
        let _ = self.print_added(&mut self.run.stderr());
    }
    /// Prints the warnings not printed yet, in order: the run has shown what
    /// it shows.
    pub(crate) fn print(&self, err: &mut impl Write) -> io::Result<()> {
        self.add_escaped();
        self.print_added(err)
    }
    fn add_escaped(&self) {
        let shown = match self.escaped.take() {
            0 => return,
            1 => "1 character is".to_owned(),
            n => format!("{n} characters are"),
        };
        self.add(format!(
            "{shown} shown escaped; redirect standard output for the exact bytes"
        ));
    }
    fn print_added(&self, err: &mut impl Write) -> io::Result<()> {
        for warning in &self.added.borrow()[self.printed.get()..] {
            self.printed.set(self.printed.get() + 1);
            warning.print(err)?;
        }
        Ok(())
    }
    /// The last member of the run's report (section 5), complete: nothing
    /// is added once it is taken.
    pub(crate) fn report(&self) -> Json {
        self.add_escaped();
        self.reported.set(true);
        Json::Array(self.added.borrow().iter().map(Warning::json).collect())
    }
}

/// The lines `warnings` print, for a test of what makes them.
#[cfg(test)]
pub(crate) fn lines(warnings: &[Warning]) -> Vec<String> {
    let mut text = Vec::new();
    for warning in warnings {
        warning.print(&mut text).unwrap();
    }
    let text = String::from_utf8(text).unwrap();
    text.lines().map(str::to_owned).collect()
}

/// The requested width, or the visible terminal width when stdout has one.
pub(crate) fn columns() -> usize {
    constrained_columns().unwrap_or(80)
}

pub(crate) fn constrained_columns() -> Option<usize> {
    std::env::var("COLUMNS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .or_else(|| {
            let process = Run::here().is_process();
            process.then(|| terminal_columns(io::stdout())).flatten()
        })
}

/// The width of the terminal that standard error is, or None if it is none.
pub(crate) fn error_columns() -> Option<usize> {
    let terminal = Run::here().is_process() && io::stderr().is_terminal();
    terminal.then(|| terminal_columns(io::stderr()).unwrap_or(80))
}

#[cfg(unix)]
fn terminal_columns(stream: impl std::os::fd::AsFd) -> Option<usize> {
    let size = rustix::termios::tcgetwinsize(stream).ok()?;
    (size.ws_col != 0).then_some(usize::from(size.ws_col))
}

#[cfg(windows)]
fn terminal_columns(stream: impl std::os::windows::io::AsRawHandle) -> Option<usize> {
    use windows_sys::Win32::System::Console::{
        CONSOLE_SCREEN_BUFFER_INFO, GetConsoleScreenBufferInfo,
    };

    let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
    // The stream owns the handle for this call and info receives the console state.
    if unsafe { GetConsoleScreenBufferInfo(stream.as_raw_handle(), &mut info) } == 0 {
        return None;
    }
    (i32::from(info.srWindow.Right) - i32::from(info.srWindow.Left) + 1)
        .try_into()
        .ok()
}

#[cfg(not(any(unix, windows)))]
fn terminal_columns<T>(_: T) -> Option<usize> {
    None
}

/// Only padding is bounded. A long key or value still appears in full.
pub(crate) fn measure(widths: &mut Vec<usize>, cells: &[String]) {
    if widths.len() < cells.len() {
        widths.resize(cells.len(), 0);
    }
    for (width, cell) in widths.iter_mut().zip(cells) {
        *width = (*width).max(cell.chars().take(80).count());
    }
}

pub(crate) fn widths<'a>(rows: impl IntoIterator<Item = &'a [String]>) -> Vec<usize> {
    let mut result = Vec::new();
    for row in rows {
        measure(&mut result, row);
    }
    result
}

pub(crate) fn row(cells: &[String], widths: &[usize]) -> String {
    row_with_gaps(cells, widths, &[])
}

pub(crate) fn row_with_gaps(cells: &[String], widths: &[usize], gaps: &[usize]) -> String {
    let mut line = String::new();
    for (i, cell) in cells.iter().enumerate() {
        line.push_str(cell);
        if i + 1 < cells.len() {
            let padding =
                widths[i].saturating_sub(cell.chars().count()) + gaps.get(i).copied().unwrap_or(3);
            line.extend(std::iter::repeat_n(' ', padding));
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(warnings: &Warnings) -> String {
        let mut out = Vec::new();
        crate::json::report(&mut out, vec![], warnings).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn each_warning_is_printed_once_and_reported_in_that_order() {
        let warnings = Warnings::default();
        let mut err = Vec::new();
        warnings.add("a".to_owned());
        warnings.print(&mut err).unwrap();
        let mut b = Warning::new("b \"x\"").hints(vec!["h".into()]);
        b.detail("one");
        b.detail("  further in");
        warnings.add(b);
        assert_eq!(
            report(&warnings),
            r#"{
  "formatVersion": 1,
  "warnings": [
    {
      "message": "a",
      "details": []
    },
    {
      "message": "b \"x\"",
      "details": ["one", "  further in"]
    }
  ]
}
"#
        );
        for _ in 0..2 {
            warnings.print(&mut err).unwrap();
        }
        assert_eq!(
            String::from_utf8(err).unwrap(),
            "warning: a\nwarning: b \"x\"\n  one\n    further in\nhint: h\n"
        );
    }

    /// What the run shows is one warning, after the others, however often it
    /// shows something and whatever warning it prints meanwhile.
    #[test]
    fn what_a_terminal_shows_escaped_is_one_warning() {
        let shown = |warnings: &Warnings, text: &str| {
            let mut out = Vec::new();
            display(&mut out, text, warnings).unwrap();
            String::from_utf8(out).unwrap()
        };
        let printed = |warnings: &Warnings| {
            let mut err = Vec::new();
            warnings.print(&mut err).unwrap();
            String::from_utf8(err).unwrap()
        };
        let warnings = Warnings::new(false, true, Rc::default());
        assert_eq!(shown(&warnings, "\u{202e}\u{9b}\n"), "\\u202e\\u009b\n");
        warnings.add("as it goes".to_owned());
        warnings.print_added(&mut Vec::new()).unwrap();
        assert_eq!(shown(&warnings, "\u{200b}"), "\\u200b");
        warnings.add("last".to_owned());
        assert_eq!(
            printed(&warnings),
            "warning: last\nwarning: 3 characters are shown escaped; redirect standard output for the exact bytes\n"
        );
        assert_eq!(printed(&warnings), "");
        let warnings = Warnings::new(false, true, Rc::default());
        shown(&warnings, "\u{200b}");
        let one = "1 character is shown escaped; redirect standard output for the exact bytes";
        assert!(report(&warnings).contains(one));
        assert_eq!(printed(&warnings), format!("warning: {one}\n"));
        // Nothing to escape, or no terminal, and nothing to say.
        let warnings = Warnings::new(false, true, Rc::default());
        shown(&warnings, "a\tb\r\n\u{200d}");
        assert_eq!(printed(&warnings), "");
        let warnings = Warnings::new(false, false, Rc::default());
        assert_eq!(shown(&warnings, "\u{202e}"), "\u{202e}");
        assert_eq!(printed(&warnings), "");
    }

    /// A capped warning shows its first details and counts the rest; its
    /// report lists every one.
    #[test]
    fn a_capped_warning_counts_what_text_leaves_out() {
        let warning = |n: usize| {
            let mut warning = Warning::new("many").capped();
            for i in 0..n {
                warning.detail(format!("d{i}"));
            }
            warning
        };
        // One more than shown is shown, not counted.
        assert_eq!(lines(&[warning(SHOWN + 1)]).len(), SHOWN + 2);
        let shown = lines(&[warning(SHOWN + 5)]);
        assert_eq!(shown.len(), SHOWN + 2);
        assert_eq!(shown[SHOWN], "  d9");
        assert_eq!(shown[SHOWN + 1], "  and 5 more; -F json lists them all");
        let warnings = Warnings::default();
        warnings.add(warning(SHOWN + 5));
        assert!(report(&warnings).contains("\"d14\""));
    }

    #[test]
    fn a_quiet_run_takes_no_warning() {
        let warnings = Warnings::new(true, false, Rc::default());
        warnings.add("a".to_owned());
        let mut err = Vec::new();
        warnings.print(&mut err).unwrap();
        assert!(err.is_empty());
        assert!(report(&warnings).ends_with("  \"warnings\": []\n}\n"));
    }
}
