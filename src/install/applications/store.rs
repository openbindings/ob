//! Where ob keeps registered applications: a file for each, named as the
//! application is. Its first line holds the facts of the registration, and
//! the document's exact bytes follow, so one rename saves both and a list
//! reads no document. Writers take the folder's lock. Readers take none: a
//! call that stores a sign-in reads the application while it holds the
//! context store's lock, and removing an application takes the two locks the
//! other way around.
use super::{exposure::Exposure, names, paths::Path, registration::Registration};
use crate::{
    install::folder::{Folder, READ, Records, Unreadable, WRITE},
    obi::Problem,
    storage::RecordVersion,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    path::PathBuf,
};

type Result<T> = std::result::Result<T, Problem>;
type Record<T> = std::result::Result<T, Unreadable>;

static APPLICATIONS: Records = Records {
    folder: "applications",
    named: "registered applications",
    made_when: "registers an application",
    code: super::CODE,
};
/// More than the facts ob writes can take.
const FACTS: u64 = 1 << 20;

/// What ob keeps of an application beside its document. Its commands stand
/// with the registration they lead to, so they change and go with it, and no
/// name has to find it.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Facts {
    #[serde(flatten)]
    pub registration: Registration,
    pub exposures: Vec<Exposure<Path>>,
}
#[derive(Serialize, Deserialize)]
struct Line<F> {
    version: RecordVersion,
    #[serde(flatten)]
    facts: F,
}

pub(super) struct Store(Folder);
/// The store, held against every other writer.
pub(super) struct Writing {
    store: Store,
    _lock: File,
}

impl Store {
    /// The store to read; None where ob has kept no application.
    pub fn read() -> Result<Option<Self>> {
        let folder = Folder::of(&APPLICATIONS)?;
        if !folder.exists()? {
            return Ok(None);
        }
        folder.check()?;
        Ok(Some(Self(folder)))
    }
    pub fn write() -> Result<Writing> {
        let folder = Folder::of(&APPLICATIONS)?;
        folder.make()?;
        let lock = folder.lock(true)?;
        Ok(Writing {
            store: Self(folder),
            _lock: lock,
        })
    }
    pub fn path(&self, name: &str) -> PathBuf {
        self.0.dir.join(format!("{name}.obi"))
    }
    pub fn holds(&self, name: &str) -> Result<bool> {
        let path = self.path(name);
        match std::fs::symlink_metadata(&path) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(self.0.failed(&path, READ)(e)),
        }
    }
    /// The facts of one registration, without its document.
    pub fn facts(&self, name: &str) -> Record<Facts> {
        Ok(self.opened(name)?.0)
    }
    /// The facts of one registration and its document's exact bytes.
    pub fn document(&self, name: &str) -> Record<(Facts, Vec<u8>)> {
        let (facts, rest) = self.opened(name)?;
        let mut bytes = Vec::new();
        rest.take(crate::document_limits::BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(Unreadable::Io)?;
        if !facts.registration.is_of(&bytes) {
            return Err(Unreadable::Invalid);
        }
        Ok((facts, bytes))
    }
    fn opened(&self, name: &str) -> Record<(Facts, BufReader<File>)> {
        let file = (self.0.open(&self.path(name)).map_err(Unreadable::Exposed)?).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                Unreadable::Missing
            } else {
                Unreadable::Io(e)
            }
        })?;
        let mut file = BufReader::new(file);
        let mut line = Vec::new();
        ((&mut file).take(FACTS))
            .read_until(b'\n', &mut line)
            .map_err(Unreadable::Io)?;
        if line.pop() != Some(b'\n') {
            return Err(Unreadable::Invalid);
        }
        if crate::storage::newer(&line) {
            return Err(Unreadable::Newer);
        }
        (serde_json::from_slice::<Line<Facts>>(&line).ok())
            .map(|line| line.facts)
            // A copy under another name would share the other's sign-ins.
            .filter(|facts| facts.registration.name == name)
            .map(|facts| (facts, file))
            .ok_or(Unreadable::Invalid)
    }
    /// Each registration's name, in order, and its facts or why they cannot
    /// be read.
    pub fn all(&self, other: impl FnMut(PathBuf)) -> Result<Vec<(String, Record<Facts>)>> {
        let mut all = Vec::new();
        for name in self.names(other)? {
            match self.facts(&name) {
                // Removed since the folder was read.
                Err(Unreadable::Missing) => {}
                facts => all.push((name, facts)),
            }
        }
        Ok(all)
    }
    /// The registrations' names, in order. `other` gets each file there that
    /// is no registration ob made.
    fn names(&self, mut other: impl FnMut(PathBuf)) -> Result<Vec<String>> {
        let failed = || self.0.failed(&self.0.dir, READ);
        let mut found = Vec::new();
        for item in self.0.dir.read_dir().map_err(failed())? {
            let path = item.map_err(failed())?.path();
            if path.extension().is_none_or(|extension| extension != "obi") {
                continue;
            }
            let name = path.file_stem().and_then(|name| name.to_str());
            match name.filter(|name| names::shaped(name)).map(str::to_owned) {
                Some(name) => found.push(name),
                None => other(path),
            }
        }
        found.sort();
        Ok(found)
    }
}
impl std::ops::Deref for Writing {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.store
    }
}
impl Writing {
    pub fn save(&self, facts: &Facts, document: &[u8]) -> Result<()> {
        let folder = &self.store.0;
        folder
            .replace(&self.path(&facts.registration.name), |file| {
                let version = RecordVersion;
                serde_json::to_writer(&mut *file, &Line { version, facts })?;
                file.write_all(b"\n")?;
                file.write_all(document)
            })
            .map_err(folder.failed(&folder.dir, WRITE))
    }
    /// Keeps the file of a registration ob cannot read under another name as
    /// well, beside the one that is about to take its place.
    pub fn set_aside(&self, name: &str) -> Result<PathBuf> {
        let path = self.path(name);
        let mut count = 1;
        loop {
            // ob lists no file of another extension.
            let aside = path.with_extension(format!("damaged-{count}"));
            match std::fs::hard_link(&path, &aside) {
                Ok(()) => return Ok(aside),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => count += 1,
                Err(e) => return Err(self.store.0.failed(&aside, WRITE)(e)),
            }
        }
    }
    pub fn remove(&self, name: &str) -> Result<bool> {
        self.store.0.remove(&self.path(name))
    }
}
