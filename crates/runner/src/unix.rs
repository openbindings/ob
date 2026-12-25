//! The program leads a session of its own, and with it a process group that
//! what it starts joins, unless it takes another. So the group can be signalled
//! at once, and one that would ask at the terminal finds none instead of
//! waiting there.
//!
//! The group's ID is the program's process ID. The system can give that ID to
//! another process once the program is collected, so the program is collected
//! last, after the last signal. Until then no stranger can have the group's ID,
//! and only that is ever signalled, never a process by its own.
use crate::{Cause, Ended, Failure, Limits, NotStarted, Program, Tail};
use rustix::{
    fs::{Access, access},
    io::Errno,
    process::{self, Pid, Signal, WaitId, WaitIdOptions, WaitIdStatus},
};
use std::{
    env,
    ffi::{CString, OsString, c_char},
    fs, io,
    ops::ControlFlow,
    os::unix::{ffi::OsStringExt, process::CommandExt},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::unix::pipe::{Receiver, Sender},
    signal::unix::{Signal as Signals, SignalKind, signal},
    time::sleep,
};

/// How much of a pipe is read at once: what one holds.
const CHUNK: usize = 64 << 10;
/// The most that a pipe holds, unless the system is told otherwise. What comes
/// after this much once the program has ended is not the program's.
const PIPE: usize = 1 << 20;
/// How long a killed program is waited for. One that runs as another user, or
/// that the system holds in a call, may not end at all.
const KILLED: Duration = Duration::from_secs(1);
/// How often a program being stopped is looked at.
const LOOK: Duration = Duration::from_millis(5);
/// How often the group is killed at least, and on macOS how often in a row with
/// nobody left to kill. A process can start another while the signal goes round
/// there, and that one is missed.
const KILLS: usize = 5;
/// Whether a signal to a group can miss a process that another starts meanwhile,
/// and the answer tells whether anybody was there. Linux does one before the
/// other, so none is missed, and it counts the ended program until that is
/// collected, so the answer tells nothing.
const MISSES: bool = cfg!(target_vendor = "apple");
/// How long the end of the program goes unseen at most if this process was
/// started with its signal blocked.
const UNSEEN: Duration = Duration::from_millis(250);

/// macOS makes a pipe first and only then keeps other programs from
/// inheriting it, so one started in between would hold it open.
static STARTING: Mutex<()> = Mutex::new(());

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
    let mut running = Running::start(program, limits.stop).map_err(Failure::NotStarted)?;
    let mut stderr = Tail::default();
    let input = program.stdin.unwrap_or_default();
    match running.exchange(input, limits, take, &mut stderr).await {
        Ok(status) => Ok((status, stderr)),
        Err(cause) => Err(Failure::Started { cause, stderr }),
    }
}

/// A started program, stopped when this is dropped unless it was collected.
struct Running {
    child: Child,
    collected: bool,
    /// Tells when a child of this process may have ended.
    ended: Signals,
    stop: Duration,
    /// `None` if there is none, all of it is written, or the program stopped
    /// reading. Otherwise it stays open until the program is stopped: a closed
    /// input would tell it that what it had was all.
    stdin: Option<Sender>,
    /// `None` once it has ended, as is `stderr`.
    stdout: Option<Receiver>,
    stderr: Option<Receiver>,
}

impl Running {
    fn start(program: &Program<'_>, stop: Duration) -> Result<Self, NotStarted> {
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
        access(program.folder, Access::EXEC_OK).map_err(|why| NotStarted::Folder(why.into()))?;
        // What can fail is done first, so that a failure means nothing ran.
        // Listening also ends an inherited wish to ignore the end of children,
        // under which the system would collect them itself.
        let ended = signal(SignalKind::child()).map_err(NotStarted::Setup)?;
        // Held until the command, which holds the program's ends of the pipes,
        // is dropped below.
        let _starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
        let mut command = Command::new(program.file);
        command.current_dir(program.folder);
        let image = Image::new(program).map_err(NotStarted::File)?;
        // SAFETY: between fork and exec this makes two system calls. It takes
        // no lock and allocates nothing.
        unsafe {
            command.pre_exec(move || {
                process::setsid()?;
                Err(image.start())
            })
        };

        let (stdin, stdout, stderr) =
            connect(&mut command, program.stdin.is_some()).map_err(NotStarted::Setup)?;
        Ok(Self {
            child: command.spawn().map_err(|why| match why.raw_os_error() {
                Some(libc::ENOEXEC) => NotStarted::NotAProgram,
                _ => NotStarted::File(why),
            })?,
            collected: false,
            ended,
            stop,
            stdin,
            stdout: Some(stdout),
            stderr: Some(stderr),
        })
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
        while !ended || self.stdout.is_some() || self.stderr.is_some() {
            if input.is_empty() {
                self.stdin = None;
            }
            // In this order nothing keeps the rest waiting for good. Standard
            // output can go on without end, so after each piece of it one of
            // the others has a turn. So can standard error, and it comes last.
            tokio::select! { biased;
                read = read(&mut self.stdout, &mut out), if !others => {
                    match read.map_err(Cause::Lost)? {
                        0 => self.stdout = None,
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
                () = end(&self.child, &mut self.ended), if !ended => {
                    ended = true;
                    linger.set(sleep(limits.linger));
                }
                () = &mut linger, if ended => break,
                wrote = write(&mut self.stdin, input) => match wrote {
                    Ok(n) => input = &input[n..],
                    // The program needed no more of it.
                    Err(e) if e.kind() == io::ErrorKind::BrokenPipe => input = &[],
                    Err(e) => return Err(Cause::Lost(e)),
                },
                read = read(&mut self.stderr, &mut err) => match read.map_err(Cause::Lost)? {
                    0 => self.stderr = None,
                    n => stderr.keep(&err[..n], limits.stderr),
                },
                // None of them had anything to do.
                () = std::future::ready(()), if others => others = false,
            }
        }
        let held = self.stdout.is_some();
        if held {
            self.stop();
        }
        let status = self.child.wait().map_err(Cause::Lost)?;
        self.collected = true;
        if held {
            return Err(Cause::OutputHeld(status));
        }
        Ok(status)
    }

    /// Ask everything in the group to end and, after a while, kill what is
    /// left. This blocks the thread, as a dropped call can await nothing.
    fn stop(&mut self) {
        self.signal_until_quiet(Signal::TERM, self.stop, 1);
        self.signal_until_quiet(Signal::KILL, KILLED, KILLS);
    }

    /// Send the signal `times` times at least and, if that is more than once,
    /// until all is quiet or the limit passes: the outputs are closed, and the
    /// whole group has ended. Where a signal can miss one, all is quiet when it
    /// found nobody that many times in a row.
    fn signal_until_quiet(&mut self, signal: Signal, limit: Duration, times: usize) {
        let limit = Instant::now() + limit;
        let mut scrap = vec![0; CHUNK];
        let mut sent = 0;
        loop {
            // Something else in this process collected the program, so its ID
            // can be another's by now.
            if matches!(look(&self.child), Err(Errno::CHILD)) {
                return;
            }
            if sent == 0 || times > 1 {
                // An error means that nothing is left to signal, or nothing
                // this user may signal.
                let found = process::kill_process_group(pid(&self.child), signal).is_ok();
                let again = MISSES && found && times > 1;
                sent = if again { 0 } else { sent + 1 };
            }
            // Both are read, so that a program held by a full pipe goes on.
            let closed =
                closed(&mut self.stdout, &mut scrap) & closed(&mut self.stderr, &mut scrap);
            let ended = sent >= times && closed && has_ended(&self.child);
            let quiet = ended && !inhabited(Path::new("/proc"), pid(&self.child));
            if quiet || Instant::now() >= limit {
                return;
            }
            thread::sleep(LOOK);
        }
    }
}

/// The program as the system takes it. The standard library would hand a file
/// that the system cannot start to `/bin/sh`, so this starts it instead.
struct Image {
    file: CString,
    /// Each ends with a null, as the system wants, and points into `texts`.
    words: Vec<*const c_char>,
    variables: Vec<*const c_char>,
    _texts: Vec<CString>,
}
// SAFETY: the pointers are to texts that this owns and never changes.
unsafe impl Send for Image {}
unsafe impl Sync for Image {}
impl Image {
    fn new(program: &Program<'_>) -> io::Result<Self> {
        let file = CString::new(program.file.as_os_str().as_encoded_bytes())?;
        let mut texts = vec![file.clone()];
        for word in program.words {
            texts.push(CString::new(&**word)?);
        }
        let words = texts.len();
        let variable = |(name, value): (OsString, OsString)| {
            CString::new([name.into_vec(), value.into_vec()].join(&b'='))
        };
        let given: Vec<(OsString, OsString)> = match program.environment {
            None => env::vars_os().collect(),
            Some(given) => (given.iter())
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
        };
        let marked = |name: &OsString| program.mark.is_some_and(|(mark, _)| name == mark);
        for one in given.into_iter().filter(|(name, _)| !marked(name)) {
            texts.push(variable(one)?);
        }
        if let Some((name, value)) = program.mark {
            texts.push(variable((name.into(), value.into()))?);
        }
        let list = |texts: &[CString]| {
            let texts = texts.iter().map(|text| text.as_ptr());
            texts.chain([std::ptr::null()]).collect()
        };
        Ok(Self {
            file,
            words: list(&texts[..words]),
            variables: list(&texts[words..]),
            _texts: texts,
        })
    }

    /// Become the program, or say why not. Takes no lock and allocates nothing.
    fn start(&self) -> io::Error {
        // SAFETY: each pointer is to a text that ends with a zero byte, and
        // each list ends with a null.
        unsafe {
            libc::execve(
                self.file.as_ptr(),
                self.words.as_ptr(),
                self.variables.as_ptr(),
            )
        };
        io::Error::last_os_error()
    }
}

/// A pipe for each of the program's standard streams, but the null device for
/// an input it is not given.
fn connect(command: &mut Command, given: bool) -> io::Result<(Option<Sender>, Receiver, Receiver)> {
    let stdin = if given {
        let (theirs, stdin) = io::pipe()?;
        command.stdin(theirs);
        Some(Sender::from_owned_fd(stdin.into())?)
    } else {
        command.stdin(Stdio::null());
        None
    };
    let (stdout, theirs) = io::pipe()?;
    command.stdout(theirs);
    let (stderr, theirs) = io::pipe()?;
    command.stderr(theirs);
    Ok((
        stdin,
        Receiver::from_owned_fd(stdout.into())?,
        Receiver::from_owned_fd(stderr.into())?,
    ))
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.collected {
            self.stop();
            // Not a wait: a program that could not be killed is left to the
            // system, which collects it once ob has ended.
            let _ = self.child.try_wait();
        }
    }
}

impl Tail {
    fn keep(&mut self, more: &[u8], limit: usize) {
        self.bytes.extend_from_slice(more);
        let over = self.bytes.len().saturating_sub(limit);
        self.bytes.drain(..over);
        self.omitted += over as u64;
    }
}

fn pid(child: &Child) -> Pid {
    Pid::from_child(child)
}

/// How the program ended, if it has. It is not collected by this.
fn look(child: &Child) -> Result<Option<WaitIdStatus>, Errno> {
    let look = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    let status = process::waitid(WaitId::Pid(pid(child)), look)?;
    // macOS also reports a program that is only paused, which goes on later.
    Ok(status.filter(|status| status.exited() || status.killed() || status.dumped()))
}

fn has_ended(child: &Child) -> bool {
    !matches!(look(child), Ok(None))
}

/// Whether somebody in the group of a program that has ended still runs. It is
/// also no if that cannot be told.
fn inhabited(processes: &Path, group: Pid) -> bool {
    if MISSES {
        return process::test_kill_process_group(group).is_ok();
    }
    listed(processes, group)
}

/// The same from Linux's list of processes, where a signal finds the ended
/// program too.
fn listed(processes: &Path, group: Pid) -> bool {
    let runs = |process: fs::DirEntry| {
        let stat = fs::read(process.path().join("stat")).ok()?;
        // `1 (name) S 0 1 ...`: state, parent, group. A name can hold anything.
        let name = stat.iter().rposition(|&byte| byte == b')')?;
        let stat = str::from_utf8(&stat[name + 1..]).ok()?;
        let mut fields = stat.split_ascii_whitespace();
        let ended = matches!(fields.next()?, "Z" | "X" | "x");
        Some(!ended && fields.nth(1)?.parse() == Ok(group.as_raw_nonzero().get()))
    };
    let listed =
        |process: &fs::DirEntry| process.file_name().as_encoded_bytes()[0].is_ascii_digit();
    fs::read_dir(processes)
        .is_ok_and(|all| (all.flatten().filter(listed)).any(|process| runs(process) == Some(true)))
}

async fn end(child: &Child, ended: &mut Signals) {
    while !has_ended(child) {
        tokio::select! {
            _ = ended.recv() => {}
            () = sleep(UNSEEN) => {}
        }
    }
}

/// Read some of an open pipe. A closed one never gives more.
async fn read(pipe: &mut Option<Receiver>, into: &mut [u8]) -> io::Result<usize> {
    match pipe {
        Some(pipe) => pipe.read(into).await,
        None => std::future::pending().await,
    }
}

async fn write(pipe: &mut Option<Sender>, from: &[u8]) -> io::Result<usize> {
    match pipe {
        Some(pipe) => pipe.write(from).await,
        None => std::future::pending().await,
    }
}

/// Whether the pipe has ended, after dropping some of what it held.
fn closed(pipe: &mut Option<Receiver>, scrap: &mut [u8]) -> bool {
    if let Some(open) = pipe
        && rustix::io::read(open, scrap) == Ok(0)
    {
        *pipe = None;
    }
    pipe.is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// What Linux lists. The list is made up, so that this runs everywhere.
    #[test]
    fn a_listed_group_is_inhabited_while_somebody_in_it_runs() {
        let folder = tempfile::tempdir().unwrap();
        let group = Pid::from_raw(70).unwrap();
        let stat = |id: &str, stat: &[u8]| {
            let process = folder.path().join(id);
            std::fs::create_dir_all(&process).unwrap();
            std::fs::write(process.join("stat"), stat).unwrap();
        };
        assert!(!listed(&folder.path().join("missing"), group));
        assert!(!listed(folder.path(), group));
        // The ended program, others, and what looks like one of the group.
        stat("70", b"70 (sh) Z 1 70 70 0 -1");
        stat("71", b"71 (S 1 70) S 1 71 71 0 -1");
        stat("72", b"72 (a) S 70 7 70 0 -1");
        stat("73", b"73 (gone) X 1 70 70 0 -1");
        stat("self", b"74 (self) S 1 70 70 0 -1");
        stat("75", b"");
        std::fs::create_dir(folder.path().join("76")).unwrap();
        assert!(!listed(folder.path(), group));
        stat("77", b"77 (a) \xff) Z 9) D 1 70 70 0 -1");
        assert!(listed(folder.path(), group));
    }

    /// The lock keeps one start from inheriting a pipe of another.
    #[test]
    fn a_start_waits_for_the_one_before_it() {
        let folder = tempfile::tempdir().unwrap();
        let ran = folder.path().join("ran");
        let starting = STARTING.lock().unwrap();
        thread::scope(|scope| {
            let call = scope.spawn(|| {
                let program = Program {
                    file: Path::new("/usr/bin/touch"),
                    words: &["ran".to_owned()],
                    stdin: None,
                    folder: folder.path(),
                    environment: None,
                    mark: None,
                };
                let mut runtime = tokio::runtime::Builder::new_current_thread();
                let runtime = runtime.enable_all().build().unwrap();
                runtime.block_on(run(&program, &Limits::default())).unwrap()
            });
            thread::sleep(Duration::from_millis(400));
            let early = ran.exists();
            drop(starting);
            assert!(call.join().unwrap().status.success());
            assert!(!early && ran.exists());
        });
    }

    /// Nobody is waited for where nobody is left. Each signal has much time here,
    /// so that one which needs all of it is told apart on a slow computer too.
    #[tokio::test(flavor = "current_thread")]
    async fn a_program_alone_that_ends_when_asked_holds_up_nobody() {
        let much = Duration::from_secs(20);
        let folder = tempfile::tempdir().unwrap();
        let program = Program {
            file: Path::new("/bin/sleep"),
            words: &["300".to_owned()],
            stdin: None,
            folder: folder.path(),
            environment: None,
            mark: None,
        };
        for (signal, times) in [(Signal::TERM, 1), (Signal::KILL, KILLS)] {
            let mut running = Running::start(&program, Limits::default().stop).unwrap();
            let begun = Instant::now();
            running.signal_until_quiet(signal, much, times);
            let took = begun.elapsed();
            assert!(has_ended(&running.child), "{signal:?}");
            assert!(took < much / 2, "{signal:?}: {took:?}");
        }
    }

    /// The system may have given the program's number to another by then.
    #[tokio::test(flavor = "current_thread")]
    async fn a_program_that_something_else_collected_is_not_signalled() {
        let folder = tempfile::tempdir().unwrap();
        let script = "(exec sleep 20 >/dev/null 2>&1) & echo $! > left";
        let program = Program {
            file: Path::new("/bin/sh"),
            words: &["-c".into(), script.into()],
            stdin: None,
            folder: folder.path(),
            environment: None,
            mark: None,
        };
        let running = Running::start(&program, Limits::default().stop).unwrap();
        process::waitpid(Some(pid(&running.child)), process::WaitOptions::empty()).unwrap();
        drop(running);
        let left = std::fs::read_to_string(folder.path().join("left")).unwrap();
        let left = Pid::from_raw(left.trim().parse().unwrap()).unwrap();
        // One that was signalled may take a moment to go.
        thread::sleep(Duration::from_millis(200));
        process::kill_process(left, Signal::KILL).expect("its group was left alone");
    }
}
