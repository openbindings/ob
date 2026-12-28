//! Where ob keeps registered interfaces: a file for each, named as the
//! interface is. Its first line holds the facts of the registration, and
//! the document's exact bytes follow, so one rename saves both and a list
//! reads no document. Writers take the folder's lock. Direct reads take none: a
//! call that stores a sign-in reads the interface while it holds the
//! context store's lock, and removing an interface takes the two locks the
//! other way around. So a reader on Windows looks again for a record that it does
//! not find ([REPLACED]). Only one that holds the lock beside other readers can be
//! sure that there is none ([Store::lock]): no system promises that a listing of a
//! folder has a file which is replaced meanwhile.
use super::{
    exposure::Exposure,
    former::Former,
    names,
    paths::Path,
    registration::{Origin, Registration, fingerprint},
};
use crate::{
    exit::Status,
    install::folder::{Folder, READ, Records, Unreadable, WRITE, shown},
    obi::Problem,
    storage::RecordVersion,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    path::PathBuf,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Problem>;
pub(super) type Record<T> = std::result::Result<T, Unreadable>;

static INTERFACES: Records = Records {
    folder: "interfaces",
    named: "registered interfaces",
    made_when: "registers an interface",
    code: super::CODE,
};
/// How long a reader looks again for a record that it does not find. Windows
/// takes the old name out of the folder before it puts the new one there
/// ([MS-FSA], FileRenameInformation), so while a record is replaced an open can
/// find none. Microsoft does not say for how long. Elsewhere there is one at
/// every moment.
const REPLACED: Duration = Duration::from_millis(if cfg!(windows) { 100 } else { 0 });
const PAUSE: Duration = Duration::from_millis(5);
/// More than the facts ob writes can take.
const FACTS: u64 = 1 << 20;

/// What ob keeps of an interface beside its document. Its commands stand
/// with the registration they lead to, so they change and go with it, and no
/// name has to find it.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Facts {
    #[serde(flatten)]
    pub registration: Registration,
    pub exposures: Vec<Exposure<Path>>,
}
/// The first line of a record. Whatever a later version changes, a record starts
/// with one line of JSON, of at most [FACTS] bytes, that gives its `version`, so
/// that an ob that does not know the version never takes the record for damaged.
#[derive(Serialize, Deserialize)]
struct Line<F> {
    version: RecordVersion,
    #[serde(flatten)]
    facts: F,
}

/// The paths that interfaces gave up, in a file of their own: no record of an
/// interface says it, and most of those interfaces are gone.
const FORMER: &str = "former-paths.json";
/// Far more than a person comes to. It keeps ob from reading a file without end,
/// and from writing one that it would not read whole.
const MOST_FORMER: u64 = 64 << 20;
#[derive(Serialize, Deserialize)]
struct Paths {
    paths: Vec<Former>,
}

/// What a record starts with. The fingerprint of the rest of its first line
/// follows, so that a changed letter of an ID, a path or an origin is damage
/// that ob sees, as one of the document is.
const CHECK: &str = "{\"check\":\"";
/// The facts of a first line, if they are those ob wrote.
fn checked(line: &[u8]) -> Option<Vec<u8>> {
    let rest = line.strip_prefix(CHECK.as_bytes())?;
    let end = rest.iter().position(|&byte| byte == b'"')?;
    let facts = rest[end..].strip_prefix(b"\",")?;
    let facts = [b"{", facts].concat();
    (fingerprint(&facts).as_bytes() == &rest[..end]).then_some(facts)
}

/// A first line of these facts, without its end.
fn written(facts: &impl Serialize) -> io::Result<Vec<u8>> {
    let version = RecordVersion;
    let line = serde_json::to_vec(&Line { version, facts })?;
    let check = fingerprint(&line);
    Ok([CHECK.as_bytes(), check.as_bytes(), b"\",", &line[1..]].concat())
}

/// The line, if a reader that takes `most` bytes gets it and its end.
fn bounded(line: Vec<u8>, most: u64) -> io::Result<Vec<u8>> {
    match (line.len() as u64) < most {
        true => Ok(line),
        false => Err(io::Error::other(
            "it would hold more old paths than ob reads",
        )),
    }
}

/// Whether a newer ob wrote this first line. One whose check holds for this
/// ob's own version is this ob's, with damage to the version.
fn newer(line: &[u8]) -> bool {
    let its_own = || {
        let line = std::str::from_utf8(line).ok()?;
        let (before, rest) = line.split_once("\"version\":")?;
        let (_, after) = rest.split_once(',')?;
        checked(format!("{before}\"version\":1,{after}").as_bytes())
    };
    crate::storage::newer(line) && its_own().is_none()
}

/// Its folder, and how long it looks again for a record it does not find: not
/// at all for a writer, since no other ob replaces one then.
pub(super) struct Store(Folder, Duration);
/// The store, held against every other writer.
pub(super) struct Writing {
    store: Store,
    _lock: File,
}

impl Store {
    /// The store to read; None where ob has kept no interface.
    pub fn read() -> Result<Option<Self>> {
        let folder = Folder::of(&INTERFACES)?;
        if !folder.exists()? {
            return Ok(None);
        }
        folder.check()?;
        Ok(Some(Self(folder, REPLACED)))
    }
    /// Keeps every writer out until it is dropped. Not for who holds the context
    /// store's lock.
    pub fn lock(&self) -> Result<File> {
        self.0.lock(false)
    }
    pub fn for_change() -> Result<Self> {
        let folder = Folder::of(&INTERFACES)?;
        folder.make()?;
        Ok(Self(folder, Duration::ZERO))
    }
    pub fn write() -> Result<Writing> {
        let store = Self::for_change()?;
        let lock = store.0.lock(true)?;
        Ok(Writing { store, _lock: lock })
    }
    pub fn path(&self, name: &str) -> PathBuf {
        self.0.dir.join(format!("{name}.obi"))
    }
    /// Opens a record. None is there only if no look finds one.
    fn open(&self, name: &str) -> Result<io::Result<File>> {
        let (path, began) = (self.path(name), Instant::now());
        loop {
            match self.0.open(&path)? {
                Err(e) if e.kind() == io::ErrorKind::NotFound && began.elapsed() < self.1 => {
                    std::thread::sleep(PAUSE);
                }
                file => return Ok(file),
            }
        }
    }
    /// The paths that interfaces gave up, for a writer.
    pub fn former(&self) -> Record<Vec<Former>> {
        let file = (self.0.open(&self.former_paths())).map_err(Unreadable::Exposed)?;
        let file = match file {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            file => file.map_err(Unreadable::Io)?,
        };
        let mut line = Vec::new();
        (file.take(MOST_FORMER).read_to_end(&mut line)).map_err(Unreadable::Io)?;
        line.pop_if(|end| *end == b'\n');
        if newer(&line) {
            return Err(Unreadable::Newer);
        }
        checked(&line)
            .and_then(|line| serde_json::from_slice::<Line<Paths>>(&line).ok())
            .map(|line| line.facts.paths)
            .ok_or(Unreadable::Invalid)
    }
    pub fn former_paths(&self) -> PathBuf {
        self.0.dir.join(FORMER)
    }
    /// Whether the name is taken. Only a writer can be sure that it is not.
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
        let (facts, bytes) = self.followed(name, crate::document_limits::BYTES as u64 + 1)?;
        if !facts.registration.is_of(&bytes) {
            return Err(Unreadable::Invalid);
        }
        Ok((facts, bytes))
    }
    /// The facts of one registration and all that follows them, which may no
    /// longer be its document: for a change of the facts alone.
    pub fn whatever_follows(&self, name: &str) -> Record<(Facts, Vec<u8>)> {
        self.followed(name, u64::MAX)
    }
    fn followed(&self, name: &str, limit: u64) -> Record<(Facts, Vec<u8>)> {
        let (facts, rest) = self.opened(name)?;
        let mut bytes = Vec::new();
        (rest.take(limit).read_to_end(&mut bytes)).map_err(Unreadable::Io)?;
        Ok((facts, bytes))
    }
    /// The ID a record gives, whatever else in it is damaged. It says which
    /// stored sign-ins are meant, and not that the record may use them.
    pub fn id(&self, name: &str) -> Record<Option<String>> {
        Ok(self.identity(name)?.map(|(id, _)| id))
    }
    /// The same ID, and the origin that stands beside it, if one can be read.
    pub fn identity(&self, name: &str) -> Record<Option<(String, Option<Origin>)>> {
        #[derive(Deserialize)]
        struct Identified {
            id: String,
            origin: Option<serde_json::Value>,
        }
        let (line, _) = self.line(name)?;
        let found = serde_json::from_slice::<Identified>(&line).ok();
        Ok(found
            .filter(|its| its.id.len() == 32 && its.id.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(|its| {
                (
                    its.id,
                    its.origin.and_then(|it| serde_json::from_value(it).ok()),
                )
            }))
    }
    /// Another registration whose record gives the same ID, as a copy of the
    /// file does.
    pub fn twin(&self, name: &str, id: &str) -> Result<Option<String>> {
        let same =
            |other: &String| other != name && matches!(self.id(other), Ok(Some(its)) if its == id);
        Ok(self.names(|_| ())?.into_iter().find(same))
    }
    /// What ob says of a folder, a link or the like where a registration's file
    /// belongs. ob made none of these, so it neither follows nor removes them.
    fn misplaced(&self, name: &str) -> Option<Problem> {
        let path = self.path(name);
        let found = std::fs::symlink_metadata(&path).ok()?.file_type();
        let what = if found.is_file() {
            return None;
        } else if found.is_symlink() {
            "a link"
        } else if found.is_dir() {
            "a folder"
        } else {
            "something that is no file"
        };
        let message = format!(
            "{what} lies at {}, where ob keeps the registration in a file",
            shown(&path)
        );
        Some(
            Problem::new(Status::Trouble, super::CODE, message)
                .hint(format!("ob leaves it alone. {}", self.aside(name)?)),
        )
    }
    /// How a person moves away what lies where a registration's file belongs.
    pub fn aside(&self, name: &str) -> Option<String> {
        let path = self.path(name);
        // ob lists nothing of another extension.
        let aside = (1..)
            .map(|count: u32| path.with_extension(format!("aside-{count}")))
            .find(|aside| std::fs::symlink_metadata(aside).is_err())?;
        let quoted =
            |path: &std::path::Path| crate::text::shell(&path.to_string_lossy()).into_owned();
        Some(format!(
            "mv {} {} moves it aside; then run the command again",
            quoted(&path),
            quoted(&aside)
        ))
    }
    /// Whether a damaged record is of a document that a person registered, as
    /// far as its origin can be read. One of ob's own says twice that it is, and
    /// a person's never does, so one damaged place leaves no doubt. None where
    /// it says neither, as one cut off before its origin does. What ob cannot
    /// open counts as a person's.
    pub fn is_a_persons(&self, name: &str) -> Option<bool> {
        let mut start = Vec::new();
        let read = (self.open(name).ok())
            .and_then(|file| file.ok()?.take(FACTS).read_to_end(&mut start).ok());
        if read.is_none() {
            return Some(true);
        }
        let start: String = (String::from_utf8_lossy(&start).chars())
            .filter(|character| !character.is_whitespace())
            .collect();
        // Damage can end the line early, or take the name of one of the two
        // facts after the origin. What the document says is never asked.
        let after = ["\"digest\":", "\"registered\":"];
        let end = after.iter().filter_map(|fact| start.find(fact)).min();
        let facts = &start[..end.unwrap_or(start.len())];
        let says = |any: &[&str]| any.iter().any(|part| facts.contains(part));
        if says(&["\"type\":\"bundled\"", "\"distribution\":"]) {
            return Some(false);
        }
        says(&["\"origin\":{", "\"type\":\"", "\"location\":\""]).then_some(true)
    }
    /// The first line, without its end, and what follows it.
    fn line(&self, name: &str) -> Record<(Vec<u8>, BufReader<File>)> {
        let exposed = |problem| Unreadable::Exposed(self.misplaced(name).unwrap_or(problem));
        let file = (self.open(name).map_err(exposed)?).map_err(|e| {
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
        if line.pop_if(|end| *end == b'\n').is_some() {
            return Ok((line, file));
        }
        Err(match newer(&line) {
            true => Unreadable::Newer,
            false => Unreadable::Invalid,
        })
    }
    fn opened(&self, name: &str) -> Record<(Facts, BufReader<File>)> {
        let (line, file) = self.line(name)?;
        if newer(&line) {
            return Err(Unreadable::Newer);
        }
        checked(&line)
            .and_then(|line| serde_json::from_slice::<Line<Facts>>(&line).ok())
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
    /// is no registration ob made. A reader that looks again for a record lists
    /// the folder twice, since one listing could be of the moment without it.
    fn names(&self, other: impl FnMut(PathBuf)) -> Result<Vec<String>> {
        let looks = if self.1.is_zero() { 1 } else { 2 };
        named((0..looks).map(|_| self.listed()), other)
    }
    fn listed(&self) -> Result<Vec<PathBuf>> {
        let files = (self.0.dir.read_dir()).and_then(|items| {
            items
                .map(|item| Ok(item?.path()))
                .collect::<io::Result<_>>()
        });
        files.map_err(self.0.failed(&self.0.dir, READ))
    }
}
/// The names that any of the listings has. `other` gets the files of the first.
fn named(
    listings: impl Iterator<Item = Result<Vec<PathBuf>>>,
    mut other: impl FnMut(PathBuf),
) -> Result<Vec<String>> {
    let mut found = BTreeSet::new();
    for (look, files) in listings.enumerate() {
        for path in files? {
            if path.extension().is_none_or(|extension| extension != "obi") {
                continue;
            }
            let name = path.file_stem().and_then(|name| name.to_str());
            match name.filter(|name| names::shaped(name)).map(str::to_owned) {
                Some(name) => _ = found.insert(name),
                None if look == 0 => other(path),
                None => {}
            }
        }
    }
    Ok(found.into_iter().collect())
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
                file.write_all(&written(facts)?)?;
                file.write_all(b"\n")?;
                file.write_all(document)
            })
            .map_err(folder.failed(&folder.dir, WRITE))
    }
    pub fn save_former(&self, paths: Vec<Former>) -> Result<()> {
        let folder = &self.store.0;
        let path = self.former_paths();
        if paths.is_empty() {
            return folder.remove(&path).map(drop);
        }
        folder
            .replace(&path, |file| {
                file.write_all(&bounded(written(&Paths { paths })?, MOST_FORMER)?)?;
                file.write_all(b"\n")
            })
            .map_err(folder.failed(&path, WRITE))
    }
    /// Keeps the file of a registration ob cannot read under another name as
    /// well, beside the one that is about to take its place.
    pub fn set_aside(&self, name: &str) -> Result<PathBuf> {
        let path = self.path(name);
        let mut count = 1;
        loop {
            // ob lists no file of another extension.
            let aside = path.with_extension(format!("damaged-{count}"));
            if std::fs::symlink_metadata(&aside).is_ok() {
                count += 1;
                continue;
            }
            // Some file systems have no links. No other ob writes here now.
            return (std::fs::hard_link(&path, &aside))
                .or_else(|_| std::fs::copy(&path, &aside).map(|_| ()))
                .map_err(self.store.0.failed(&aside, WRITE))
                .map(|()| aside.clone());
        }
    }
    pub fn remove(&self, name: &str) -> Result<bool> {
        self.store.0.remove(&self.path(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With its line end the longest line is what a reader takes whole.
    #[test]
    fn no_line_is_written_that_a_reader_would_cut() {
        assert_eq!(bounded(vec![b'x'; 7], 8).unwrap().len(), 7);
        assert!(bounded(vec![b'x'; 8], 8).is_err());
    }

    /// A store in a new folder, whose readers look again for this long.
    fn store(folder: &tempfile::TempDir, again: Duration) -> Store {
        let folder = Folder::at(folder.path().join("interfaces"), &INTERFACES);
        folder.make().ok().unwrap();
        Store(folder, again)
    }

    /// A record that is not there at the first look, as while Windows replaces
    /// it, is not missing.
    #[test]
    fn a_record_that_comes_back_at_once_is_not_missing() {
        let folder = tempfile::tempdir().unwrap();
        let store = store(&folder, Duration::from_secs(20));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(50));
                (store
                    .0
                    .replace(&store.path("acme"), |file| file.write_all(b"text\n")))
                .unwrap();
            });
            assert!(store.line("acme").is_ok_and(|(line, _)| line == b"text"));
        });
        let writer = Store(store.0, Duration::ZERO);
        assert!(matches!(writer.line("other"), Err(Unreadable::Missing)));

        let file = |name: &str| writer.0.dir.join(name);
        let looks = [
            vec![file("b.obi"), file("X.obi")],
            vec![file("a.obi"), file("X.obi")],
        ];
        let mut others = vec![];
        let names = named(looks.into_iter().map(Ok), |path| others.push(path));
        assert_eq!(names.ok().unwrap(), ["a", "b"]);
        assert_eq!(others, [file("X.obi")]);
    }

    /// A reader finds a record at every moment while it is replaced. What one
    /// look alone gives is written to the log of the run.
    #[test]
    fn a_record_that_is_replaced_all_the_time_is_never_missing() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let folder = tempfile::tempdir().unwrap();
        let store = store(&folder, REPLACED);
        let path = store.path("acme");
        (store.0.replace(&path, |file| file.write_all(b"text\n"))).unwrap();
        // As fast as it can, so not by `replace`, which waits for the disk.
        let next = path.with_extension("next");
        let writer = store.0.lock(true).unwrap();
        writer.unlock().unwrap();
        let replace = || {
            std::fs::copy(&path, &next)?;
            writer.lock()?;
            let result = std::fs::rename(&next, &path);
            writer.unlock()?;
            result
        };
        let (done, began) = (AtomicBool::new(false), Instant::now());
        let mut replaced = 0;
        let (mut looks, mut unopened, mut unlisted) = (0, 0, 0);
        let (mut missing, mut left_out, mut refused) = (0, 0, 0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    // Who looks at the file can be in the way on Windows.
                    replaced += usize::from(replace().is_ok());
                }
            });
            while began.elapsed() < Duration::from_secs(5) {
                looks += 1;
                let opened = File::open(&path);
                unopened += usize::from(opened.is_err_and(|e| e.kind() == io::ErrorKind::NotFound));
                let listed = store.listed().is_ok_and(|files| files.contains(&path));
                unlisted += usize::from(!listed);
                match store.line("acme") {
                    Err(Unreadable::Missing) => missing += 1,
                    Err(_) => refused += 1,
                    Ok(_) => {}
                }
                let Ok(_lock) = store.lock() else {
                    refused += 1;
                    break;
                };
                let names = store.names(|_| ());
                left_out += usize::from(!names.is_ok_and(|names| names == ["acme"]));
            }
            done.store(true, Ordering::Relaxed);
        });
        // Not by a macro, whose words a test that passes keeps to itself.
        let _ = writeln!(
            io::stderr(),
            "a record replaced {replaced} times, {looks} looks of each kind: one open found none {unopened} times, one listing {unlisted}; ob's open {missing}, ob's listing {left_out}; refused otherwise {refused}"
        );
        assert_eq!((missing, refused), (0, 0));
        assert_eq!(left_out, 0);
        assert!(looks > 0 && replaced > 0);
    }

    /// Who mistypes a name does not wait long for the answer.
    #[test]
    fn a_name_that_is_not_there_is_soon_missing() {
        let folder = tempfile::tempdir().unwrap();
        let store = store(&folder, REPLACED);
        let began = Instant::now();
        assert!(matches!(store.line("acme"), Err(Unreadable::Missing)));
        let took = began.elapsed();
        assert!(
            took >= REPLACED && took < Duration::from_secs(5),
            "{took:?}"
        );
    }
}
