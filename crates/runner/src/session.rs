//! Each exact-environment process leads its own session. A live launcher
//! owns a private record under that SID, even across a waiting intermediary
//! that closes descriptors. It grants nothing. Processes run as the same
//! user can interfere, as with an inherited environment. A detached worker
//! that leaves the visible lineage or outlives the launcher cannot rely on this.
use std::{
    ffi::CString,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

#[cfg(target_vendor = "apple")]
fn temporary() -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut path = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: path is writable for the length supplied. confstr includes
    // its terminator in the result. This is the OS user's directory.
    let len = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            path.as_mut_ptr().cast(),
            path.len(),
        )
    };
    if len <= 1 || len > path.len() {
        return Err(io::Error::other(
            "cannot locate the program nesting directory",
        ));
    }
    path.truncate(len - 1);
    Ok(std::ffi::OsString::from_vec(path).into())
}

fn root(create: bool) -> io::Result<Option<PathBuf>> {
    // A source can supply its own environment, working folder and executable.
    // None identifies the launching user. Do not use TMPDIR, HOME or the profile.
    // SAFETY: geteuid takes no arguments.
    let user = unsafe { libc::geteuid() };
    #[cfg(target_vendor = "apple")]
    let base = temporary()?;
    #[cfg(not(target_vendor = "apple"))]
    let base = Path::new("/tmp");
    directory(base.join(format!(".ob-calls-v1-{user}")), user, create)
}

fn directory(dir: PathBuf, user: libc::uid_t, create: bool) -> io::Result<Option<PathBuf>> {
    if create
        && let Err(err) = fs::DirBuilder::new().mode(0o700).create(&dir)
        && err.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(err);
    }
    let meta = match dir.symlink_metadata() {
        Err(e) if !create && e.kind() == io::ErrorKind::NotFound => return Ok(None),
        value => value?,
    };
    // A different user can reserve the predictable name in /tmp on
    // Linux. We cannot publish there. Such a directory has never been
    // usable by our launcher, so unrelated inherited launches can proceed.
    if !create && meta.uid() != user {
        return Ok(None);
    }
    if !meta.is_dir() || meta.uid() != user || meta.mode() & 0o777 != 0o700 {
        return Err(io::Error::other(
            "the program nesting directory is not private",
        ));
    }
    Ok(Some(dir))
}

pub(crate) struct Hold {
    file: File,
    source: PathBuf,
    published: Option<PathBuf>,
}

impl Hold {
    fn remove(&self, path: &Path) {
        if let Ok(a) = self.file.metadata()
            && let Ok(b) = path.symlink_metadata()
            && (a.dev(), a.ino()) == (b.dev(), b.ino())
        {
            let _ = fs::remove_file(path);
        }
    }
    pub(crate) fn record(&mut self, child: u32) {
        self.published = Some(self.source.with_file_name(child.to_string()));
        self.remove(&self.source);
    }
    pub(crate) fn new(depth: usize) -> io::Result<(Self, Link)> {
        Self::prepare(root(true)?.ok_or(io::ErrorKind::NotFound)?, depth)
    }
    fn prepare(dir: PathBuf, depth: usize) -> io::Result<(Self, Link)> {
        static SERIAL: AtomicUsize = AtomicUsize::new(0);
        // A crash can leave names behind. Never overwrite a prior launch.
        let mut working = None;
        for _ in 0..64 {
            let id = SERIAL.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("hold-{}-{id}", std::process::id()));
            let file = match OpenOptions::new()
                .write(true)
                .mode(0o600)
                .create_new(true)
                .open(&path)
            {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                value => value?,
            };
            working = Some(Self {
                file,
                source: path,
                published: None,
            });
            break;
        }
        let mut hold =
            working.ok_or_else(|| io::Error::other("cannot reserve a program nesting record"))?;
        if hold.file.metadata()?.mode() & 0o777 != 0o600 {
            return Err(io::Error::other(
                "cannot make a private readable nesting record",
            ));
        }
        hold.file.try_lock().map_err(io::Error::from)?;
        write!(hold.file, "{depth}")?;
        let from = CString::new(hold.source.as_os_str().as_bytes())?;
        let mut to = dir.as_os_str().as_bytes().to_vec();
        to.push(b'/');
        let start = to.len();
        to.resize(start + 11, 0);
        Ok((hold, Link { from, to, start }))
    }
}
impl Drop for Hold {
    fn drop(&mut self) {
        if let Some(path) = &self.published {
            self.remove(path);
        }
        self.remove(&self.source);
    }
}
pub(crate) struct Link {
    from: CString,
    to: Vec<u8>,
    start: usize,
}
impl Link {
    // Called only after setsid. A failure to publish fails this launch before
    // exec. A future launch has a new SID. No existing record is overwritten.
    pub(crate) fn before_exec(&mut self) -> io::Result<()> {
        self.publish()
            .map_err(|_| io::Error::from_raw_os_error(libc::ENOLCK))
    }
    fn publish(&mut self) -> io::Result<()> {
        // SAFETY: getpid and link are async-signal-safe. Both paths point
        // to owned, terminated strings. Space for all ten digits is reserved.
        unsafe {
            let mut pid = libc::getpid() as u32;
            let mut i = self.to.len() - 1;
            while pid > 0 {
                i -= 1;
                self.to[i] = b'0' + (pid % 10) as u8;
                pid /= 10;
            }
            let end = self.to.len();
            self.to.copy_within(i..end, self.start);
            if libc::link(self.from.as_ptr(), self.to.as_ptr().cast()) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
    pub(crate) fn failed(&self) {
        // SAFETY: only after link succeeded and execve returned.
        unsafe {
            libc::unlink(self.to.as_ptr().cast());
        }
    }
}

/// The launcher's count for this session, when one is active.
pub fn enclosing() -> io::Result<Option<usize>> {
    // A launching ob must publish before exec. Resolve once per process,
    // retaining an observed count even if the launcher exits meanwhile.
    static OBSERVED: std::sync::OnceLock<(u32, Option<usize>)> = std::sync::OnceLock::new();
    let pid = std::process::id();
    if let Some(&(owner, depth)) = OBSERVED.get() {
        return if owner == pid { Ok(depth) } else { lookup() };
    }
    let depth = lookup()?;
    Ok(OBSERVED.get_or_init(|| (pid, depth)).1)
}

fn lookup() -> io::Result<Option<usize>> {
    // SAFETY: 0 queries the calling process's session.
    let sid = unsafe { libc::getsid(0) };
    if sid < 0 {
        return Err(io::Error::last_os_error());
    }
    let Some(dir) = root(false)? else {
        return Ok(None);
    };
    let mut depth = read(&dir.join(sid.to_string()))?;
    // A tool can start its next process in a new session, still waiting
    // for that child. Follow the visible line of parents while it exists.
    // A daemon reparented by the OS no longer has that line.
    if depth.is_none() {
        let mut visited = std::collections::HashSet::new();
        // SAFETY: getppid needs no arguments.
        let mut id = unsafe { libc::getppid() };
        while id > 1 && visited.insert(id) {
            depth = read(&dir.join(id.to_string()))?;
            if depth.is_some() {
                break;
            }
            let Some(next) = parent(id) else { break };
            id = next;
        }
    }
    Ok(depth)
}

#[cfg(target_vendor = "apple")]
fn parent(id: libc::pid_t) -> Option<libc::pid_t> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdshortinfo>::uninit();
    let size = size_of_val(&info) as libc::c_int;
    // SAFETY: this flavor fills one short BSD info. Only read it on success.
    let n = unsafe {
        libc::proc_pidinfo(
            id,
            libc::PROC_PIDT_SHORTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if n != size {
        return None;
    }
    // SAFETY: the full record was written.
    let info = unsafe { info.assume_init() };
    (info.pbsi_pid == id as u32).then_some(info.pbsi_ppid as libc::pid_t)
}
#[cfg(target_os = "linux")]
fn parent(id: libc::pid_t) -> Option<libc::pid_t> {
    // /proc/PID/stat begins with "pid (name) state ppid". The name
    // may contain arbitrary bytes, spaces and closing parentheses.
    let stat = fs::read(format!("/proc/{id}/stat")).ok()?;
    let name = stat.iter().rposition(|&b| b == b')')?;
    std::str::from_utf8(&stat[name + 1..])
        .ok()?
        .split_ascii_whitespace()
        .nth(1)?
        .parse()
        .ok()
}
#[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
fn parent(_: libc::pid_t) -> Option<libc::pid_t> {
    None
}

fn read(path: &Path) -> io::Result<Option<usize>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let meta = file.metadata()?;
    // SAFETY: geteuid takes no arguments.
    if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    match file.try_lock_shared() {
        Ok(()) => return Ok(None),
        Err(TryLockError::WouldBlock) => (),
        Err(TryLockError::Error(e)) => return Err(e),
    }
    decode(file).map(Some)
}
fn decode(input: impl Read) -> io::Result<usize> {
    let mut text = String::new();
    input.take(22).read_to_string(&mut text)?;
    let number = text
        .parse::<usize>()
        .ok()
        .filter(|n| (1..=crate::DEEPEST).contains(n) && n.to_string() == text);
    number.ok_or_else(|| io::ErrorKind::InvalidData.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_a_whole_positive_counter() {
        for bad in [
            "",
            "0",
            "9",
            "-1",
            "01",
            "+1",
            " 1",
            "1x",
            "99999999999999999999999",
            "1000000000000000extra",
        ] {
            assert!(decode(bad.as_bytes()).is_err(), "{bad}");
        }
        assert_eq!(decode("8".as_bytes()).unwrap(), 8);
    }

    #[test]
    fn failed_exec_removes_the_session_record() {
        let (hold, mut link) = Hold::new(2).unwrap();
        let path = root(true)
            .unwrap()
            .unwrap()
            .join(std::process::id().to_string());
        link.publish().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "2");
        let (other, mut second) = Hold::new(3).unwrap();
        assert_eq!(
            second.publish().unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "2");
        link.failed();
        assert!(!path.exists());
        drop((other, hold));
    }

    #[test]
    fn a_recognized_depth_survives_the_launcher_releasing_its_record() {
        use std::{
            env,
            io::BufRead,
            os::unix::process::CommandExt,
            process::{Command, Stdio},
        };
        if env::var_os("DEPTH_OBSERVER_TEST").is_some() {
            assert_eq!(enclosing().unwrap(), Some(7));
            println!("record observed");
            io::stdout().flush().unwrap();
            let mut signal = [0u8; 1];
            io::stdin().read_exact(&mut signal).unwrap();
            assert_eq!(enclosing().unwrap(), Some(7));
            return;
        }
        let (mut hold, mut link) = Hold::new(7).unwrap();
        let mut command = Command::new(env::current_exe().unwrap());
        command
            .env_clear()
            .env("DEPTH_OBSERVER_TEST", "1")
            .env("OB_PROGRAM_DEPTH", "0")
            .args([
                "--exact",
                "session::tests::a_recognized_depth_survives_the_launcher_releasing_its_record",
                "--nocapture",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        // SAFETY: Only establish a new session and publish the prepared link.
        unsafe {
            command.pre_exec(move || {
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                link.publish()
            });
        }
        let mut child = command.spawn().unwrap();
        hold.record(child.id());
        let mut output = io::BufReader::new(child.stdout.take().unwrap());
        let seen = output
            .by_ref()
            .lines()
            .any(|line| line.unwrap().contains("record observed"));
        drop(hold);
        if seen {
            child.stdin.take().unwrap().write_all(&[1]).unwrap();
        }
        assert!(child.wait().unwrap().success() && seen);
    }

    #[test]
    fn an_unlocked_record_is_stale_and_a_link_is_not_a_record() {
        let dir = tempfile::tempdir().unwrap();
        let (hold, _) = Hold::prepare(dir.path().to_owned(), 6).unwrap();
        assert_eq!(read(&hold.source).unwrap(), Some(6));
        let stale = dir.path().join("stale");
        fs::hard_link(&hold.source, &stale).unwrap();
        drop(hold);
        assert_eq!(read(&stale).unwrap(), None);
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&stale, &link).unwrap();
        assert!(read(&link).is_err());
        assert!(read(dir.path()).is_err());
    }

    #[test]
    fn cleanup_does_not_remove_a_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let (mut hold, mut link) = Hold::prepare(dir.path().to_owned(), 4).unwrap();
        link.publish().unwrap();
        hold.record(std::process::id());
        let path = hold.published.clone().unwrap();
        fs::remove_file(&path).unwrap();
        fs::write(&path, "new owner").unwrap();
        drop(hold);
        assert_eq!(fs::read_to_string(path).unwrap(), "new owner");
    }

    #[test]
    fn a_stale_identifier_cannot_start_a_program_or_take_its_place() {
        use std::{os::unix::process::CommandExt, process::Command};
        let dir = tempfile::tempdir().unwrap();
        let prepare = |level| Hold::prepare(dir.path().to_owned(), level).unwrap();
        let (old, mut stale) = prepare(7);
        // Model a launcher that died after linking. Its name is still there,
        // with the same number the next child gets, and no holder of the lock.
        old.file.unlock().unwrap();
        let (new, mut next) = prepare(2);
        let ran = dir.path().join("ran");
        let mut command = Command::new("/usr/bin/touch");
        command.env_clear().arg(&ran);
        // SAFETY: set the session and link both prepared names before exec.
        unsafe {
            command.pre_exec(move || {
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                stale.publish()?;
                next.before_exec()
            });
        }
        let why = command.spawn().unwrap_err();
        assert!(matches!(
            crate::system::spawn_failure(why, true),
            crate::NotStarted::Setup(_)
        ));
        assert!(!ran.exists());
        drop((old, new));
        let entries = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(entries.len(), 1);
        assert_eq!(fs::read_to_string(&entries[0]).unwrap(), "7");
        assert_eq!(read(&entries[0]).unwrap(), None);
        // A separate start gets a fresh ID. There is no retry by the runner.
        let (mut hold, mut link) = prepare(3);
        let mut fresh = Command::new("/usr/bin/touch");
        fresh.env_clear().arg(&ran);
        // SAFETY: set the new session and publish its prepared record.
        unsafe {
            fresh.pre_exec(move || {
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                link.before_exec()
            });
        }
        let mut child = fresh.spawn().unwrap();
        hold.record(child.id());
        assert!(child.wait().unwrap().success());
        assert!(ran.exists());
        assert_eq!(read(hold.published.as_ref().unwrap()).unwrap(), Some(3));
        drop(hold);
        assert_eq!(fs::read_to_string(&entries[0]).unwrap(), "7");
    }

    #[test]
    fn a_foreign_directory_cannot_publish_or_block_unrelated_lookups() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("records");
        // SAFETY: geteuid needs no arguments.
        let user = unsafe { libc::geteuid() };
        let other = user.wrapping_add(1);
        assert!(directory(path.clone(), user, false).unwrap().is_none());
        directory(path.clone(), user, true).unwrap();
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o700);
        assert!(directory(path.clone(), other, false).unwrap().is_none());
        assert!(directory(path.clone(), other, true).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(directory(path.clone(), user, false).is_err());
        assert!(directory(path, user, true).is_err());
    }
}
