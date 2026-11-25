//! One private record per document and source key. The entry inside the
//! record must also match before a caller may use the context.
use super::credentials::Backend;
use super::*;
use openbindings::{JsonValue, Source};
use openbindings_context::Context;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::{
    fs::{self, File, OpenOptions},
    path::{Component, Path, PathBuf},
};

#[derive(Deserialize, Serialize)]
struct Record {
    pub document: String,
    pub source: String,
    pub kind: String,
    pub data: Option<String>,
    context: String,
}
impl Record {
    pub fn context(&self) -> Result<Context> {
        context::parse(self.context.as_bytes()).map_err(|_| damaged())
    }
}
pub(crate) struct Key {
    pub document: String,
    pub source: String,
    pub kind: String,
    pub data: Option<String>,
}
impl Key {
    pub fn from_source(doc: &str, source: &Source) -> Result<Self> {
        Self::new(
            doc,
            source.key(),
            source.kind(),
            source.data().as_ref().map(openbindings::JsonValue::view),
        )
    }
    pub fn new(
        doc: &str,
        source: &str,
        kind: &str,
        data: Option<openbindings::JsonRef<'_>>,
    ) -> Result<Self> {
        Ok(Self {
            document: document_name(doc)?,
            source: source.into(),
            kind: kind.into(),
            data: data.map(|v| v.text().into()),
        })
    }
    /// Whether two keys name one entry: the same document and source, and
    /// the same kind and data.
    pub fn same_entry(&self, other: &Key) -> bool {
        self.document == other.document
            && self.source == other.source
            && self.kind == other.kind
            && same_data(self.data.as_deref(), other.data.as_deref())
    }
    fn matches(&self, record: &Record) -> bool {
        self.document == record.document
            && self.source == record.source
            && self.kind == record.kind
            && same_data(self.data.as_deref(), record.data.as_deref())
    }
}
/// Data is compared as JSON values, as the SDK compares them, so reformatting
/// a document keeps its context; absent data stays distinct from null.
fn same_data(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a == b
                || matches!((JsonValue::parse(a), JsonValue::parse(b)),
                    (Ok(a), Ok(b)) if a.semantic_eq(&b) == Some(true))
        }
        _ => false,
    }
}
/// What storing changed, by member name, never by value.
#[derive(Default)]
pub(crate) struct Stored {
    pub changed: bool,
    /// Members stored before that hold the same value after: ones a merge
    /// left alone, and ones given again unchanged. The summary is computed
    /// against what was stored, so one end state reads one way however it
    /// was reached.
    pub kept: Vec<String>,
    /// Members stored before that now hold another value.
    pub replaced: Vec<String>,
    /// Members the object adds to what was stored before.
    pub added: Vec<String>,
    /// Members stored before that a whole new object no longer has.
    pub removed: Vec<String>,
    /// What was stored belonged to an earlier kind or data of the source,
    /// so none of it was kept.
    pub earlier: bool,
}
/// What the store holds for a document and source.
pub(crate) enum Lookup {
    Found(Context),
    /// A record acquired for an earlier kind or data of the source.
    OtherEntry,
    Absent,
}
/// The document's key: its URL in one spelling, or its absolute path with
/// `.` and `..` resolved by name, so each spelling of one document finds the
/// same record.
pub(super) fn document_name(name: &str) -> Result<String> {
    if name == "-" {
        return Err(Error::usage(
            "a document from standard input has no context store key",
        ));
    }
    if obi::is_url(name) {
        return fetch::document_key(name);
    }
    let mut path = PathBuf::new();
    for part in std::path::absolute(name)?.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                path.pop();
            }
            part => path.push(part),
        }
    }
    path.into_os_string()
        .into_string()
        .map_err(|_| Error::usage("the absolute document path is not UTF-8"))
}
const READ: &str = "read";
const WRITE: &str = "write";
/// A failure to read or write the store at `path`, in STYLE S4's form, with
/// where the directory came from when OB_CONFIG_DIR chose it, as the
/// delegate store says it.
fn failed<'a>(path: &'a Path, access: &'static str) -> impl FnOnce(io::Error) -> Error + 'a {
    move |error| {
        let shown = |p: &Path| text::visible(&p.to_string_lossy()).into_owned();
        let err = Error::usage(format!(
            "cannot {access} {}: {}",
            shown(path),
            obi::reason(&error)
        ));
        match crate::install::state_dir() {
            Ok((base, true)) => err.hint(format!(
                "OB_CONFIG_DIR chose {}; point it at a directory ob can {access}",
                shown(&base)
            )),
            _ => err,
        }
    }
}
fn damaged() -> Error {
    Error::usage("cannot read the stored context record")
}
fn record_id(document: &str, source: &str) -> String {
    let mut hash = Sha256::new();
    hash.update((document.len() as u64).to_be_bytes());
    hash.update(document.as_bytes());
    hash.update(source.as_bytes());
    format!("{:x}", hash.finalize())
}
pub(crate) struct Store {
    dir: PathBuf,
    forced_files: bool,
}
impl Store {
    pub fn configured() -> Result<Self> {
        // One base for all per-user state, shared with delegate registrations.
        let (root, forced_files) = crate::install::state_dir().map_err(Error::usage)?;
        Ok(Self {
            dir: root.join("contexts"),
            forced_files,
        })
    }
    fn lock(&self, create: bool) -> Result<Option<File>> {
        let access = if create { WRITE } else { READ };
        if create {
            private_dir(&self.dir)?;
        }
        if !create && !self.dir.try_exists().map_err(failed(&self.dir, READ))? {
            return Ok(None);
        }
        check_private(
            &fs::symlink_metadata(&self.dir).map_err(failed(&self.dir, access))?,
            &self.dir,
            true,
        )?;
        #[cfg(windows)]
        windows::verify_private(&wide_path(&self.dir))?;
        let mut options = OpenOptions::new();
        options.create(true).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
        }
        #[cfg(windows)]
        no_reparse(&mut options);
        let lock = self.dir.join(".lock");
        let file = options.open(&lock).map_err(failed(&self.dir, access))?;
        #[cfg(windows)]
        windows::verify_private(&wide_path(&lock))?;
        check_private(
            &file.metadata().map_err(failed(&self.dir, access))?,
            &lock,
            false,
        )?;
        file.lock().map_err(failed(&self.dir, access))?;
        Ok(Some(file))
    }

    fn record_file(&self, id: &str) -> Result<Option<(Backend, Vec<u8>)>> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
            );
        }
        #[cfg(windows)]
        no_reparse(&mut options);
        let path = self.dir.join(id);
        let file = match options.open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failed(&path, READ)(e)),
        };
        let meta = file.metadata().map_err(failed(&path, READ))?;
        check_private(&meta, &path, false)?;
        #[cfg(windows)]
        windows::verify_private(&wide_path(&path))?;
        // A source entry can occupy one full admitted document, and context
        // one full admitted JSON value. A JSON string escapes at most 6:1.
        let limit = openbindings::JsonLimits::default().max_bytes as u64 * 12 + 65536;
        if meta.len() > limit {
            return Err(damaged());
        }
        let mut bytes = vec![];
        file.take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(failed(&path, READ))?;
        if bytes.len() as u64 > limit {
            return Err(damaged());
        }
        let backend = Backend::from_marker(&bytes)?;
        if self.forced_files && backend != Backend::Files {
            return Err(Error::usage(
                "OB_CONFIG_DIR contains a system credential marker; choose a plain-file store",
            ));
        }
        Ok(Some((backend, bytes)))
    }
    fn read(&self, id: &str) -> Result<Option<Record>> {
        let Some((backend, bytes)) = self.record_file(id)? else {
            return Ok(None);
        };
        self.decode(id, backend, bytes)
    }
    fn decode(&self, id: &str, backend: Backend, bytes: Vec<u8>) -> Result<Option<Record>> {
        let bytes = if backend == Backend::Files {
            bytes
        } else if let Some(bytes) = backend.read(id)? {
            bytes
        } else {
            return Ok(None);
        };
        let record: Record = serde_json::from_slice(&bytes).map_err(|_| damaged())?;
        if id != record_id(&record.document, &record.source) {
            return Err(damaged());
        }
        Ok(Some(record))
    }
    pub fn get(&self, key: &Key) -> Result<Option<Context>> {
        Ok(match self.lookup(key)? {
            Lookup::Found(context) => Some(context),
            Lookup::OtherEntry | Lookup::Absent => None,
        })
    }
    pub fn lookup(&self, key: &Key) -> Result<Lookup> {
        let Some(_lock) = self.lock(false)? else {
            return Ok(Lookup::Absent);
        };
        Ok(match self.read(&record_id(&key.document, &key.source))? {
            Some(r) if key.matches(&r) => Lookup::Found(r.context()?),
            Some(_) => Lookup::OtherEntry,
            None => Lookup::Absent,
        })
    }
    /// The record stored for a document and source, whichever entry it was
    /// stored for, as ob context list lists it.
    pub(super) fn record(&self, document: &str, source: &str) -> Result<Option<(Key, Context)>> {
        let Some(_lock) = self.lock(false)? else {
            return Ok(None);
        };
        let Some(r) = self.read(&record_id(document, source))? else {
            return Ok(None);
        };
        let value = r.context()?;
        Ok(Some((
            Key {
                document: r.document,
                source: r.source,
                kind: r.kind,
                data: r.data,
            },
            value,
        )))
    }
    /// Store `value` as the whole object for the entry (ob context set).
    pub fn set(&self, key: &Key, value: &Context) -> Result<Stored> {
        let _lock = self.lock(true)?;
        self.store_locked(key, value, false)
    }
    /// Add `value`'s members to what is stored for the entry, replacing a
    /// member it gives again and keeping the others: what a person answers
    /// at a prompt is what that challenge asked for, not all the source needs.
    pub fn merge(&self, key: &Key, value: &Context) -> Result<Stored> {
        let _lock = self.lock(true)?;
        self.store_locked(key, value, true)
    }
    fn store_locked(&self, key: &Key, value: &Context, merge: bool) -> Result<Stored> {
        let mut stored = Stored::default();
        let base = match self.read(&record_id(&key.document, &key.source))? {
            Some(r) if key.matches(&r) => Some(r.context()?),
            Some(_) => {
                stored.earlier = true;
                None
            }
            None => None,
        };
        let next = match (&base, merge) {
            (Some(base), true) => context::merged(Some(base), value)?,
            _ => value.clone(),
        };
        if let Some(base) = &base {
            let old = context::members(base);
            let given = context::members(value);
            stored.added = given
                .iter()
                .filter(|(name, _)| !old.iter().any(|(n, _)| n == name))
                .map(|(name, _)| name.clone())
                .collect();
            for (name, old_value) in &old {
                match given.iter().find(|(n, _)| n == name) {
                    Some((_, new))
                        if (*old_value).to_owned().semantic_eq(&(*new).to_owned())
                            != Some(true) =>
                    {
                        stored.replaced.push(name.clone());
                    }
                    Some(_) => stored.kept.push(name.clone()),
                    None if merge => stored.kept.push(name.clone()),
                    None => stored.removed.push(name.clone()),
                }
            }
        }
        stored.changed = self.set_locked(key, &next)?;
        Ok(stored)
    }
    fn set_locked(&self, key: &Key, value: &Context) -> Result<bool> {
        let id = record_id(&key.document, &key.source);
        let existing = self.record_file(&id)?;
        let has_marker = existing.is_some();
        let backend = existing.as_ref().map(|(b, _)| *b).unwrap_or_else(|| {
            if self.forced_files {
                Backend::Files
            } else {
                Backend::default_for_user()
            }
        });
        let previous = match existing {
            Some((b, v)) => self.decode(&id, b, v)?,
            None => None,
        };
        if let Some(r) = previous
            && key.matches(&r)
            && r.context()?
                .value()
                .value()
                .semantic_eq(value.value().value())
                == Some(true)
        {
            return Ok(false);
        }
        let record = Record {
            document: key.document.clone(),
            source: key.source.clone(),
            kind: key.kind.clone(),
            data: key.data.clone(),
            context: value.value().value().text().into(),
        };
        let bytes = serde_json::to_vec(&record).map_err(|_| damaged())?;

        match backend.marker() {
            None => self.persist(&id, &bytes)?,
            Some(marker) => {
                // Publish the index under the lock first. A missing native
                // record reads as absent, including after an interrupted create.
                if !has_marker {
                    self.persist(&id, marker)?;
                }
                if let Err(e) = backend.write(&id, &bytes) {
                    if !has_marker {
                        let _ = fs::remove_file(self.dir.join(&id));
                    }
                    return Err(e);
                }
            }
        }
        Ok(true)
    }
    fn persist(&self, id: &str, bytes: &[u8]) -> Result<()> {
        let write = || failed(&self.dir, WRITE);
        let temp = crate::storage::temporary(&self.dir, true).map_err(write())?;
        #[cfg(windows)]
        windows::private(&wide_path(temp.path()))?;
        temp.as_file().write_all(bytes).map_err(write())?;
        temp.as_file().sync_all().map_err(write())?;
        temp.persist(self.dir.join(id))
            .map_err(|e| write()(e.error))?;
        Ok(())
    }

    // Retain only the caller's projection while scanning. In particular, a
    // masked listing never collects every secret-bearing record in memory.
    pub(super) fn list<T>(&self, mut project: impl FnMut(Key, &Context) -> T) -> Result<Vec<T>> {
        let Some(_lock) = self.lock(false)? else {
            return Ok(vec![]);
        };
        let mut entries = vec![];
        for file in fs::read_dir(&self.dir).map_err(failed(&self.dir, READ))? {
            let name = file.map_err(failed(&self.dir, READ))?.file_name();
            if let Some(id) = name.to_str()
                && id.len() == 64
                && id.bytes().all(|b| b.is_ascii_hexdigit())
                && let Some(r) = self.read(id)?
            {
                let value = r.context()?;
                let key = Key {
                    document: r.document,
                    source: r.source,
                    kind: r.kind,
                    data: r.data,
                };
                entries.push(project(key, &value));
            }
        }
        Ok(entries)
    }
    /// Hold the store lock until publication so a failed document write can
    /// restore the original credentials without overwriting a concurrent set.
    pub(crate) fn publish(
        &self,
        changes: &[(Key, Option<Context>)],
        publish: impl FnOnce() -> crate::error::Result<()>,
    ) -> Result<bool> {
        if changes.is_empty() {
            publish()?;
            return Ok(false);
        }
        let creating = changes.iter().any(|(_, v)| v.is_some());
        let Some(_lock) = self.lock(creating)? else {
            publish()?;
            return Ok(false);
        };
        let mut undo = Vec::new();
        let mut removed = false;
        let commit = || -> Result<()> {
            for (key, value) in changes {
                let old = self.read(&record_id(&key.document, &key.source))?;
                if value.is_none() && !old.as_ref().is_some_and(|record| key.matches(record)) {
                    continue;
                }
                let prior = old
                    .map(|r| -> Result<_> {
                        let ctx = r.context()?;
                        Ok((
                            Key {
                                document: r.document,
                                source: r.source,
                                kind: r.kind,
                                data: r.data,
                            },
                            ctx,
                        ))
                    })
                    .transpose()?;
                undo.push((key, prior));
                if let Some(value) = value {
                    self.set_locked(key, value)?;
                } else {
                    removed |= self.remove_locked(&key.document, &key.source)?;
                }
            }
            publish()?;
            Ok(())
        };
        if let Err(e) = commit() {
            let mut recovered = true;
            for (key, prior) in undo.into_iter().rev() {
                let result = match prior {
                    Some((old, value)) => self.set_locked(&old, &value),
                    None => self.remove_locked(&key.document, &key.source),
                };
                recovered &= result.is_ok();
            }
            if !recovered {
                return Err(Error::new(
                    3,
                    "",
                    "the previous stored context could not be restored",
                ));
            }
            return Err(e);
        }
        Ok(removed)
    }

    pub fn remove(&self, doc: &str, source: &str) -> Result<bool> {
        let document = document_name(doc)?;
        let Some(_lock) = self.lock(false)? else {
            return Ok(false);
        };
        self.remove_locked(&document, source)
    }
    fn remove_locked(&self, document: &str, source: &str) -> Result<bool> {
        let id = record_id(document, source);
        let Some((backend, _)) = self.record_file(&id)? else {
            return Ok(false);
        };
        let present = backend == Backend::Files || backend.read(&id)?.is_some();
        if present {
            backend.remove(&id)?;
        }
        fs::remove_file(self.dir.join(id)).map_err(failed(&self.dir, WRITE))?;
        Ok(present)
    }
}
fn private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(failed(dir, WRITE))?;
    #[cfg(windows)]
    {
        check_private(
            &fs::symlink_metadata(dir).map_err(failed(dir, WRITE))?,
            dir,
            true,
        )?;
        windows::private(&wide_path(dir))?;
    }
    Ok(())
}
#[cfg(windows)]
fn wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}
#[cfg(windows)]
fn no_reparse(options: &mut OpenOptions) {
    use std::os::windows::fs::OpenOptionsExt;
    options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
}
/// The store holds secrets: each part must be what it should be, and the
/// user's alone. A refusal names the part and how to repair it.
fn check_private(meta: &fs::Metadata, path: &Path, dir: bool) -> Result<()> {
    let shown = text::visible(&path.to_string_lossy()).into_owned();
    let what = if dir { "a directory" } else { "a regular file" };
    let invalid = || Error::usage(format!("the context store expects {shown} to be {what}"));
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return Err(invalid());
        }
    }
    if (dir && !meta.is_dir()) || (!dir && !meta.is_file()) {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != rustix::process::geteuid().as_raw() {
            return Err(Error::usage(format!(
                "{shown} belongs to another user; the context store must belong to the user running ob"
            )));
        }
        if meta.mode() & 0o077 != 0 {
            let mode = if dir { "700" } else { "600" };
            return Err(Error::usage(format!(
                "{shown} is open to other users; the context store must allow only its owner"
            ))
            .hint(format!(
                "chmod {mode} {}",
                text::shell(&path.to_string_lossy())
            )));
        }
    }
    Ok(())
}
