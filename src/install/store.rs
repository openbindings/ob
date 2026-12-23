//! A locked directory of registrations. Each record has a JSON metadata line,
//! then the original OBI bytes. One rename commits all fields of a registration.
use super::{
    Problem, Result,
    folder::{Folder, READ, Records, WRITE, shown},
    trouble,
};
use crate::storage::RecordVersion;
use openbindings::{ConformantDocument, JsonLimits};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::File,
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

static DELEGATES: Records = Records {
    folder: "delegates",
    named: "delegate registrations",
    made_when: "registers a delegate",
    code: "ERR_DELEGATE",
};
pub(super) struct Store {
    folder: Folder,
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
        let folder = Folder::of(&DELEGATES)?;
        let lock = if create || folder.exists()? {
            folder.make()?;
            Some(folder.lock(write)?)
        } else {
            None
        };
        Ok(Self { folder, lock })
    }
    fn record(&self, id: &str) -> Option<PathBuf> {
        let n = sequence(id)?;
        (id == format!("d_{n:04x}")).then(|| self.folder.dir.join(format!("{id}.obi")))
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
        let file = self.folder.open(path).map_err(Unreadable::Exposed)?;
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
        for item in self
            .folder
            .dir
            .read_dir()
            .map_err(self.folder.failed(&self.folder.dir, READ))?
        {
            let path = item
                .map_err(self.folder.failed(&self.folder.dir, READ))?
                .path();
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
        let counter = self.folder.dir.join("sequence");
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
        let previous = match self.folder.open(&counter)? {
            Ok(file) => {
                let mut text = String::new();
                file.take(21)
                    .read_to_string(&mut text)
                    .map_err(self.folder.failed(&counter, READ))?;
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
            Err(e) => return Err(self.folder.failed(&counter, READ)(e)),
        };
        let next = previous
            .checked_add(1)
            .ok_or_else(|| trouble(format!("registration IDs exhausted: {} has reached {}. This store cannot allocate another ID", shown(&counter), u64::MAX)).hint("use a different private OB_CONFIG_DIR to start a new registration store".into()))?;
        let id = format!("d_{next:04x}");
        let record = self.folder.dir.join(format!("{id}.obi"));
        if record
            .try_exists()
            .map_err(self.folder.failed(&self.folder.dir, READ))?
        {
            return Err(trouble(format!(
                "registration sequence conflicts with an existing ID: {} yields {id}, already held by {}",
                shown(&counter),
                shown(&record)
            )).hint("restore the sequence and its registrations from the same backup".into()));
        }
        self.folder
            .replace(&counter, |file| write!(file, "{next}"))
            .map_err(self.folder.failed(&self.folder.dir, WRITE))?;
        Ok(id)
    }
    pub fn save(&self, row: &Registration) -> Result<()> {
        let path = self
            .record(&row.id)
            .ok_or_else(|| trouble("invalid registration ID"))?;
        self.folder
            .replace(&path, |file| {
                serde_json::to_writer(&mut *file, &row.settings)?;
                file.write_all(b"\n")?;
                file.write_all(&row.document.as_bytes())
            })
            .map_err(self.folder.failed(&self.folder.dir, WRITE))?;
        Ok(())
    }
    pub fn remove(&self, id: &str) -> Result<bool> {
        if self.lock.is_none() {
            return Ok(false);
        }
        let Some(path) = self.record(id) else {
            return Ok(false);
        };
        self.folder.remove(&path)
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
