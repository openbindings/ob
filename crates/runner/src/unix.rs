//! The program leads a session of its own, and with it a process group that
//! what it starts joins, unless it takes another. So the group can be signalled
//! at once, and one that would ask at the terminal finds none instead of
//! waiting there.
//!
//! The group's ID is the program's process ID. The system can give that ID to
//! another process once the program is collected, so the program is collected
//! last, after the last signal. Until then no stranger can have the group's ID,
//! and only that is ever signalled, never a process by its own.
use crate::{
    Hurry, NotStarted, Program,
    exchange::{CHUNK, Pipes},
};
use rustix::{
    fs::{Access, access},
    io::Errno,
    process::{self, Pid, Signal, WaitId, WaitIdOptions, WaitIdStatus},
};
#[cfg(target_vendor = "apple")]
use std::collections::HashMap;
use std::{
    env,
    ffi::{CString, OsString, c_char},
    fs,
    io::{self, PipeReader, PipeWriter},
    os::unix::{ffi::OsStringExt, process::CommandExt},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncReadExt,
    net::unix::pipe::{Receiver, Sender},
    signal::unix::{Signal as Signals, SignalKind, signal},
    time::sleep,
};

/// How long a killed program is waited for. One that runs as another user, or
/// that the system holds in a call, may not end at all.
const KILLED: Duration = Duration::from_secs(1);
/// How often a program being stopped is looked at.
const LOOK: Duration = Duration::from_millis(5);
/// How often the group is killed at least. On macOS that holds where the system
/// does not list its processes, and then for kills in a row that found nobody.
const KILLS: usize = 5;
/// How long a group on macOS is killed whose processes go on starting others.
#[cfg(target_vendor = "apple")]
const CHASED: Duration = Duration::from_secs(5);
/// How long the end of the program goes unseen at most if this process was
/// started with its signal blocked.
const UNSEEN: Duration = Duration::from_millis(250);

/// macOS makes a pipe first and only then keeps other programs from
/// inheriting it, so one started in between would hold it open.
static STARTING: Mutex<()> = Mutex::new(());

pub type Reader = Receiver;

pub(crate) fn spawn_failure(why: io::Error, guarded: bool) -> NotStarted {
    match why.raw_os_error() {
        Some(libc::ENOEXEC) => NotStarted::NotAProgram,
        Some(libc::ENOLCK) if guarded => NotStarted::Setup(io::Error::other(
            "could not register the program's nesting before starting it",
        )),
        _ => NotStarted::File(why),
    }
}
pub type Writer = Sender;
/// This process's end of a pipe that the program writes to, for a thread that waits.
pub type Output = PipeReader;

/// A started program.
pub struct Process {
    child: Child,
    _hold: Option<crate::session::Hold>,
    /// Tells when a child of this process may have ended.
    ended: Signals,
}

impl Process {
    pub fn start(program: &Program<'_>) -> Result<(Self, Pipes), NotStarted> {
        Self::begin(program, &[], program.stdin.is_some(), |ends| {
            let stdin = ends.stdin.map(|end| Sender::from_owned_fd(end.into()));
            Ok(Pipes {
                stdin: stdin.transpose()?,
                stdout: Some(Receiver::from_owned_fd(ends.stdout.into())?),
                stderr: Some(Receiver::from_owned_fd(ends.stderr.into())?),
            })
        })
    }

    /// The same for a program that is talked to. `messages` takes its standard error
    /// before it runs.
    pub fn talk(
        program: &Program<'_>,
        added: &[(String, String)],
        messages: impl FnOnce(Output) -> io::Result<()>,
    ) -> Result<(Self, (PipeWriter, Output)), NotStarted> {
        Self::begin(program, added, true, |ends| {
            messages(ends.stderr)?;
            let stdin = ends.stdin.ok_or(io::ErrorKind::NotConnected)?;
            Ok((stdin, ends.stdout))
        })
    }

    /// `given` says whether it gets an input, and `take` makes of this process's ends
    /// of the pipes what is wanted of them.
    fn begin<T>(
        program: &Program<'_>,
        added: &[(String, String)],
        given: bool,
        take: impl FnOnce(Ends) -> io::Result<T>,
    ) -> Result<(Self, T), NotStarted> {
        access(program.folder, Access::EXEC_OK).map_err(|why| NotStarted::Folder(why.into()))?;
        // What can fail is done first, so that a failure means nothing ran.
        // Listening also ends an inherited wish to ignore the end of children,
        // under which the system would collect them itself.
        let ended = signal(SignalKind::child()).map_err(NotStarted::Setup)?;
        let (mut hold, mut link) = match program.nesting {
            None => (None, None),
            Some(depth) => {
                let (hold, link) = crate::session::Hold::new(depth).map_err(NotStarted::Setup)?;
                (Some(hold), Some(link))
            }
        };
        // Held until the command, which holds the program's ends of the pipes,
        // is dropped below.
        let _starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
        let mut command = Command::new(program.file);
        command.current_dir(program.folder);
        let image = Image::new(program, added).map_err(NotStarted::File)?;
        // SAFETY: allocation and file preparation precede fork. The child
        // only starts the session, links the record and calls execve.
        unsafe {
            command.pre_exec(move || {
                process::setsid()?;
                if let Some(link) = &mut link {
                    link.before_exec()?;
                }
                let error = image.start();
                if let Some(link) = &link {
                    link.failed();
                }
                Err(error)
            })
        };
        let ends = connect(&mut command, given).and_then(take);
        let ends = ends.map_err(NotStarted::Setup)?;
        let child = command
            .spawn()
            .map_err(|why| spawn_failure(why, hold.is_some()))?;
        if let Some(h) = &mut hold {
            h.record(child.id());
        }
        Ok((
            Self {
                child,
                ended,
                _hold: hold,
            },
            ends,
        ))
    }

    /// Waits until the program has ended.
    pub async fn ended(&mut self) {
        while !has_ended(&self.child) {
            tokio::select! {
                _ = self.ended.recv() => {}
                () = sleep(UNSEEN) => {}
            }
        }
    }

    /// Whether the program has ended and nobody is left in its group.
    pub fn is_over(&self) -> bool {
        has_ended(&self.child) && !inhabited(Path::new("/proc"), pid(&self.child))
    }

    /// Collects a program that has ended. What it left behind goes on.
    pub fn collect(&mut self) -> io::Result<ExitStatus> {
        self.child.wait()
    }

    /// Ask everything in the group to end and, after a while, kill what is
    /// left. `hurry` ends that while. This blocks the thread, as a dropped call can
    /// await nothing. It is false if some of the group may still run.
    pub fn stop(&mut self, limit: Duration, hurry: &Hurry, pipes: &mut Pipes) -> bool {
        self.signal_until_quiet(pipes, Signal::TERM, limit, hurry, 1);
        let gone = self.kill(pipes, KILLED);
        // Not a wait: a program that could not be killed is left to the system,
        // which collects it once ob has ended.
        let _ = self.child.try_wait();
        gone
    }

    /// End the program and collect it behind this one's back.
    #[cfg(test)]
    pub fn lose(&self) {
        process::kill_process(pid(&self.child), Signal::KILL).unwrap();
        process::waitpid(Some(pid(&self.child)), process::WaitOptions::empty()).unwrap();
    }

    /// Linux starts no process while a signal goes round its group, so none is
    /// missed.
    #[cfg(not(target_vendor = "apple"))]
    fn kill(&mut self, pipes: &mut Pipes, limit: Duration) -> bool {
        self.signal_until_quiet(pipes, Signal::KILL, limit, &Hurry::default(), KILLS)
    }

    /// On macOS a process can start another while the signal goes round, and
    /// that one is missed. So the group is killed until a list of it names nobody
    /// but processes that were seen dead before the list was made. The system
    /// makes the list at one instant, and one that is being started has a parent
    /// that is still in it, so then nobody is left who could start another.
    ///
    /// It gives up on what is still there so long after its first kill, and then
    /// this is false.
    #[cfg(target_vendor = "apple")]
    fn kill(&mut self, pipes: &mut Pipes, limit: Duration) -> bool {
        self.kill_listed(pipes, limit, members)
    }

    /// The same with the list that `members` gives.
    #[cfg(target_vendor = "apple")]
    fn kill_listed(
        &mut self,
        pipes: &mut Pipes,
        limit: Duration,
        members: fn(Pid) -> Option<Vec<libc::pid_t>>,
    ) -> bool {
        let group = pid(&self.child);
        let begun = Instant::now();
        let mut scrap = vec![0; CHUNK];
        // When each was first listed, or nothing once it was seen dead.
        let mut listed = HashMap::new();
        let mut unfound = 0;
        // Something else in this process may collect the program, so that its ID
        // can be another's.
        while !matches!(look(&self.child), Err(Errno::CHILD)) {
            let found = process::kill_process_group(group, Signal::KILL).is_ok();
            // Both are read, so that a program held by a full pipe goes on.
            closed(&mut pipes.stdout, &mut scrap);
            closed(&mut pipes.stderr, &mut scrap);
            let now = Instant::now();
            let before = listed.len();
            let (mut left, mut hopeful, mut fresh) = (false, false, found);
            if let Some(members) = members(group) {
                for process in members {
                    let since = listed.entry(process).or_insert(Some(now));
                    if let Some(first) = *since {
                        left = true;
                        hopeful |= now - first < limit;
                        *since = lives(process).then_some(first);
                    }
                }
                fresh = listed.len() > before;
            } else {
                // Only the signal's answer tells whether anybody was there.
                unfound = if found { 0 } else { unfound + 1 };
                left = unfound < KILLS;
                hopeful = true;
            }
            // A program that ends is described no more shortly before it can be
            // collected.
            if !left && has_ended(&self.child) {
                return true;
            }
            if left && !hopeful || now - begun >= CHASED {
                return false;
            }
            // One that was there before has the signal and starts no other.
            if !fresh {
                thread::sleep(LOOK);
            }
        }
        false
    }

    /// Send the signal `times` times at least and, if that is more than once,
    /// until all is quiet, the limit passes or `hurry` comes: the outputs are closed,
    /// and the whole group has ended. The last alone decides what this returns.
    fn signal_until_quiet(
        &mut self,
        pipes: &mut Pipes,
        signal: Signal,
        limit: Duration,
        hurry: &Hurry,
        times: usize,
    ) -> bool {
        let limit = Instant::now() + limit;
        let mut scrap = vec![0; CHUNK];
        let mut sent = 0;
        loop {
            // Something else in this process collected the program, so its ID
            // can be another's by now.
            if matches!(look(&self.child), Err(Errno::CHILD)) {
                return false;
            }
            if sent == 0 || times > 1 {
                // An error means that nothing is left to signal, or nothing
                // this user may signal.
                let _ = process::kill_process_group(pid(&self.child), signal);
                sent += 1;
            }
            // Both are read, so that a program held by a full pipe goes on.
            let closed =
                closed(&mut pipes.stdout, &mut scrap) & closed(&mut pipes.stderr, &mut scrap);
            let late = Instant::now() >= limit || hurry.is_on();
            if late || sent >= times && closed {
                let gone = self.is_over();
                if gone || late {
                    return gone;
                }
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
    fn new(program: &Program<'_>, added: &[(String, String)]) -> io::Result<Self> {
        let file = CString::new(program.file.as_os_str().as_encoded_bytes())?;
        let mut texts = vec![file.clone()];
        for word in program.words {
            texts.push(CString::new(&**word)?);
        }
        let words = texts.len();
        let variable = |(name, value): (OsString, OsString)| {
            CString::new([name.into_vec(), value.into_vec()].join(&b'='))
        };
        let system = |(name, value): &(String, String)| -> (OsString, OsString) {
            (name.into(), value.into())
        };
        let mut given: Vec<(OsString, OsString)> = match program.environment {
            None => env::vars_os().collect(),
            Some(given) => given.iter().map(system).collect(),
        };
        given.retain(|(name, _)| !added.iter().any(|(new, _)| name == new.as_str()));
        given.extend(added.iter().map(system));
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
fn connect(command: &mut Command, given: bool) -> io::Result<Ends> {
    let stdin = if given {
        let (theirs, stdin) = io::pipe()?;
        command.stdin(theirs);
        Some(stdin)
    } else {
        command.stdin(Stdio::null());
        None
    };
    let (stdout, theirs) = io::pipe()?;
    command.stdout(theirs);
    let (stderr, theirs) = io::pipe()?;
    command.stderr(theirs);
    Ok(Ends {
        stdin,
        stdout,
        stderr,
    })
}

/// This process's ends of the pipes, as the system gives them.
struct Ends {
    stdin: Option<PipeWriter>,
    stdout: PipeReader,
    stderr: PipeReader,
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
    if cfg!(target_vendor = "apple") {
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

/// The processes in the group of a program that is not collected yet, as macOS
/// lists them at one instant. Ended ones are among them until they are collected,
/// the program too, so a list without it is none. A sandbox can forbid the list.
#[cfg(target_vendor = "apple")]
fn members(group: Pid) -> Option<Vec<libc::pid_t>> {
    /// `PROC_PGRP_ONLY` in macOS's `sys/proc_info.h`.
    const OF_GROUP: u32 = 2;
    const EACH: usize = size_of::<libc::pid_t>();
    let group = group.as_raw_nonzero().get();
    let mut all: Vec<libc::pid_t> = vec![0; 1024];
    loop {
        let size = libc::c_int::try_from(all.len() * EACH).ok()?;
        // SAFETY: the system writes at most `size` bytes, which is what `all` has.
        let written = unsafe {
            libc::proc_listpids(
                OF_GROUP,
                group.cast_unsigned(),
                all.as_mut_ptr().cast(),
                size,
            )
        };
        let count = usize::try_from(written).ok()? / EACH;
        if count < all.len() {
            all.truncate(count);
            return all.contains(&group).then_some(all);
        }
        all.resize(all.len() * 2, 0);
    }
}

/// Whether a listed process has not ended. macOS describes none that has. One
/// that it does not let this process see counts as living.
#[cfg(target_vendor = "apple")]
fn lives(process: libc::pid_t) -> bool {
    /// `PROC_PIDT_SHORTBSDINFO` in macOS's `sys/proc_info.h`, and room for it.
    const SHORT: libc::c_int = 13;
    let mut into = [0_u8; 256];
    // SAFETY: the system writes at most as many bytes as `into` has.
    let written = unsafe { libc::proc_pidinfo(process, SHORT, 0, into.as_mut_ptr().cast(), 256) };
    written > 0 || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// Read some of an open pipe. Nothing read means that it has ended.
pub async fn read(pipe: &mut Reader, into: &mut [u8]) -> io::Result<usize> {
    pipe.read(into).await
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
    use crate::{Limits, run};
    use std::path::Path;
    #[cfg(target_vendor = "apple")]
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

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
                    nesting: None,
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
            nesting: None,
            mark: None,
        };
        let hurry = Hurry::default();
        for ask in [true, false] {
            let (mut running, mut pipes) = Process::start(&program).unwrap();
            let begun = Instant::now();
            let gone = match ask {
                true => running.signal_until_quiet(&mut pipes, Signal::TERM, much, &hurry, 1),
                false => running.kill(&mut pipes, much),
            };
            let took = begun.elapsed();
            assert!(gone, "asked: {ask}");
            assert!(has_ended(&running.child), "asked: {ask}");
            assert!(took < much / 2, "asked: {ask}: {took:?}");
        }
    }

    /// So that nobody hears that all has ended while it may not have.
    #[tokio::test(flavor = "current_thread")]
    async fn a_kill_that_has_no_time_left_says_that_somebody_may_still_run() {
        let folder = tempfile::tempdir().unwrap();
        // It hears the request to end and does not end for it.
        let script = "trap : TERM; echo > ready; while :; do sleep 0.05; done";
        let program = Program {
            file: Path::new("/bin/sh"),
            words: &["-c".into(), script.into()],
            stdin: None,
            folder: folder.path(),
            environment: None,
            nesting: None,
            mark: None,
        };
        let (mut running, mut pipes) = Process::start(&program).unwrap();
        while !folder.path().join("ready").exists() {
            thread::sleep(LOOK);
        }
        let hurry = Hurry::default();
        assert!(!running.signal_until_quiet(&mut pipes, Signal::TERM, LOOK, &hurry, 1));
        // On Linux a kill is this with another signal. The program does not end for
        // this one, so somebody is left for certain.
        assert!(!running.signal_until_quiet(
            &mut pipes,
            Signal::TERM,
            Duration::ZERO,
            &hurry,
            KILLS
        ));
        // A kill can end the program before it looks, and then says so in truth.
        let gone = running.kill(&mut pipes, Duration::ZERO);
        assert!(!gone || has_ended(&running.child));
        assert!(running.kill(&mut pipes, Duration::from_secs(20)));
    }

    /// A sandbox can hide the list. Then only the signal's answers decide, and the
    /// group counts as gone once so many in a row found nobody. The first one here
    /// finds the program.
    #[cfg(target_vendor = "apple")]
    #[tokio::test(flavor = "current_thread")]
    async fn a_hidden_list_leaves_the_answers_of_the_signal() {
        static ROUNDS: AtomicUsize = AtomicUsize::new(0);
        let hidden = |_| {
            ROUNDS.fetch_add(1, Relaxed);
            None
        };
        let program = Program {
            file: Path::new("/bin/sleep"),
            words: &["20".into()],
            stdin: None,
            folder: Path::new("/"),
            environment: None,
            nesting: None,
            mark: None,
        };
        let (mut running, mut pipes) = Process::start(&program).unwrap();
        // One is enough, unless this computer takes seconds to end a program.
        assert!((0..12).any(|_| running.kill_listed(&mut pipes, KILLED, hidden)));
        assert!(ROUNDS.load(Relaxed) > KILLS);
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
            nesting: None,
            mark: None,
        };
        let (mut running, mut pipes) = Process::start(&program).unwrap();
        process::waitpid(Some(pid(&running.child)), process::WaitOptions::empty()).unwrap();
        assert!(!running.stop(Limits::default().stop, &Hurry::default(), &mut pipes));
        let left = std::fs::read_to_string(folder.path().join("left")).unwrap();
        let left = Pid::from_raw(left.trim().parse().unwrap()).unwrap();
        // One that was signalled may take a moment to go.
        thread::sleep(Duration::from_millis(200));
        process::kill_process(left, Signal::KILL).expect("its group was left alone");
    }
}
