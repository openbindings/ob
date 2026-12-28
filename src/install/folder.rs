//! A private folder of ob's own records, one file each, in ob's per-user
//! state. One rename saves a record whole, so a reader finds the one before
//! or the one after, never a part. On Windows a reader without the lock can
//! find none for a moment.
use super::{Problem, Result, state_dir};
use crate::{
    exit::Status,
    service::store::{exposure, unfollowed},
    storage::{Part, patient},
};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

/// What a folder holds, as its messages say it.
pub(super) struct Records {
    /// The folder's name in ob's per-user state.
    pub folder: &'static str,
    /// The records together, such as `delegate registrations`.
    pub named: &'static str,
    /// What makes ob make the folder, such as `registers a delegate`.
    pub made_when: &'static str,
    /// The code of a failure to use it.
    pub code: &'static str,
}

pub(super) const READ: &str = "read";
pub(super) const WRITE: &str = "write";
/// How long ob waits for another one's change.
const LOCKED: std::time::Duration = std::time::Duration::from_secs(10);

pub(super) struct Folder {
    pub dir: PathBuf,
    of: &'static Records,
}
impl Folder {
    pub fn of(records: &'static Records) -> Result<Self> {
        let (state, _) = state_dir().map_err(|cause| {
            Problem::new(Status::Trouble, records.code, cause.into())
                .hint("set OB_CONFIG_DIR to a private directory".into())
        })?;
        Ok(Self {
            dir: state.join(records.folder),
            of: records,
        })
    }
    #[cfg(test)]
    pub fn at(dir: PathBuf, of: &'static Records) -> Self {
        Self { dir, of }
    }
    fn trouble(&self, message: String) -> Problem {
        Problem::new(Status::Trouble, self.of.code, message)
    }
    pub fn exists(&self) -> Result<bool> {
        self.dir.try_exists().map_err(self.failed(&self.dir, READ))
    }
    /// Make the folder where there is none, and check it.
    pub fn make(&self) -> Result<()> {
        crate::storage::private_dir(&self.dir).map_err(self.failed(&self.dir, WRITE))?;
        self.check()
    }
    /// Refuse a folder that another user could have written in.
    pub fn check(&self) -> Result<()> {
        let meta = fs::symlink_metadata(&self.dir).map_err(self.failed(&self.dir, READ))?;
        self.check_private(&self.dir, &meta, Part::Named(&self.dir), true)
    }
    /// Lock the folder, named as the context store names its lock: alone to
    /// write, else beside other readers.
    pub fn lock(&self, write: bool) -> Result<File> {
        let path = self.dir.join(".lock");
        let create = |path: &Path| private_file(path, false);
        let lock = if write {
            self.opened(&path, create)?
                .map_err(self.failed(&self.dir, WRITE))?
        } else {
            match self.open(&path)? {
                Err(e) if e.kind() == io::ErrorKind::NotFound => self
                    .opened(&path, create)?
                    .map_err(self.failed(&self.dir, WRITE))?,
                other => other.map_err(self.failed(&self.dir, READ))?,
            }
        };
        // Another ob holds it for one change. One that was stopped then would
        // keep every later change waiting, and a repair with them.
        let started = std::time::Instant::now();
        loop {
            let (taken, access) = match write {
                true => (lock.try_lock(), WRITE),
                false => (lock.try_lock_shared(), READ),
            };
            match taken {
                Ok(()) => return Ok(lock),
                Err(fs::TryLockError::Error(e)) => return Err(self.failed(&self.dir, access)(e)),
                Err(fs::TryLockError::WouldBlock) if started.elapsed() >= LOCKED => {
                    return Err(self
                        .trouble(format!(
                            "cannot {access} {}: another ob has kept it locked for {} seconds",
                            shown(&self.dir),
                            LOCKED.as_secs()
                        ))
                        .hint("end that ob, then run the same command again".into()));
                }
                Err(fs::TryLockError::WouldBlock) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        }
    }
    /// A record chooses what ob runs or calls, so ob reads none that another
    /// user could have written: the check the context store makes of its own
    /// parts (choice 77), each in this folder's words.
    fn check_private(
        &self,
        path: &Path,
        meta: &fs::Metadata,
        part: Part<'_>,
        dir: bool,
    ) -> Result<()> {
        exposure(meta, part, dir).map_err(|exposure| {
            let problem = self.trouble(format!(
                "cannot read {}: {} {}",
                self.of.named,
                shown(path),
                exposure.is()
            ));
            // A file where the folder belongs, say, is moved aside.
            let aside = || {
                let moved = exposure.moved_aside(path).filter(|_| dir)?;
                Some(format!(
                    "{moved}; ob makes the directory again when it {}",
                    self.of.made_when
                ))
            };
            match exposure.repair(path).or_else(aside) {
                Some(hint) => problem.hint(hint),
                None => problem,
            }
        })
    }
    /// Check the file at `path` before opening it, and once open, so one put
    /// in its place between is refused too; `open` gives it. Another program on
    /// Windows, such as a virus scanner, can have it to itself for a moment, and ob
    /// waits for that as for a document.
    fn opened(
        &self,
        path: &Path,
        open: impl Fn(&Path) -> io::Result<File>,
    ) -> Result<io::Result<File>> {
        if let Ok(meta) = fs::symlink_metadata(path) {
            self.check_private(path, &meta, Part::Named(path), false)?;
        }
        let file = patient(|| open(path));
        if let Ok(file) = &file {
            let meta = file.metadata().map_err(self.failed(path, READ))?;
            self.check_private(path, &meta, Part::Open(file), false)?;
        }
        Ok(file)
    }
    /// Open one of the folder's files to read it.
    pub fn open(&self, path: &Path) -> Result<io::Result<File>> {
        self.opened(path, |path| {
            let mut options = OpenOptions::new();
            options.read(true);
            unfollowed(&mut options);
            options.open(path)
        })
    }
    /// Save a file whole, for the one that holds the lock alone.
    pub fn replace(
        &self,
        path: &Path,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<()> {
        // Only the exclusive lock holder uses this name. Recover a temp left by interruption.
        let tmp = self.dir.join(".pending");
        match fs::remove_file(&tmp) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let mut file = private_file(&tmp, true)?;
        let result = write(&mut file).and_then(|()| file.sync_all());
        drop(file);
        #[cfg(test)]
        crate::loopback::writes();
        if let Err(e) = result.and_then(|()| fs::rename(&tmp, path)) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        self.sync()
    }
    /// Remove a file; false when there is none.
    pub fn remove(&self, path: &Path) -> Result<bool> {
        #[cfg(test)]
        crate::loopback::writes();
        match fs::remove_file(path) {
            Ok(()) => {
                self.sync().map_err(self.failed(&self.dir, WRITE))?;
                Ok(true)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(self.failed(&self.dir, WRITE)(e)),
        }
    }
    fn sync(&self) -> io::Result<()> {
        #[cfg(unix)]
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }
    /// A failure to read or write the store at `path`, in S4's form, with
    /// where the directory came from when OB_CONFIG_DIR chose it.
    pub fn failed<'a>(
        &'a self,
        path: &'a Path,
        access: &'static str,
    ) -> impl FnOnce(io::Error) -> Problem + 'a {
        move |error| {
            let problem = self.trouble(format!(
                "cannot {access} {}: {}",
                shown(path),
                crate::obi::reason(&error)
            ));
            match state_dir() {
                Ok((base, true)) => problem.hint(format!(
                    "OB_CONFIG_DIR chose {}; point it at a directory ob can {access}",
                    shown(&base)
                )),
                _ => problem,
            }
        }
    }
}

/// A file of the folder, made for its owner alone (mode 0600 and no access
/// list, or on Windows an access list for its owner alone) when this run
/// makes it.
fn private_file(path: &Path, fresh: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(true)
        .create_new(fresh);
    #[cfg(unix)]
    options.mode(0o600);
    unfollowed(&mut options);
    let new = fresh || fs::symlink_metadata(path).is_err();
    let file = options.open(path)?;
    if new {
        crate::storage::private_file(&file, path)?;
    }
    Ok(file)
}

pub(super) fn shown(path: &Path) -> String {
    crate::text::visible(&path.to_string_lossy()).into_owned()
}

/// Why a record could not be read.
pub(super) enum Unreadable {
    Missing,
    /// Another user could have written it.
    Exposed(Problem),
    Io(io::Error),
    /// A newer ob wrote it: its settings or its OBI are of a later version.
    Newer,
    Invalid,
}
impl Unreadable {
    pub fn reason(&self, path: &Path) -> String {
        match self {
            Self::Missing => format!("{} does not exist", shown(path)),
            Self::Exposed(problem) => problem.message.clone(),
            Self::Io(e) => format!("cannot read {}: {}", shown(path), crate::obi::reason(e)),
            Self::Newer => format!("{} was written by a newer ob", shown(path)),
            Self::Invalid => format!("{} is not a valid registration record", shown(path)),
        }
    }
}
