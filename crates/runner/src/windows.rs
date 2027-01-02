//! The program is in a job object from its first moment, and so is everything it
//! starts. The job lets nothing out, and it ends whatever is in it once its last
//! handle is closed. Only this process has one, so that holds however this
//! process ends. A job inside another one, as some terminals and build machines
//! have, is the same. Only if that one limits what is done with windows does the
//! system refuse, and then nothing starts.
//!
//! The program has a console of its own without a window. So nothing that it
//! starts opens one, and it can neither read what is typed at the terminal of ob
//! nor write there. One that asks at its console waits for an answer that nobody
//! can give, until the call is stopped.
use crate::{Hurry, NotStarted, Program, exchange::Pipes, find::is_shell_script, line::line};
use std::{
    env,
    ffi::{OsStr, OsString, c_void},
    fs::File,
    hash::{BuildHasher, Hasher, RandomState},
    io::{self, PipeReader, PipeWriter},
    marker::PhantomData,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::ExitStatusExt,
    },
    path::{self, Path},
    pin::pin,
    process::{self, Command, ExitStatus},
    ptr,
    sync::{Arc, mpsc},
    task::{Context, Poll, Waker},
    thread,
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncReadExt,
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
    sync::oneshot,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_BAD_EXE_FORMAT, ERROR_DIRECTORY, ERROR_EXE_MACHINE_TYPE_MISMATCH,
        ERROR_EXE_MARKED_INVALID, ERROR_FILE_INVALID, ERROR_INVALID_EXE_SIGNATURE, HANDLE,
        HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0,
    },
    Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_TRAVERSE, SYNCHRONIZE},
    System::{
        JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
        },
        Pipes::PeekNamedPipe,
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
            INFINITE, InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION, ResumeThread,
            STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};

/// How long a killed program is waited for. One that the system holds in a call
/// may not end at once.
const KILLED: Duration = Duration::from_secs(1);
/// How often a program being stopped is looked at.
const LOOK: Duration = Duration::from_millis(5);
/// What the line that a program gets may hold, with the zero at its end.
const LINE: usize = 32_767;
/// What the path of a program or its folder may hold, with the zero at its end,
/// where Windows was not told to take longer ones.
const PATH: usize = 260;

pub type Writer = NamedPipeServer;

/// A started program.
pub struct Process {
    program: Arc<OwnedHandle>,
    job: Job,
    _nesting: Option<OwnedHandle>,
    /// Tells when the program has ended.
    ended: oneshot::Receiver<()>,
}

impl Process {
    pub fn start(program: &Program<'_>) -> Result<(Self, Pipes), NotStarted> {
        Self::begin(program, &[], || {
            let (stdin, input) = match program.stdin {
                Some(_) => pipe(Direction::In).map(|(ours, theirs)| (Some(ours), theirs))?,
                None => (None, File::open("NUL")?),
            };
            let (stdout, output) = pipe(Direction::Out)?;
            let (stderr, messages) = pipe(Direction::Out)?;
            let pipes = Pipes {
                stdin,
                stdout: Some(Reader::new(stdout)),
                stderr: Some(Reader::new(stderr)),
            };
            Ok(([input, output, messages], pipes))
        })
    }

    /// The same for a program that is talked to. `messages` takes its standard error
    /// before it runs.
    pub fn talk(
        program: &Program<'_>,
        added: &[(String, String)],
        messages: impl FnOnce(Output) -> io::Result<()>,
    ) -> Result<(Self, (PipeWriter, Output)), NotStarted> {
        Self::begin(program, added, || {
            let (theirs, input) = io::pipe()?;
            let theirs = File::from(OwnedHandle::from(theirs));
            let (output, writes) = Output::pipe()?;
            let (stderr, warns) = Output::pipe()?;
            messages(stderr)?;
            Ok(([theirs, writes, warns], (input, output)))
        })
    }

    /// `connect` gives the program's three streams, and this process's ends of them as
    /// they are wanted.
    fn begin<T>(
        program: &Program<'_>,
        added: &[(String, String)],
        connect: impl FnOnce() -> io::Result<([File; 3], T)>,
    ) -> Result<(Self, T), NotStarted> {
        if is_shell_script(program.file) {
            return Err(NotStarted::ShellScript);
        }
        let folder = plain(program.folder).map_err(NotStarted::Folder)?;
        let program = &Program {
            folder: Path::new(&folder),
            ..*program
        };
        // A program whose folder it cannot open would start in another one.
        let _folder = File::options()
            .access_mode(FILE_TRAVERSE | SYNCHRONIZE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(program.folder)
            .map_err(NotStarted::Folder)?;
        let mut image = Image::new(program, added).map_err(NotStarted::File)?;
        let job = Job::new().map_err(NotStarted::Setup)?;
        let (streams, ends) = connect().map_err(NotStarted::Setup)?;
        // The thread is there before the program, so that nothing can fail
        // once that runs. Without a program it ends at once.
        let (started, starts) = mpsc::channel::<Arc<OwnedHandle>>();
        let (tell, ended) = oneshot::channel();
        let wait = move || {
            if let Ok(program) = starts.recv() {
                has_ended(&program, INFINITE);
                let _ = tell.send(());
            }
        };
        let thread = thread::Builder::new().name("ob-runner-wait".into());
        thread.spawn(wait).map_err(NotStarted::Setup)?;

        let program_depth = program.nesting;
        let (program, thread, pid) = image
            .start(&job, streams.each_ref(), program.nesting.is_some())
            .map_err(|why| image.not_started(why))?;
        let nesting = if let Some(depth) = program_depth {
            let marker = crate::session::publish(pid, depth)
                .inspect_err(|_| job.kill())
                .map_err(NotStarted::Setup)?;
            // SAFETY: our primary thread was created suspended. No user code
            // runs on marker failure. The job also kills on last close.
            match unsafe { ResumeThread(thread.as_raw_handle()) } {
                0 | 1 => (),
                n => {
                    let why = if n == u32::MAX {
                        io::Error::last_os_error()
                    } else {
                        io::Error::other("the initial program thread remained suspended")
                    };
                    job.kill();
                    return Err(NotStarted::Setup(why));
                }
            }
            Some(marker)
        } else {
            None
        };
        let program = Arc::new(program);
        let _ = started.send(program.clone());
        let process = Self {
            program,
            job,
            _nesting: nesting,
            ended,
        };
        Ok((process, ends))
    }

    /// Waits until the program has ended.
    pub async fn ended(&mut self) {
        let _ = (&mut self.ended).await;
    }

    /// Whether the program has ended and nobody is left in its job.
    pub fn is_over(&self) -> bool {
        has_ended(&self.program, 0) && !self.job.inhabited()
    }

    /// The status of a program that has ended. What it left behind goes on.
    pub fn collect(&mut self) -> io::Result<ExitStatus> {
        self.job.set_kills_at_close(false)?;
        let mut status = 0;
        // SAFETY: the handle is open, and the number is written to a u32.
        done(unsafe { GetExitCodeProcess(self.program.as_raw_handle(), &mut status) })?;
        Ok(ExitStatus::from_raw(status))
    }

    /// Kill everything in the job. This blocks the thread, as a dropped call can
    /// await nothing. It is false if some of it may still run.
    pub fn stop(&mut self, _: Duration, _: &Hurry, _: &mut Pipes) -> bool {
        let limit = Instant::now() + KILLED;
        loop {
            self.job.kill();
            let gone = self.is_over();
            if gone || Instant::now() >= limit {
                return gone;
            }
            thread::sleep(LOOK);
        }
    }
}

/// Whether the program ends within so many milliseconds.
fn has_ended(program: &OwnedHandle, milliseconds: u32) -> bool {
    // SAFETY: the handle is open for as long as it is borrowed.
    unsafe { WaitForSingleObject(program.as_raw_handle(), milliseconds) == WAIT_OBJECT_0 }
}

struct Job(OwnedHandle);
impl Job {
    fn new() -> io::Result<Self> {
        // SAFETY: both may be null, for a job without a name whose handle no
        // program inherits. The new handle is this one's alone.
        let job = unsafe {
            let job = CreateJobObjectW(ptr::null(), ptr::null());
            done(i32::from(!job.is_null()))?;
            Self(OwnedHandle::from_raw_handle(job))
        };
        job.set_kills_at_close(true)?;
        Ok(job)
    }

    /// Whether what is in the job ends with its last handle.
    fn set_kills_at_close(&self, kills: bool) -> io::Result<()> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        if kills {
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        }
        // SAFETY: this kind of information is read from a structure of this
        // type, whose size is given.
        done(unsafe {
            SetInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                ptr::from_ref(&limits).cast(),
                size_of_val(&limits) as u32,
            )
        })
    }

    fn kill(&self) {
        // It fails only if there is nothing to kill.
        // SAFETY: the handle is open.
        unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) };
    }

    /// Whether a process in the job still runs. It is also no if that cannot be
    /// told.
    fn inhabited(&self) -> bool {
        let mut count = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: this kind of information is written to a structure of this
        // type, whose size is given. How much was written need not be asked.
        let told = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                ptr::from_mut(&mut count).cast(),
                size_of_val(&count) as u32,
                ptr::null_mut(),
            )
        };
        told != 0 && count.ActiveProcesses > 0
    }
}

/// The program as the system takes it, each text with a zero at its end.
struct Image {
    file: Vec<u16>,
    line: Vec<u16>,
    variables: Vec<u16>,
    folder: Vec<u16>,
}
impl Image {
    fn new(program: &Program<'_>, added: &[(String, String)]) -> io::Result<Self> {
        let file = wide(program.file.as_os_str())?;
        // No file has a quote in its name, so this one's needs no more than two.
        let mut line = OsString::from("\"");
        line.push(program.file);
        line.push("\"");
        line.push(self::line(program.words));
        let line = wide(&line)?;
        if line.len() > LINE {
            return Err(io::ErrorKind::ArgumentListTooLong.into());
        }
        Ok(Self {
            file,
            line,
            variables: variables(program, added)?,
            folder: wide(Path::as_os_str(program.folder))?,
        })
    }

    /// Start it in `job`, with these streams and no other handle of this process.
    fn start(
        &mut self,
        job: &Job,
        streams: [&File; 3],
        suspended: bool,
    ) -> io::Result<(OwnedHandle, OwnedHandle, u32)> {
        let job = [job.0.as_raw_handle()];
        let streams = streams.map(AsRawHandle::as_raw_handle);
        // A program that something else in this process starts just now can
        // inherit them too, unless it names its own as this does. The standard
        // library does not.
        for stream in streams {
            // SAFETY: the handle is open.
            done(unsafe {
                SetHandleInformation(stream, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT)
            })?;
        }
        let mut attributes = Attributes::new(2)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &streams)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &job)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of_val(&startup) as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [
            startup.StartupInfo.hStdInput,
            startup.StartupInfo.hStdOutput,
            startup.StartupInfo.hStdError,
        ] = streams;
        startup.lpAttributeList = attributes.list();
        let mut started = PROCESS_INFORMATION::default();
        // SAFETY: each text ends with a zero, and the variables with two. The
        // system may write to the line, which is this one's alone. The startup
        // information is of the larger kind that the flag announces, and what it
        // points to lives until the end of this function.
        done(unsafe {
            CreateProcessW(
                self.file.as_ptr(),
                self.line.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                1,
                CREATE_NO_WINDOW
                    | CREATE_UNICODE_ENVIRONMENT
                    | EXTENDED_STARTUPINFO_PRESENT
                    | if suspended { CREATE_SUSPENDED } else { 0 },
                self.variables.as_ptr().cast(),
                self.folder.as_ptr(),
                &startup.StartupInfo,
                &mut started,
            )
        })?;
        // SAFETY: both are new handles that nothing else closes.
        let (program, thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(started.hProcess),
                OwnedHandle::from_raw_handle(started.hThread),
            )
        };
        Ok((program, thread, started.dwProcessId))
    }

    /// The reason. For a path that is too long the system says something else.
    fn not_started(&self, why: io::Error) -> NotStarted {
        let too_long = |what| {
            let why = format!("the path of the {what} is longer than Windows allows for a program");
            io::Error::new(io::ErrorKind::InvalidFilename, why)
        };
        match why.raw_os_error().map(i32::cast_unsigned) {
            Some(
                ERROR_BAD_EXE_FORMAT
                | ERROR_EXE_MACHINE_TYPE_MISMATCH
                | ERROR_EXE_MARKED_INVALID
                | ERROR_FILE_INVALID
                | ERROR_INVALID_EXE_SIGNATURE,
            ) => NotStarted::NotAProgram,
            _ if self.file.len() > PATH => NotStarted::File(too_long("file")),
            _ if self.folder.len() > PATH => NotStarted::Folder(too_long("folder")),
            Some(ERROR_DIRECTORY) => NotStarted::Folder(why),
            _ => NotStarted::File(why),
        }
    }
}

/// What a start is told beside its usual arguments.
struct Attributes<'a> {
    /// Memory of the system's own layout, aligned for a pointer.
    list: Vec<usize>,
    _values: PhantomData<&'a [HANDLE]>,
}
impl<'a> Attributes<'a> {
    fn new(count: u32) -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: without a list this only writes the size that one needs.
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), count, 0, &mut size) };
        let mut list = vec![0_usize; size.div_ceil(size_of::<usize>())];
        // SAFETY: the list has the size that was asked for.
        done(unsafe {
            InitializeProcThreadAttributeList(list.as_mut_ptr().cast(), count, 0, &mut size)
        })?;
        Ok(Self {
            list,
            _values: PhantomData,
        })
    }

    fn list(&mut self) -> *mut c_void {
        self.list.as_mut_ptr().cast()
    }

    /// Adds one whose value is a list of handles.
    fn set(&mut self, key: u32, handles: &'a [HANDLE]) -> io::Result<()> {
        // SAFETY: the list was initialized. It points to the handles from now on,
        // and they live longer than it does.
        done(unsafe {
            UpdateProcThreadAttribute(
                self.list(),
                0,
                key as usize,
                handles.as_ptr().cast(),
                size_of_val(handles),
                ptr::null_mut(),
                ptr::null(),
            )
        })
    }
}
impl Drop for Attributes<'_> {
    fn drop(&mut self) {
        // SAFETY: the list was initialized, and nothing uses it after this.
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

/// The variables as one text, each with a zero at its end, and one more after the
/// last. The system wants them in its own order, in which case does not count, and
/// that is how the standard library keeps those of a command.
fn variables(program: &Program<'_>, added: &[(String, String)]) -> io::Result<Vec<u16>> {
    let mut all = Command::new("");
    all.env_clear();
    match program.environment {
        None => all.envs(env::vars_os()),
        Some(given) => all.envs(given.iter().map(|(name, value)| (name, value))),
    };
    if program.nesting.is_some()
        && program
            .environment
            .is_some_and(|given| all.get_envs().count() != given.len())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows treats two supplied variable names as one",
        ));
    }
    // A name in the additions may replace an inherited name. Two additions
    // may not collapse to one variable on this platform.
    let mut explicit = Command::new("");
    explicit
        .env_clear()
        .envs(added.iter().map(|(name, value)| (name, value)));
    if explicit.get_envs().count() != added.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows treats two added variable names as one",
        ));
    }
    all.envs(added.iter().map(|(name, value)| (name, value)));
    all.envs(program.mark);
    let mut block = Vec::new();
    for (name, value) in all.get_envs() {
        let mut variable = name.to_owned();
        variable.push("=");
        variable.push(value.unwrap_or_default());
        block.extend(wide(&variable)?);
    }
    // Without any variable, two zeros are still what ends the list.
    let end = if block.is_empty() { 2 } else { 1 };
    block.extend(std::iter::repeat_n(0, end));
    Ok(block)
}

/// The folder without the start `\\?\`, which the system does not support for the
/// folder of a process. Behind it, names count as they are written. So a folder
/// that would be another one without it is refused.
fn plain(folder: &Path) -> io::Result<OsString> {
    let units = |text: &str| text.encode_utf16().collect::<Vec<_>>();
    let given: Vec<_> = folder.as_os_str().encode_wide().collect();
    let plain = if let Some(rest) = given.strip_prefix(&*units(r"\\?\UNC\")) {
        [&units(r"\\"), rest].concat()
    } else if let Some(rest) = given.strip_prefix(&*units(r"\\?\")) {
        rest.to_vec()
    } else {
        return Ok(folder.into());
    };
    let plain = OsString::from_wide(&plain);
    match path::absolute(&plain) {
        Ok(same) if same.as_os_str() == plain => Ok(plain),
        _ => {
            let why = "Windows can start no program in a folder that is named in this way";
            Err(io::Error::new(io::ErrorKind::InvalidFilename, why))
        }
    }
}

/// The text as the system takes it, with a zero at its end.
fn wide(text: &OsStr) -> io::Result<Vec<u16>> {
    let mut text: Vec<_> = text.encode_wide().collect();
    if text.contains(&0) {
        let why = "a text for the system cannot hold a zero";
        return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
    }
    text.push(0);
    Ok(text)
}

/// The result of a call that gives zero when it fails.
fn done(result: i32) -> io::Result<()> {
    match result {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Which way a pipe goes, as the program sees it.
#[derive(Clone, Copy, PartialEq)]
enum Direction {
    In,
    Out,
}

/// A pipe: this process's end, which can be awaited, and the program's, which
/// cannot. Only a pipe with a name gives such a pair. The name cannot be guessed,
/// and only one can ever open it. That is the program's end, or this fails.
fn pipe(direction: Direction) -> io::Result<(NamedPipeServer, File)> {
    let into_program = direction == Direction::In;
    let random = RandomState::new().build_hasher().finish();
    let name = format!(r"\\.\pipe\ob-runner.{}.{random:016x}", process::id());
    let ours = ServerOptions::new()
        .access_inbound(!into_program)
        .access_outbound(into_program)
        .first_pipe_instance(true)
        .max_instances(1)
        .create(&name)?;
    let theirs = File::options()
        .read(into_program)
        .write(!into_program)
        .open(&name)?;
    // The other end is there, so this has nothing to wait for. It is what tells
    // tokio so.
    let mut nobody = Context::from_waker(Waker::noop());
    let connected = pin!(ours.connect()).poll(&mut nobody);
    match connected {
        Poll::Ready(connected) => connected?,
        Poll::Pending => return Err(io::ErrorKind::NotConnected.into()),
    }
    Ok((ours, theirs))
}

/// This process's end of a pipe that the program writes to.
pub struct Reader {
    pipe: NamedPipeServer,
    /// The program's end was closed, and the pipe was empty. What was read ahead
    /// of that can still come.
    closed: bool,
}
impl Reader {
    fn new(pipe: NamedPipeServer) -> Self {
        Self {
            pipe,
            closed: false,
        }
    }
}

/// Whether the other end of a pipe was closed, and the pipe is empty.
fn is_closed(pipe: &impl AsRawHandle) -> bool {
    let (buffer, none) = (ptr::null_mut(), ptr::null_mut);
    // SAFETY: the handle is open, and each of the others may be null.
    unsafe { PeekNamedPipe(pipe.as_raw_handle(), buffer, 0, none(), none(), none()) == 0 }
}

/// This process's end of a pipe that the program writes to, for a thread that waits.
/// A pipe without a name is enough for that.
pub struct Output {
    pipe: PipeReader,
    closed: bool,
}
impl Output {
    fn pipe() -> io::Result<(Self, File)> {
        let (pipe, theirs) = io::pipe()?;
        let closed = false;
        Ok((Self { pipe, closed }, OwnedHandle::from(theirs).into()))
    }
}
impl io::Read for Output {
    /// Nothing read means that it has ended, as for [`read`].
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        loop {
            match io::Read::read(&mut self.pipe, into)? {
                0 if !into.is_empty() && !self.closed => self.closed = is_closed(&self.pipe),
                n => return Ok(n),
            }
        }
    }
}

/// Read some of an open pipe. Nothing read means that it has ended.
///
/// On Windows a read also gives nothing when the program wrote nothing, which some
/// do. So that is the end only if the pipe was already closed and empty before it.
pub async fn read(pipe: &mut Reader, into: &mut [u8]) -> io::Result<usize> {
    loop {
        match pipe.pipe.read(into).await? {
            0 if !pipe.closed => pipe.closed = is_closed(&pipe.pipe),
            n => return Ok(n),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_supplied_name_keeps_its_spelling_and_duplicates_fail() {
        let mut p = Program {
            file: Path::new("tool.exe"),
            folder: Path::new("."),
            words: &[],
            stdin: None,
            environment: Some(&[]),
            mark: None,
            nesting: Some(3),
        };
        assert_eq!(variables(&p, &[]).unwrap(), [0, 0]);
        let given = [
            ("ob_program_depth".into(), "caller".into()),
            ("OB_PROGRAM_DEPTH".into(), "0".into()),
        ];
        p.environment = Some(&given[..1]);
        assert_eq!(
            String::from_utf16(&variables(&p, &[]).unwrap()).unwrap(),
            "ob_program_depth=caller\0\0"
        );
        p.environment = None;
        assert_eq!(
            variables(&p, &given).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        p.environment = Some(&given);
        assert_eq!(
            variables(&p, &[]).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn a_folder_is_given_without_its_start_if_it_stays_the_same_one() {
        for (given, expected) in [
            (r"C:\a folder", Some(r"C:\a folder")),
            (r"\\server\share\a", Some(r"\\server\share\a")),
            (r"\\?\C:\a folder", Some(r"C:\a folder")),
            (r"\\?\C:\", Some(r"C:\")),
            (r"\\?\UNC\server\share\a", Some(r"\\server\share\a")),
            (r"\\?\C:\a.", None),
            (r"\\?\C:\a ", None),
            (r"\\?\C:\a\..\b", None),
            (r"\\?\C:\a/b", None),
            (r"\\?\C:", None),
            (r"\\?\Volume{b75e2c83-0000-0000-0000-602f00000000}\a", None),
            (r"\\?\", None),
        ] {
            let plain = plain(Path::new(given));
            assert_eq!(plain.ok().as_deref(), expected.map(OsStr::new), "{given}");
        }
    }
}
