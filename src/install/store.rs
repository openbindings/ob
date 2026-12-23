//! A locked directory of registrations. Each record has a JSON metadata line,
//! then the original OBI bytes. One rename commits all fields of a registration.
use super::{Problem, Result, trouble};
use crate::service::store::{exposure, unfollowed};
use crate::storage::{Part, RecordVersion};
use openbindings::{ConformantDocument, JsonLimits};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    #[serde(default)]
    pub version: RecordVersion,
    pub jobs: BTreeSet<String>,
    pub preferences: BTreeMap<String, String>,
}

#[derive(Clone)]
pub(crate) struct Registration {
    pub id: String,
    pub(super) settings: Settings,
    pub document: ConformantDocument,
}
impl Registration {
    pub(super) fn metadata_bytes(&self) -> usize {
        // Two jobs at most, plus the exact variable-size numeric tokens.
        1024 + self
            .settings
            .preferences
            .values()
            .map(String::len)
            .sum::<usize>()
    }
    pub(super) fn label(&self) -> String {
        label(&self.document)
    }
    /// The label a summary puts in parentheses after the ID: none for an
    /// OBI without a name, whose list label is itself parenthesized.
    pub(super) fn titled(&self) -> Option<String> {
        self.document.name().map(|_| self.label())
    }
    pub(super) fn name(&self) -> String {
        name(&self.document)
    }
}
/// A retained OBI's name and version, as ob delegate list shows it.
pub(super) fn label(document: &ConformantDocument) -> String {
    let name = name(document);
    document.version().map_or_else(
        || name.clone(),
        |v| format!("{name} {}", crate::text::visible(&v)),
    )
}
fn name(document: &ConformantDocument) -> String {
    crate::text::visible(document.name().as_deref().unwrap_or("(unnamed)")).into_owned()
}

/// The one base directory for all of ob's per-user state, delegate
/// registrations and stored context alike, and whether OB_CONFIG_DIR chose
/// it. Without OB_CONFIG_DIR it is %APPDATA%\ob on Windows and, on every
/// other platform, macOS included, $XDG_CONFIG_HOME/ob when that is an
/// absolute path (the XDG rule ignores a relative one), else ~/.config/ob,
/// where earlier ob releases kept it. An empty OB_CONFIG_DIR is refused
/// rather than read as unset, so a CI job never falls back to the user's
/// own store.
pub(crate) fn state_dir() -> std::result::Result<(PathBuf, bool), &'static str> {
    state_dir_with(|name| env::var_os(name))
}
fn state_dir_with(
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> std::result::Result<(PathBuf, bool), &'static str> {
    if let Some(dir) = get("OB_CONFIG_DIR") {
        if dir.is_empty() {
            return Err("OB_CONFIG_DIR is empty");
        }
        return Ok((PathBuf::from(dir), true));
    }
    let var = |name| get(name).filter(|s| !s.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        var("APPDATA")
    } else {
        var("XDG_CONFIG_HOME")
            .filter(|p| p.is_absolute())
            .or_else(|| var("HOME").map(|home| home.join(".config")))
    };
    base.map(|dir| (dir.join("ob"), false))
        .ok_or("cannot locate the per-user config directory")
}

fn directory() -> Result<PathBuf> {
    Ok(state_dir()
        .map_err(|cause| trouble(cause).hint("set OB_CONFIG_DIR to a private directory".into()))?
        .0
        .join("delegates"))
}

/// A file of the store, made for its owner alone (mode 0600 and no access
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
fn existing_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    unfollowed(&mut options);
    options.open(path)
}
/// A registration chooses what ob runs a job through, so ob reads none
/// that another user could have written: the check the context store makes
/// of its own parts (choice 77), each in this store's words.
fn check_private(path: &Path, meta: &fs::Metadata, part: Part<'_>, dir: bool) -> Result<()> {
    exposure(meta, part, dir).map_err(|exposure| {
        let problem = trouble(format!(
            "cannot read delegate registrations: {} {}",
            shown(path),
            exposure.is()
        ));
        // A file where the store's directory belongs, say, is moved aside.
        let aside = || {
            let moved = exposure.moved_aside(path).filter(|_| dir)?;
            Some(format!(
                "{moved}; ob makes the directory again when it registers a delegate"
            ))
        };
        match exposure.repair(path).or_else(aside) {
            Some(hint) => problem.hint(hint),
            None => problem,
        }
    })
}
/// Check the file at `path` before opening it, and once open, so one put in
/// its place between is refused too; `open` gives it.
fn opened(path: &Path, open: impl FnOnce(&Path) -> io::Result<File>) -> Result<io::Result<File>> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        check_private(path, &meta, Part::Named(path), false)?;
    }
    let file = open(path);
    if let Ok(file) = &file {
        let meta = file.metadata().map_err(failed(path, READ))?;
        check_private(path, &meta, Part::Open(file), false)?;
    }
    Ok(file)
}
pub(super) struct Store {
    dir: PathBuf,
    lock: Option<File>,
}
impl Store {
    pub fn read() -> Result<Self> {
        Self::open(false, false)
    }
    pub fn update() -> Result<Self> {
        Self::open(true, false)
    }
    pub fn create() -> Result<Self> {
        Self::open(true, true)
    }
    fn open(write: bool, create: bool) -> Result<Self> {
        let dir = directory()?;
        if !create && !dir.try_exists().map_err(failed(&dir, READ))? {
            return Ok(Self { dir, lock: None });
        }
        crate::storage::private_dir(&dir).map_err(failed(&dir, WRITE))?;
        let meta = fs::symlink_metadata(&dir).map_err(failed(&dir, READ))?;
        check_private(&dir, &meta, Part::Named(&dir), true)?;
        // Named as the context store names its lock.
        let path = dir.join(".lock");
        let create = |path: &Path| private_file(path, false);
        let lock = if write {
            opened(&path, create)?.map_err(failed(&dir, WRITE))?
        } else {
            match opened(&path, existing_file)? {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    opened(&path, create)?.map_err(failed(&dir, WRITE))?
                }
                other => other.map_err(failed(&dir, READ))?,
            }
        };
        if write {
            lock.lock().map_err(failed(&dir, WRITE))?;
        } else {
            lock.lock_shared().map_err(failed(&dir, READ))?;
        }
        Ok(Self {
            dir,
            lock: Some(lock),
        })
    }
    fn record(&self, id: &str) -> Option<PathBuf> {
        let n = sequence(id)?;
        (id == format!("d_{n:04x}")).then(|| self.dir.join(format!("{id}.obi")))
    }
    /// A registration to list, none when there is no such record. One that
    /// cannot be read is skipped with a warning naming its file and the
    /// command that removes it, unless a newer ob wrote it, and answers why:
    /// it must not stop every other registration from being listed or asked.
    /// One another user could have written is refused, as the store it is in
    /// would be.
    pub fn listed(
        &self,
        id: &str,
        warnings: &mut Vec<crate::output::Warning>,
    ) -> Result<Option<std::result::Result<Registration, String>>> {
        let Some(path) = self.record(id) else {
            return Ok(None);
        };
        Ok(match self.load(id, &path) {
            Ok(row) => Some(Ok(row)),
            Err(Unreadable::Missing) => None,
            Err(Unreadable::Exposed(problem)) => return Err(problem),
            Err(failure) => {
                let why = failure.reason(&path);
                let hint = match failure {
                    Unreadable::Newer => crate::storage::NEWER_HINT.to_owned(),
                    _ => format!("ob delegate remove {id} removes it"),
                };
                warnings.push(
                    crate::output::Warning::new(format!("skipped registration {id}: {why}"))
                        .hints(vec![hint]),
                );
                Some(Err(why))
            }
        })
    }
    fn load(&self, id: &str, path: &Path) -> std::result::Result<Registration, Unreadable> {
        let file = opened(path, existing_file).map_err(Unreadable::Exposed)?;
        let file = file.map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                Unreadable::Missing
            } else {
                Unreadable::Io(e)
            }
        })?;
        let settings_limit = JsonLimits::default().max_bytes;
        let document_limit = crate::document_limits::BYTES;
        let mut bytes = Vec::new();
        file.take((settings_limit + document_limit + 2) as u64)
            .read_to_end(&mut bytes)
            .map_err(Unreadable::Io)?;
        let (head, body) = bytes.split_at(
            bytes
                .iter()
                .position(|b| *b == b'\n')
                .ok_or(Unreadable::Invalid)?,
        );
        if head.len() > settings_limit || body.len() > document_limit + 1 {
            return Err(Unreadable::Invalid);
        }
        if crate::storage::newer(head) {
            return Err(Unreadable::Newer);
        }
        let settings: Settings = serde_json::from_slice(head).map_err(|_| Unreadable::Invalid)?;
        settings.validate().map_err(|_| Unreadable::Invalid)?;
        let document = match crate::document_limits::validate(&body[1..]) {
            Ok(validation) => validation.conformant().ok_or(Unreadable::Invalid)?,
            // The settings need not change for an OBI of a later line.
            Err(refusal) if crate::obi::later(&refusal) => return Err(Unreadable::Newer),
            Err(_) => return Err(Unreadable::Invalid),
        };
        Ok(Registration {
            id: id.to_owned(),
            settings,
            document,
        })
    }
    /// The registration IDs in sequence order. A file that only looks like a
    /// record, by its extension, is ignored with a warning naming it.
    pub fn scan(&self, warnings: &mut Vec<crate::output::Warning>) -> Result<Vec<String>> {
        if self.lock.is_none() {
            return Ok(Vec::new());
        }
        let mut ids = Vec::new();
        let mut budget = super::SnapshotBudget::default();
        for item in self.dir.read_dir().map_err(failed(&self.dir, READ))? {
            let path = item.map_err(failed(&self.dir, READ))?.path();
            if path.extension().is_some_and(|s| s == "obi") {
                let Some(id) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| self.record(s).is_some())
                else {
                    warnings.push(
                        crate::output::Warning::new(format!(
                            "ignored {}: its name is not a registration ID, so ob did not write it",
                            shown(&path)
                        ))
                        .hints(vec![
                            "move that file out of the registration directory".into(),
                        ]),
                    );
                    continue;
                };
                budget.charge(size_of::<String>() + id.len())?;
                ids.push(id.to_owned());
            }
        }
        ids.sort_by_key(|id| sequence(id));
        Ok(ids)
    }
    fn ids(&self) -> Result<Vec<String>> {
        self.scan(&mut Vec::new())
    }
    pub fn allocate(&self) -> Result<String> {
        let counter = self.dir.join("sequence");
        let invalid = || {
            trouble(format!(
                "invalid registration sequence in {}",
                shown(&counter)
            ))
            .hint(
                "restore the unsigned decimal counter and its registrations from the same backup"
                    .into(),
            )
        };
        let previous = match opened(&counter, existing_file)? {
            Ok(file) => {
                let mut text = String::new();
                file.take(21)
                    .read_to_string(&mut text)
                    .map_err(failed(&counter, READ))?;
                if text.len() > 20 {
                    return Err(invalid());
                }
                text.parse::<u64>().map_err(|_| invalid())?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !self.ids()?.is_empty() {
                    return Err(trouble(format!(
                        "registration sequence is missing from the existing store at {}",
                        shown(&counter)
                    ))
                    .hint(
                        "restore the sequence and its registrations from the same backup".into(),
                    ));
                }
                0
            }
            Err(e) => return Err(failed(&counter, READ)(e)),
        };
        let next = previous
            .checked_add(1)
            .ok_or_else(|| trouble(format!("registration IDs exhausted: {} has reached {}. This store cannot allocate another ID", shown(&counter), u64::MAX)).hint("use a different private OB_CONFIG_DIR to start a new registration store".into()))?;
        let id = format!("d_{next:04x}");
        let record = self.dir.join(format!("{id}.obi"));
        if record.try_exists().map_err(failed(&self.dir, READ))? {
            return Err(trouble(format!(
                "registration sequence conflicts with an existing ID: {} yields {id}, already held by {}",
                shown(&counter),
                shown(&record)
            )).hint("restore the sequence and its registrations from the same backup".into()));
        }
        self.replace(&counter, |file| write!(file, "{next}"))
            .map_err(failed(&self.dir, WRITE))?;
        Ok(id)
    }
    pub fn save(&self, row: &Registration) -> Result<()> {
        let path = self
            .record(&row.id)
            .ok_or_else(|| trouble("invalid registration ID"))?;
        self.replace(&path, |file| {
            serde_json::to_writer(&mut *file, &row.settings)?;
            file.write_all(b"\n")?;
            file.write_all(&row.document.as_bytes())
        })
        .map_err(failed(&self.dir, WRITE))?;
        Ok(())
    }
    pub fn remove(&self, id: &str) -> Result<bool> {
        if self.lock.is_none() {
            return Ok(false);
        }
        let Some(path) = self.record(id) else {
            return Ok(false);
        };
        match fs::remove_file(path) {
            Ok(()) => {
                self.sync().map_err(failed(&self.dir, WRITE))?;
                Ok(true)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(failed(&self.dir, WRITE)(e)),
        }
    }
    fn replace(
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
        if let Err(e) = result.and_then(|()| fs::rename(&tmp, path)) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        self.sync()
    }
    fn sync(&self) -> io::Result<()> {
        #[cfg(unix)]
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }
}

/// Why a stored record could not be read.
enum Unreadable {
    Missing,
    /// Another user could have written it.
    Exposed(Problem),
    Io(io::Error),
    /// A newer ob wrote it: its settings or its OBI are of a later version.
    Newer,
    Invalid,
}
impl Unreadable {
    fn reason(&self, path: &Path) -> String {
        match self {
            Self::Missing => format!("{} does not exist", shown(path)),
            Self::Exposed(problem) => problem.message.clone(),
            Self::Io(e) => format!("cannot read {}: {}", shown(path), crate::obi::reason(e)),
            Self::Newer => format!("{} was written by a newer ob", shown(path)),
            Self::Invalid => format!("{} is not a valid registration record", shown(path)),
        }
    }
}
const READ: &str = "read";
const WRITE: &str = "write";
/// A failure to read or write the store at `path`, in S4's form, with
/// where the directory came from when OB_CONFIG_DIR chose it.
fn failed<'a>(path: &'a Path, access: &'static str) -> impl FnOnce(io::Error) -> Problem + 'a {
    move |error| {
        let problem = trouble(format!(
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
fn shown(path: &Path) -> String {
    crate::text::visible(&path.to_string_lossy()).into_owned()
}

fn sequence(id: &str) -> Option<u64> {
    u64::from_str_radix(id.strip_prefix("d_")?, 16).ok()
}

#[cfg(test)]
#[test]
fn missing_configuration_names_the_private_store_override() {
    assert_eq!(
        state_dir_with(|_| None).unwrap_err(),
        "cannot locate the per-user config directory"
    );
}
