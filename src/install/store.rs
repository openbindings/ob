//! A locked directory of registrations. Each record has a JSON metadata line,
//! then the original OBI bytes. One rename commits all fields of a registration.
use super::{Problem, Result, trouble};
use openbindings::{ConformantDocument, JsonLimits, validate_document};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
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
        let name = self.name();
        self.document.version().map_or_else(
            || name.clone(),
            |v| format!("{name} {}", crate::text::visible(v)),
        )
    }
    pub(super) fn name(&self) -> String {
        crate::text::visible(self.document.name().unwrap_or("(unnamed)")).into_owned()
    }
}

fn directory() -> Result<PathBuf> {
    let var = |name| {
        env::var_os(name)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    };
    let base = var("OB_CONFIG_DIR")
        .or_else(|| {
            if cfg!(windows) {
                var("APPDATA").map(|d| d.join("ob"))
            } else if let Some(dir) = var("XDG_CONFIG_HOME").filter(|p| p.is_absolute()) {
                Some(dir.join("ob"))
            } else if cfg!(target_os = "macos") {
                var("HOME").map(|d| d.join("Library/Application Support/ob"))
            } else {
                var("HOME").map(|d| d.join(".config/ob"))
            }
        })
        .ok_or_else(|| trouble("cannot locate the per-user config directory; set OB_CONFIG_DIR"))?;
    Ok(base.join("delegates"))
}

fn private_file(path: &Path, fresh: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(true)
        .create_new(fresh);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(path)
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
        if !create && !dir.try_exists()? {
            return Ok(Self { dir, lock: None });
        }
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(&dir)?;
        let path = dir.join("lock");
        let lock = if write {
            private_file(&path, false)?
        } else {
            match File::open(&path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => private_file(&path, false)?,
                other => other?,
            }
        };
        if write {
            lock.lock()?;
        } else {
            lock.lock_shared()?;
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
    pub fn require(&self, id: &str) -> Result<PathBuf> {
        self.record(id)
            .filter(|_| self.lock.is_some())
            .ok_or_else(|| Self::unknown(id))
    }
    fn unknown(id: &str) -> Problem {
        trouble(format!(
            "no registration with ID {}",
            crate::text::visible(id)
        ))
    }
    pub fn get(&self, id: &str) -> Result<Registration> {
        let path = self.require(id)?;
        self.load(id, &path).map_err(|failure| match failure {
            Unreadable::Missing => Self::unknown(id),
            other => trouble(format!(
                "cannot read registration {id}: {}",
                other.reason(&path)
            ))
            .hint(format!("ob delegate remove {id} removes it")),
        })
    }
    /// A registration to list. One that cannot be read is skipped with a
    /// warning naming its file and the command that removes it: it must not
    /// stop every other registration from being listed or asked.
    pub fn listed(&self, id: &str, warnings: &mut Vec<String>) -> Option<Registration> {
        let path = self.record(id)?;
        match self.load(id, &path) {
            Ok(row) => Some(row),
            Err(Unreadable::Missing) => None,
            Err(failure) => {
                warnings.push(format!(
                    "skipped registration {id}: {}; ob delegate remove {id} removes it",
                    failure.reason(&path)
                ));
                None
            }
        }
    }
    fn load(&self, id: &str, path: &Path) -> std::result::Result<Registration, Unreadable> {
        let file = File::open(path).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                Unreadable::Missing
            } else {
                Unreadable::Io(e)
            }
        })?;
        let limit = JsonLimits::default().max_bytes;
        let mut bytes = Vec::new();
        file.take((2 * limit + 2) as u64)
            .read_to_end(&mut bytes)
            .map_err(Unreadable::Io)?;
        let (head, body) = bytes.split_at(
            bytes
                .iter()
                .position(|b| *b == b'\n')
                .ok_or(Unreadable::Invalid)?,
        );
        if head.len() > limit || body.len() > limit + 1 {
            return Err(Unreadable::Invalid);
        }
        let settings: Settings = serde_json::from_slice(head).map_err(|_| Unreadable::Invalid)?;
        settings.validate().map_err(|_| Unreadable::Invalid)?;
        let document = validate_document(&body[1..])
            .ok()
            .and_then(|v| v.conformant())
            .ok_or(Unreadable::Invalid)?;
        Ok(Registration {
            id: id.to_owned(),
            settings,
            document,
        })
    }
    /// The registration IDs in sequence order. A file that only looks like a
    /// record, by its extension, is ignored with a warning naming it.
    pub fn scan(&self, warnings: &mut Vec<String>) -> Result<Vec<String>> {
        if self.lock.is_none() {
            return Ok(Vec::new());
        }
        let mut ids = Vec::new();
        let mut budget = super::SnapshotBudget::default();
        for item in self.dir.read_dir()? {
            let path = item?.path();
            if path.extension().is_some_and(|s| s == "obi") {
                let Some(id) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| self.record(s).is_some())
                else {
                    warnings.push(format!(
                        "ignored {}: its name is not a registration ID, so ob did not write it",
                        shown(&path)
                    ));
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
        let previous = match File::open(&counter) {
            Ok(file) => {
                let mut text = String::new();
                file.take(21).read_to_string(&mut text)?;
                if text.len() > 20 {
                    return Err(trouble("invalid registration sequence"));
                }
                text.parse::<u64>()
                    .map_err(|_| trouble("invalid registration sequence"))?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !self.ids()?.is_empty() {
                    return Err(trouble(
                        "registration sequence is missing from the existing store",
                    ));
                }
                0
            }
            Err(e) => return Err(e.into()),
        };
        let next = previous
            .checked_add(1)
            .ok_or_else(|| trouble("registration IDs exhausted"))?;
        let id = format!("d_{next:04x}");
        if self.dir.join(format!("{id}.obi")).try_exists()? {
            return Err(trouble(
                "registration sequence conflicts with an existing ID",
            ));
        }
        self.replace(&counter, |file| write!(file, "{next}"))?;
        Ok(id)
    }
    pub fn save(&self, row: &Registration) -> Result<()> {
        let path = self
            .record(&row.id)
            .ok_or_else(|| trouble("invalid registration ID"))?;
        self.replace(&path, |file| {
            serde_json::to_writer(&mut *file, &row.settings)?;
            file.write_all(b"\n")?;
            file.write_all(row.document.as_bytes())
        })?;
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
                self.sync()?;
                Ok(true)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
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
    Io(io::Error),
    Invalid,
}
impl Unreadable {
    fn reason(&self, path: &Path) -> String {
        match self {
            Self::Missing => format!("{} does not exist", shown(path)),
            Self::Io(e) => format!("cannot read {}: {}", shown(path), crate::obi::reason(e)),
            Self::Invalid => format!("{} is not a valid registration record", shown(path)),
        }
    }
}
fn shown(path: &Path) -> String {
    crate::text::visible(&path.to_string_lossy()).into_owned()
}

fn sequence(id: &str) -> Option<u64> {
    u64::from_str_radix(id.strip_prefix("d_")?, 16).ok()
}
