use crate::error::{Error, Result};
use crate::{
    exit::Status,
    obi,
    output::{Warnings, display},
    text,
};
use same_file::Handle;
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::{Builder, NamedTempFile};

#[cfg(unix)]
pub(crate) mod access;
mod cleanup;
#[cfg(windows)]
pub(crate) use cleanup::on_signal::handle as end_on_ctrl_c;
#[cfg(windows)]
pub(crate) mod windows;

/// The `version` a record in ob's per-user state carries, stored context and
/// delegate registrations alike. This ob writes version 1, and reads a record
/// without one as that. Raise it with any change to a record, an added member
/// included: an older ob then leaves the record alone, where it would
/// otherwise misread it, or drop what it does not know at its next write.
/// That holds only while `version` stays a member of the record's outermost
/// JSON object, on the first line of a record that a document follows, and the
/// record stays within the size limits that this ob reads.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RecordVersion;
impl RecordVersion {
    const NUMBER: u64 = 1;
}
impl serde::Serialize for RecordVersion {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_u64(Self::NUMBER)
    }
}
impl<'de> serde::Deserialize<'de> for RecordVersion {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        match u64::deserialize(deserializer)? {
            Self::NUMBER => Ok(Self),
            _ => Err(serde::de::Error::custom("a version this ob does not know")),
        }
    }
}
/// Whether a newer ob wrote the record: it carries another version than this
/// ob's. Asked before anything else of it is read, since a newer record may
/// have other members, or lack one this ob needs.
pub(crate) fn newer(record: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Versioned {
        version: Option<serde_json::Value>,
    }
    serde_json::from_slice::<Versioned>(record)
        .is_ok_and(|record| record.version.is_some_and(|v| v != RecordVersion::NUMBER))
}
/// What to do about a record a newer ob wrote: never to remove it.
pub(crate) const NEWER_HINT: &str = "use the ob that wrote it, or update this one";

/// A file or directory, by its name, never following a symbolic link there,
/// or open.
#[derive(Clone, Copy)]
#[cfg_attr(
    not(any(target_os = "macos", windows)),
    expect(
        dead_code,
        reason = "only macOS and Windows read an access list, by name or open file"
    )
)]
pub(crate) enum Part<'a> {
    Named(&'a Path),
    Open(&'a fs::File),
}

/// Serialize ob writers of one document. A waiter may have opened the old
/// inode before its predecessor renamed the file; retry on the new inode.
fn lock_current(path: &str) -> io::Result<Handle> {
    loop {
        regular(&fs::metadata(path)?)?;
        let file = open(Path::new(path))?;
        regular(&file.metadata()?)?;
        #[cfg(windows)]
        windows::lock(&file)?;
        #[cfg(not(windows))]
        file.lock()?;
        let locked = Handle::from_file(file)?;
        if locked == Handle::from_file(open(Path::new(path))?)? {
            return Ok(locked);
        }
    }
}

/// A file an edit can replace, or why not, in the words every read failure
/// uses (STYLE S4): a directory reads as it does when ob validate reads it.
fn regular(meta: &fs::Metadata) -> io::Result<()> {
    if meta.is_dir() {
        Err(io::ErrorKind::IsADirectory.into())
    } else if !meta.is_file() {
        Err(io::Error::other("it is not a regular file"))
    } else {
        Ok(())
    }
}

/// Open a file that was found to be regular. A FIFO that has taken its place
/// since is opened too, with no wait for its other end.
fn open(path: &Path) -> io::Result<fs::File> {
    patient(|| opening().read(true).open(path))
}
/// Open a document that another ob on Windows can have to itself for the moment in
/// which it compares it ([compared_alone]). On a share that takes several answers of
/// the server, and more for a large document. So wait for that, a second at most.
pub(crate) fn patient(open: impl Fn() -> io::Result<fs::File>) -> io::Result<fs::File> {
    #[cfg(windows)]
    {
        let began = std::time::Instant::now();
        loop {
            match open() {
                Err(e) if obi::in_use(&e) && began.elapsed().as_secs() < 1 => {
                    std::thread::sleep(windows::PAUSE);
                }
                result => return result,
            }
        }
    }
    #[cfg(not(windows))]
    open()
}
fn opening() -> fs::OpenOptions {
    #[allow(unused_mut)]
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    options
}

/// A document argument that is a path or `-`, read and judged, with no
/// lock held: an editor takes none, so a lock would not keep its save
/// out. A change planned from the bytes read publishes through [replace].
pub(crate) fn read(path: &str) -> Result<obi::Loaded> {
    Ok(versioned(path)?.loaded(path)?)
}

/// A document argument that is a path or `-`, read without fetching.
pub(crate) fn versioned(path: &str) -> Result<obi::Versioned> {
    Ok(obi::local(path)?)
}

/// A document argument ob could not read, as every command reads one.
fn unreadable(path: &str, e: &io::Error) -> Error {
    obi::unreadable(path, e).into()
}

pub(crate) fn create(path: &str, bytes: &[u8], force: bool) -> Result<()> {
    if !force {
        creatable(path, force)?;
        return write(path, bytes);
    }
    loop {
        match lock_current(path) {
            // --force replaces the file as given, read-only or not, as cp -f does.
            Ok(lock) => return stage(path, bytes, Over::Any)?.publish(lock, None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(unwritable(path, &e)),
        }
        match write(path, bytes) {
            // Another creator just won. Lock and replace the published file.
            Err(Error::Command(Status::Refused, _)) => {
                // A dangling symlink also occupies an entry with no openable file.
                if fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()) {
                    return stage(path, bytes, Over::Any)?.publish((), None);
                }
            }
            result => return result,
        }
    }
}

/// Whether [create] can take this name as it is now, for a command that has work
/// to do before it has the bytes.
pub(crate) fn creatable(path: &str, force: bool) -> Result<()> {
    let is_other = || fs::metadata(path).is_ok_and(|meta| regular(&meta).is_err());
    if fs::symlink_metadata(path).is_ok() && (!force || is_other()) {
        return Err(taken(path));
    }
    Ok(())
}

/// Why a new document cannot have a name that is there: --force replaces a
/// file, and a link to nothing, and what it cannot replace is not offered it.
fn taken(path: &str) -> Error {
    if let Ok(Err(e)) = fs::metadata(path).map(|meta| regular(&meta)) {
        return unwritable(path, &e);
    }
    Error::refused(format!(
        "{} already exists; give --force to replace it",
        text::name(path)
    ))
}

/// Write a new document. An edit of an existing one publishes through
/// [replace].
fn write(path: &str, bytes: &[u8]) -> Result<()> {
    stage(path, bytes, Over::Nothing)?.publish((), None)
}

/// What a new text is to be published over.
#[derive(Clone, Copy, PartialEq)]
enum Over {
    /// Nothing: the name must still be free when the text is published.
    Nothing,
    /// Whatever the name holds, read-only or not, as cp -f replaces it.
    Any,
    /// The document an edit was planned from, which its owner may have made
    /// read-only: the rename that publishes the edit would ignore the file's
    /// own mode, so the edit is refused as the write it is (e2e-ci).
    Document,
}

/// A new text, complete and synced in a file beside its destination, under a
/// temporary name that goes when this does. Publishing it is one rename or
/// one exchange, so what decides whether to publish can come last.
struct Staged<'a> {
    path: &'a str,
    text: &'a [u8],
    dest: PathBuf,
    temp: Temporary,
    over: Over,
}

/// The folder of the file `path`.
fn beside(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn stage<'a>(path: &'a str, bytes: &'a [u8], over: Over) -> Result<Staged<'a>> {
    // Replace the contents of an existing document reached through a symlink.
    // A new file, including force-creation over a dangling link, uses its named path.
    let replace = over != Over::Nothing;
    let resolved = if replace && fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()) {
        match fs::canonicalize(path) {
            Ok(target) => Some(target),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(Error::usage(format!(
                    "cannot resolve {}: {}",
                    text::name(path),
                    obi::reason(&e)
                ))
                .hint("repair the link or give a writable file path"));
            }
        }
    } else {
        None
    };
    let dest = resolved.unwrap_or_else(|| PathBuf::from(path));
    let parent = beside(&dest);
    let failure = |e: io::Error| unwritable(path, &e);
    if over == Over::Document {
        // What is not a file, such as a FIFO, whose opening would wait for a
        // reader, is refused as a document ob cannot read.
        fs::metadata(&dest)
            .and_then(|meta| regular(&meta))
            .map_err(|e| unreadable(path, &e))?;
        // Opening for writing changes nothing; it asks the system whether
        // this user may write the file, as an editor saving it in place would.
        match patient(|| opening().write(true).open(&dest)) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                let readonly = fs::metadata(&dest).is_ok_and(|m| m.permissions().readonly());
                return Err(if readonly {
                    Error::usage(format!(
                        "cannot write {}: it is read-only",
                        text::name(path)
                    ))
                    .hint("make it writable or edit a writable copy")
                } else {
                    failure(e)
                });
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(failure(e)),
            _ => {}
        }
    }
    // The file whose access rules the new text takes, before any of it is
    // written. Where there is none, a new document is subject to the caller's
    // umask, as File::create leaves it, a dangling link's included; the copy
    // of another is its owner's alone until it has the other's rules.
    let model = match replace.then(|| open(&dest)) {
        None => None,
        Some(Ok(file)) => Some(file),
        Some(Err(e)) if e.kind() == io::ErrorKind::NotFound => None,
        Some(Err(e)) => return Err(failure(e)),
    };
    let temp = temporary(parent, model.is_some()).map_err(|e| no_sibling(path, &e, replace))?;
    if let Some(model) = model {
        temp.take_access(&model).map_err(failure)?;
    }
    temp.as_file().write_all(bytes).map_err(failure)?;
    temp.as_file().sync_all().map_err(failure)?;
    #[cfg(test)]
    seam::reached(seam::Step::Written);
    Ok(Staged {
        path,
        text: bytes,
        dest,
        temp,
        over,
    })
}

/// A file under a temporary name, which goes when this does, or when a signal
/// ends ob.
pub(crate) struct Temporary {
    /// Until it is another's.
    file: Option<NamedTempFile>,
    mark: cleanup::Mark,
}
/// Why a temporary file did not take a name, and the file as it was.
pub(crate) struct Unpersisted {
    pub(crate) error: io::Error,
    file: Temporary,
}
impl Temporary {
    fn file(&self) -> &NamedTempFile {
        self.file.as_ref().expect("the name is ob's until it goes")
    }
    pub(crate) fn path(&self) -> &Path {
        self.file().path()
    }
    pub(crate) fn as_file(&self) -> &fs::File {
        self.file().as_file()
    }
    /// Take the access rules of `model`. A signal waits meanwhile, as they can
    /// deny the removal of what has them.
    fn take_access(&self, model: &fs::File) -> io::Result<()> {
        self.hold();
        #[cfg(unix)]
        let taken = access::carry(model, self.as_file(), self.path());
        #[cfg(windows)]
        let taken = windows::carry(model, self.path())
            .and_then(|()| model.metadata())
            .and_then(|meta| self.as_file().set_permissions(meta.permissions()));
        self.mark.own();
        taken
    }
    /// The name is about to hold another file: from here on a signal waits
    /// until what this run does with it is done.
    fn hold(&self) {
        self.mark.hold();
    }
    pub(crate) fn persist(self, dest: impl AsRef<Path>) -> std::result::Result<(), Unpersisted> {
        #[cfg(windows)]
        return (self.renamed(windows::rename, dest.as_ref())).or_else(|e| match e.error.kind() {
            io::ErrorKind::Unsupported => {
                let Ok(result) =
                    (e.file).closed(dest.as_ref(), || Ok::<_, std::convert::Infallible>(Ok(())));
                result
            }
            _ => Err(e),
        });
        #[cfg(not(windows))]
        self.named(|file| file.persist(dest))
    }
    /// Take the name `dest` by the rename that an open handle on the file there
    /// stops, which is tried for 2 seconds. `check` comes right before each rename,
    /// and its inner error, as of a file that is open elsewhere, is a try that
    /// failed too. Outside the rename a signal can end ob.
    #[cfg(windows)]
    fn closed<E>(
        mut self,
        dest: &Path,
        mut check: impl FnMut() -> std::result::Result<io::Result<()>, E>,
    ) -> std::result::Result<std::result::Result<(), Unpersisted>, E> {
        let began = std::time::Instant::now();
        loop {
            let tried = match check()? {
                Ok(()) => self.renamed(windows::rename_closed, dest),
                Err(error) => Err(Unpersisted { error, file: self }),
            };
            match tried {
                Err(e) if windows::denied(&e.error) && began.elapsed().as_secs() < 2 => {
                    self = e.file;
                    self.mark.own();
                    std::thread::sleep(windows::PAUSE);
                }
                result => return Ok(result),
            }
        }
    }
    #[cfg(windows)]
    fn renamed(
        self,
        rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
        dest: &Path,
    ) -> std::result::Result<(), Unpersisted> {
        self.named(|file| match rename(file.path(), dest) {
            Ok(()) => {
                // Nothing is left under the temporary name to remove.
                let (file, mut name) = file.into_parts();
                name.disable_cleanup(true);
                Ok(file)
            }
            Err(error) => Err(tempfile::PersistError { error, file }),
        })
    }
    fn persist_noclobber(self, dest: &Path) -> std::result::Result<(), Unpersisted> {
        self.named(|file| file.persist_noclobber(dest))
    }
    fn named(
        mut self,
        rename: impl FnOnce(NamedTempFile) -> std::result::Result<fs::File, tempfile::PersistError>,
    ) -> std::result::Result<(), Unpersisted> {
        self.hold();
        let file = self.file.take().expect("the name is ob's until it goes");
        match rename(file) {
            Ok(_) => Ok(()),
            Err(failed) => {
                self.file = Some(failed.file);
                Err(Unpersisted {
                    error: failed.error,
                    file: self,
                })
            }
        }
    }
    /// Leave the file where it is, under its temporary name.
    fn leave(mut self) -> PathBuf {
        self.hold();
        let mut file = self.file.take().expect("the name is ob's until it goes");
        file.disable_cleanup(true);
        file.path().to_owned()
    }
}
impl Drop for Temporary {
    fn drop(&mut self) {
        self.hold();
        #[cfg(windows)]
        if let Some(file) = &self.file {
            windows::deletable(file.path());
        }
        self.file = None;
    }
}

/// A temporary file in `dir`, its owner's alone when `private`. It is opened
/// here, and written through `as_file`, so that a failure is the system's,
/// which `obi::reason` words: the library's own add the temporary file's path
/// to the text.
pub(crate) fn temporary(dir: &Path, private: bool) -> io::Result<Temporary> {
    let mut mark = None;
    let file = Builder::new().prefix(".ob-").make_in(dir, |path| {
        // Marked before it is there, and no longer if it is another's.
        let name = cleanup::Mark::new(path);
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path)?;
        mark = Some(name);
        Ok(file)
    })?;
    let mark = mark.expect("a file made was marked");
    // Removed with the temporary name if this fails.
    #[cfg(windows)]
    if private {
        windows::private(file.path())?;
    }
    mark.own();
    Ok(Temporary {
        file: Some(file),
        mark,
    })
}

/// Make the directory `dir` of ob's per-user state, and each missing one
/// above it, its owner's alone.
pub(crate) fn private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return access::private_dir(dir);
    #[cfg(windows)]
    return windows::private_dir(dir);
}

/// Make `file`, a file of ob's per-user state this run just made at `path`,
/// its owner's alone: on Unix its mode already says so, and it takes no
/// access list.
pub(crate) fn private_file(file: &fs::File, path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let _ = path;
        access::unlisted(Part::Open(file))
    }
    #[cfg(windows)]
    {
        let _ = file;
        windows::private(path)
    }
}

/// A file for bytes ob keeps only while it runs, such as the input a call
/// read, which it sends again after a challenge and which can hold a
/// secret: its owner's alone, named nowhere another process could open it
/// by, and removed when it is closed, at the end of the run or when the
/// process ends however it ends.
pub(crate) fn scratch() -> io::Result<fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Unlinked as it is made; where the system makes it with no name
        // at all, its mode follows the umask, so ob sets it.
        let file = tempfile::tempfile()?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        access::unlisted(Part::Open(&file))?;
        Ok(file)
    }
    #[cfg(windows)]
    {
        windows::scratch()
    }
}

/// A name in a message as [text::name] shows it (STYLE S3).
fn unwritable(path: &str, e: &io::Error) -> Error {
    let step = match e.kind() {
        _ if obi::in_use(e) => "close it in the other program",
        // What another program has open can also be refused so.
        io::ErrorKind::PermissionDenied if cfg!(windows) => {
            "close it in any other program that has it open, or choose a regular file in a directory you can write"
        }
        io::ErrorKind::IsADirectory => "give a file path inside the directory",
        io::ErrorKind::FileTooLarge => {
            "reduce the document size or choose a destination that accepts larger files"
        }
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => {
            "free space or choose a destination with space for the document"
        }
        _ => "choose a regular file in a directory you can write",
    };
    Error::usage(format!(
        "cannot write {}: {}",
        text::name(path),
        obi::reason(e)
    ))
    .hint(step)
}

/// Why the file that is to become `path` could not be created beside it: the
/// temporary file goes in the document's directory, so a failure names it.
fn no_sibling(path: &str, e: &io::Error, replace: bool) -> Error {
    let parent = beside(Path::new(path));
    // Windows finds no name under a file, where Unix finds no directory.
    let file = || fs::metadata(parent).is_ok_and(|meta| !meta.is_dir());
    let shown = text::name(&parent.to_string_lossy()).into_owned();
    let name = text::name(path);
    match e.kind() {
        io::ErrorKind::NotFound if !file() => Error::usage(format!(
            "cannot write {name}: the directory {shown} does not exist"
        )).hint("create it first"),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Error::usage(format!(
            "cannot write {name}: {shown} is not a directory"
        )).hint("choose a path inside an existing directory"),
        // The file may be writable, but every write publishes a new file
        // beside it, which its directory must allow (e2e2-ci).
        io::ErrorKind::PermissionDenied if replace => Error::usage(format!(
            "cannot write {name}: the directory {shown} is not writable, and ob replaces the file through a new one there"
        )).hint("give ob write access to the directory or edit a writable copy"),
        io::ErrorKind::PermissionDenied => Error::usage(format!(
            "cannot write {name}: the directory {shown} is not writable"
        )).hint("choose a directory you can write"),
        _ => unwritable(path, e),
    }
}

/// Why ob did not get its turn, for which it opens `file`.
#[cfg(windows)]
fn no_turn(path: &str, file: &Path, e: &io::Error) -> Error {
    let file = file.to_string_lossy();
    let (path, name) = (text::name(path), text::name(&file));
    if obi::in_use(e) {
        return Error::usage(format!(
            "cannot write {path}: another ob is probably at work in its folder and has {name} open"
        ))
        .hint("run the command again when that one has ended");
    }
    Error::usage(format!(
        "cannot write {path}: ob cannot use {name}, which it opens there while it replaces a document: {}",
        obi::reason(e)
    ))
    .hint(format!("remove {}, which ob makes when it needs it", text::shell(&file)))
}

impl Staged<'_> {
    /// Publish over the document, if it still holds `old`, the bytes the edit
    /// was planned from. An editor takes no lock, so its save can follow any
    /// comparison: the text is already written, and it changes places with
    /// the document, which shows what it was published over. A system with no
    /// such exchange has the rename alone, right after the comparison.
    fn replace(self, old: &[u8]) -> Result<()> {
        let snapshot = compared(self.path, &self.dest, old)?;
        #[cfg(test)]
        seam::reached(seam::Step::Looked);
        self.temp.hold();
        match exchange(&self.temp, &self.dest) {
            Ok(()) => self.settle(old),
            Err(e) if e.kind() == io::ErrorKind::Unsupported => self.publish(snapshot, Some(old)),
            Err(_) if !snapshot.is_still(&self.dest) => Err(changed(self.path)),
            Err(e) => Err(unwritable(self.path, &e)),
        }
    }

    /// The text is the document, and the file it was published over is under
    /// the temporary name, where it goes if it holds `old`. Otherwise it is a
    /// save that landed before the exchange, which takes its place again. What
    /// then comes out must be what was put in: anything else is a newer save,
    /// which takes its place in turn, and only what it was saved over goes.
    fn settle(self, old: &[u8]) -> Result<()> {
        let mut out = match held(self.temp.path()) {
            // Looked at once more, as an editor that writes in place may have
            // opened it before the exchange.
            Ok((file, text)) if text == old && file.is_still(self.temp.path()) => return Ok(()),
            // macOS on a FAT volume renames instead, and reports success.
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            out => out,
        };
        let own = self.temp.as_file().try_clone();
        let mut put = own
            .and_then(|file| Snapshot::of(Handle::from_file(file)?))
            .map(|file| (file, self.text.to_vec()));
        loop {
            let came = exchange(&self.temp, &self.dest).and_then(|()| held(self.temp.path()));
            match (came, put) {
                (Ok(came), Ok(put)) if came == put => return Err(changed(self.path)),
                (Ok(came), Ok(_)) => {
                    put = out;
                    out = Ok(came);
                }
                (Err(e), _) | (_, Err(e)) => return Err(self.keep(&e)),
            }
        }
    }

    /// A file that came out of the document and could not be told from a save,
    /// or put back: it takes the document's name if that is free, and otherwise
    /// stays under the temporary one, which the failure names.
    fn keep(self, e: &io::Error) -> Error {
        let Err(failed) = self.temp.persist_noclobber(&self.dest) else {
            return changed(self.path);
        };
        let kept = failed.file.leave();
        Error::usage(format!(
            "cannot restore {}, which changed after ob read it: {}. {} may hold what was saved. Back up both files and compare them before restoring either one",
            text::name(self.path),
            obi::reason(e),
            text::name(&kept.to_string_lossy())
        ))
    }

    /// One rename. A new document's checks that its name is free, so racing
    /// creators cannot replace each other. `lock` holds the document that goes,
    /// and `old` is what it has to hold still.
    fn publish(self, lock: impl Sized, old: Option<&[u8]>) -> Result<()> {
        let result = match self.over {
            Over::Nothing => self.temp.persist_noclobber(&self.dest),
            #[cfg(not(windows))]
            Over::Any | Over::Document => self.temp.persist(&self.dest),
            #[cfg(windows)]
            Over::Any | Over::Document => match self.temp.renamed(windows::rename, &self.dest) {
                // This volume replaces no open file, so the lock on the document
                // goes. Every ob that finds the volume so takes a turn in its place.
                Err(e) if e.error.kind() == io::ErrorKind::Unsupported => {
                    drop(lock);
                    // What it wrote is still ob's own, also while it waits.
                    e.file.mark.own();
                    // Only --force comes this far with one, and the other rename
                    // does not replace it.
                    if fs::metadata(&self.dest).is_ok_and(|meta| meta.permissions().readonly()) {
                        return Err(Error::usage(format!(
                            "cannot write {}: it is read-only, and --force cannot replace such a file on this volume",
                            text::name(self.path)
                        ))
                        .hint("make it writable and run the command again"));
                    }
                    let file = beside(&self.dest).join(".ob-turn");
                    let _turn = windows::turn(&file).map_err(|e| no_turn(self.path, &file, &e))?;
                    e.file.closed(&self.dest, || match old {
                        Some(old) => compared_alone(self.path, &self.dest, old),
                        None => Ok(Ok(())),
                    })?
                }
                result => result,
            },
        };
        #[cfg(not(windows))]
        let _ = (lock, old);
        match result {
            Ok(_) => Ok(()),
            Err(e)
                if self.over == Over::Nothing && e.error.kind() == io::ErrorKind::AlreadyExists =>
            {
                Err(taken(self.path))
            }
            Err(e) => Err(unwritable(self.path, &e.error)),
        }
    }
}

/// Exchange a staged file and `dest` in one step.
fn exchange(temp: &Temporary, dest: &Path) -> io::Result<()> {
    #[cfg(test)]
    seam::failure()?;
    swap(temp, dest)?;
    #[cfg(test)]
    seam::reached(seam::Step::Exchanged);
    Ok(())
}

/// [io::ErrorKind::Unsupported] where the file system cannot.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn swap(temp: &Temporary, dest: &Path) -> io::Result<()> {
    use rustix::{
        fs::{CWD, RenameFlags, renameat_with},
        io::Errno,
    };
    // The first two are one error on Linux.
    const UNSUPPORTED: [Errno; 5] = [
        Errno::NOTSUP,
        Errno::OPNOTSUPP,
        Errno::INVAL,
        Errno::NOSYS,
        Errno::XDEV,
    ];
    // Once exchanged it is the document, so it is locked as one first.
    temp.as_file().lock()?;
    match renameat_with(CWD, temp.path(), CWD, dest, RenameFlags::EXCHANGE) {
        Err(e) if UNSUPPORTED.contains(&e) => Err(io::ErrorKind::Unsupported.into()),
        result => Ok(result?),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn swap(_: &Temporary, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// The file a name holds, open so that no other can take its identity, and
/// its bytes. Only a regular file is opened, as a save is one.
fn held(name: &Path) -> io::Result<(Snapshot, Vec<u8>)> {
    regular(&fs::symlink_metadata(name)?)?;
    let held = Snapshot::of(Handle::from_file(open(name)?)?)?;
    let bytes = held.read(u64::MAX)?;
    #[cfg(test)]
    seam::reached(seam::Step::Read);
    Ok((held, bytes))
}

/// Publish a planned edit only if the bytes that were used to plan it are still current.
pub(crate) fn replace(path: &str, old: &[u8], new: &[u8]) -> Result<()> {
    stage(path, new, Over::Document)?.replace(old)
}

/// The same for --force, which replaces a file also where it is read-only.
pub(crate) fn force(path: &str, old: &[u8], new: &[u8]) -> Result<()> {
    stage(path, new, Over::Any)?.replace(old)
}

/// A file and how it was before its bytes were read; a document's is locked,
/// and held the bytes a change was planned from.
pub(crate) struct Snapshot {
    file: Handle,
    seen: fs::Metadata,
}
impl PartialEq for Snapshot {
    fn eq(&self, other: &Self) -> bool {
        self.file == other.file
    }
}
impl Snapshot {
    fn of(file: Handle) -> io::Result<Self> {
        let seen = file.as_file().metadata()?;
        Ok(Self { file, seen })
    }
    fn read(&self, most: u64) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.file.as_file().take(most).read_to_end(&mut bytes)?;
        Ok(bytes)
    }
    /// Whether `name` is this file, with no write since its bytes were read:
    /// one look, where reading them again would leave time for a save.
    fn is_still(&self, name: &Path) -> bool {
        // This look is no use of the file, so nobody who has it alone stops it.
        #[cfg(windows)]
        let open = windows::look;
        open(name).and_then(Handle::from_file).is_ok_and(|now| {
            now == self.file
                && now.as_file().metadata().is_ok_and(|now| {
                    now.len() == self.seen.len() && now.modified().ok() == self.seen.modified().ok()
                })
        })
    }
}

/// Lock `path` for a change planned from `old`, unless its bytes changed
/// meanwhile: then the change is refused, naming the file as given, and
/// running the command again plans it from what the file holds now. A
/// script runs it again for this refusal alone, so it has a code of its own
/// (choice 76).
pub(crate) fn lock_snapshot(path: &str, old: &[u8]) -> Result<Snapshot> {
    let unreadable = |e: io::Error| unreadable(path, &e);
    let snapshot = Snapshot::of(lock_current(path).map_err(unreadable)?).map_err(unreadable)?;
    let current = snapshot.read(old.len() as u64 + 1).map_err(unreadable)?;
    if current != old {
        return Err(changed(path));
    }
    Ok(snapshot)
}

/// [lock_snapshot] of a document that `dest` and the name given reach still,
/// which differ where it is a symlink.
fn compared(path: &str, dest: &Path, old: &[u8]) -> Result<Snapshot> {
    let snapshot = lock_snapshot(path, old)?;
    #[cfg(test)]
    seam::reached(seam::Step::Compared);
    if ![dest, Path::new(path)]
        .into_iter()
        .all(|name| snapshot.is_still(name))
    {
        return Err(changed(path));
    }
    Ok(snapshot)
}

/// [compared] where the rename that follows needs a document that nobody has open.
/// Whoever has it open could save and close it after a comparison, and the rename
/// would then replace the save. So ob has the document to itself as it compares, which
/// fails, as the inner error, while anybody has it open that the server of a share
/// knows of. Who opens, saves and closes it before the rename is not seen.
#[cfg(windows)]
fn compared_alone(path: &str, dest: &Path, old: &[u8]) -> Result<io::Result<()>> {
    let unreadable = |e: io::Error| unreadable(path, &e);
    let file = match windows::alone(dest) {
        Ok(file) => file,
        Err(e) if windows::denied(&e) => return Ok(Err(e)),
        Err(e) => return Err(unreadable(e)),
    };
    let snapshot =
        Snapshot::of(Handle::from_file(file).map_err(unreadable)?).map_err(unreadable)?;
    let current = snapshot.read(old.len() as u64 + 1).map_err(unreadable)?;
    if current != old || !snapshot.is_still(Path::new(path)) {
        return Err(changed(path));
    }
    Ok(Ok(()))
}

fn changed(path: &str) -> Error {
    obi::Problem::new(
        Status::Refused,
        "ERR_DOCUMENT_CHANGED",
        format!(
            "{} changed after ob read it; nothing was written",
            text::name(path)
        ),
    )
    .hint("run the same command again to start from the file as it is now".into())
    .into()
}

pub(crate) fn diff(name: &str, before: &str, after: &str, warnings: &Warnings) -> Result<()> {
    Ok(diff_to(
        &mut crate::output::stdout(),
        name,
        before,
        after,
        warnings,
    )?)
}

pub(crate) fn diff_to(
    out: &mut impl Write,
    name: &str,
    before: &str,
    after: &str,
    warnings: &Warnings,
) -> io::Result<()> {
    // A header names the document as every line does, controls escaped,
    // so a file name holding a newline stays on its header line.
    // A tool such as patch reads the name, so a backslash stays as it is.
    let name = &text::visible(name);
    // Millions of empty lines are admissible in a document. Switch to
    // a streamed replacement hunk before the diff's per-line indexes grow
    // much larger than the document itself.
    const INDEXED_LINES: usize = 250_000;
    let old = before.split_inclusive('\n').count();
    let new = after.split_inclusive('\n').count();
    if old + new > INDEXED_LINES {
        let mut out = io::BufWriter::new(out);
        writeln!(
            out,
            "--- {name}\n+++ {name}\n@@ -{} +{} @@",
            diff_range(old),
            diff_range(new)
        )?;
        for (sign, body) in [('-', before), ('+', after)] {
            for line in body.split_inclusive('\n') {
                display(&mut out, format!("{sign}{line}"), warnings)?;
            }
            if !body.is_empty() && !body.ends_with('\n') {
                writeln!(out, "\n\\ No newline at end of file")?;
            }
        }
        out.flush()?;
        return Ok(());
    }
    let diff = similar::TextDiff::from_lines(before, after);
    let diff = diff.unified_diff().header(name, name).to_string();
    display(out, diff, warnings)
}

fn diff_range(n: usize) -> String {
    match n {
        0 => "0,0".into(),
        1 => "1".into(),
        _ => format!("1,{n}"),
    }
}

/// Where a unit test makes another program's save land inside a write: the
/// only way to place one there on every run.
#[cfg(test)]
pub(crate) mod seam {
    use std::{
        cell::{Cell, RefCell},
        fs, io,
        path::Path,
    };

    #[derive(Clone, Copy, PartialEq)]
    pub(crate) enum Step {
        /// The new text is written and synced, under its temporary name.
        Written,
        /// The file was found to hold the bytes the edit was planned from.
        Compared,
        /// Its names were found to reach it still: publishing is next.
        Looked,
        /// The new text and the document changed places.
        Exchanged,
        /// The file that came out was read.
        Read,
    }
    type Save = Box<dyn FnOnce()>;
    thread_local! {
        static SAVES: RefCell<Vec<(Step, Save)>> = const { RefCell::new(Vec::new()) };
        static FAILURE: Cell<Option<io::ErrorKind>> = const { Cell::new(None) };
    }
    /// Run `save` when this thread's next write reaches `step`; of several for
    /// one step, the first at the first time it is reached, and so on.
    pub(crate) fn at(step: Step, save: impl FnOnce() + 'static) {
        SAVES.with_borrow_mut(|saves| saves.push((step, Box::new(save))));
    }
    /// Make this thread's next exchange fail, the file system's own failure.
    pub(crate) fn fail(kind: io::ErrorKind) {
        FAILURE.set(Some(kind));
    }
    pub(super) fn failure() -> io::Result<()> {
        FAILURE.take().map_or(Ok(()), |kind| Err(kind.into()))
    }
    /// An editor's save of `bytes`, by renaming a new file over the old or
    /// by writing in place.
    pub(crate) fn save(file: &Path, bytes: &'static [u8], rename: bool) -> impl FnOnce() + use<> {
        let file = file.to_owned();
        move || {
            if rename {
                let new = file.with_extension("new");
                fs::write(&new, bytes).unwrap();
                fs::rename(&new, &file).unwrap();
            } else {
                fs::write(&file, bytes).unwrap();
            }
        }
    }
    pub(super) fn reached(step: Step) {
        let save = SAVES.with_borrow_mut(|saves| {
            let next = saves.iter().position(|(at, _)| *at == step)?;
            Some(saves.remove(next).1)
        });
        if let Some(save) = save {
            save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A document holding `as read`, alone in a directory.
    fn document() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let file = temp.path().join("doc.obi.json");
        fs::write(&file, b"as read").unwrap();
        (temp, file)
    }
    fn symlink(to: &str, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(to, link).unwrap();
    }
    fn edit(file: &Path) -> Result<()> {
        replace(file.to_str().unwrap(), b"as read", b"edited")
    }
    fn refused(result: Result<()>) {
        let Err(Error::Problem(problem)) = result else {
            panic!("{result:?}");
        };
        assert_eq!(problem.code, "ERR_DOCUMENT_CHANGED");
        assert_eq!(problem.status, Status::Refused);
    }
    /// A scratch file, which can hold a secret, is its owner's alone and
    /// has no name another process could open it by: it goes when closed.
    #[cfg(unix)]
    #[test]
    fn a_scratch_file_is_private_and_nameless() {
        use std::{
            io::{Read, Seek, SeekFrom, Write},
            os::unix::fs::MetadataExt,
        };
        let mut file = scratch().unwrap();
        file.write_all(b"secret").unwrap();
        let meta = file.metadata().unwrap();
        assert_eq!(meta.mode() & 0o777, 0o600);
        assert_eq!(meta.nlink(), 0);
        file.seek(SeekFrom::Start(0)).unwrap();
        let mut read = String::new();
        file.read_to_string(&mut read).unwrap();
        assert_eq!(read, "secret");
    }
    /// The same on Windows, where it has a name: nobody else can open it by
    /// that, and it goes when it is closed.
    #[cfg(windows)]
    #[test]
    fn a_scratch_file_is_private_and_goes_when_closed() {
        use std::{
            io::{Read, Seek, SeekFrom, Write},
            os::windows::{ffi::OsStringExt, io::AsRawHandle},
        };
        use windows_sys::Win32::{
            Foundation::ERROR_SHARING_VIOLATION,
            Storage::FileSystem::{GetFinalPathNameByHandleW, VOLUME_NAME_DOS},
        };
        let mut file = scratch().unwrap();
        file.write_all(b"secret").unwrap();
        let mut name = [0; 1024];
        // SAFETY: the handle is open, and no more is written than there is room.
        let length = unsafe {
            let room = name.len() as u32;
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                name.as_mut_ptr(),
                room,
                VOLUME_NAME_DOS,
            )
        };
        assert!(length > 0, "{}", io::Error::last_os_error());
        let name = std::ffi::OsString::from_wide(&name[..length as usize]);
        let name = PathBuf::from(name);
        assert!(name.exists(), "{}", name.display());
        assert!(windows::exposed(Part::Open(&file), false).is_none());
        let refused = fs::File::open(&name).unwrap_err();
        let held = Some(ERROR_SHARING_VIOLATION.cast_signed());
        assert_eq!(refused.raw_os_error(), held, "{refused}");
        assert!(fs::remove_file(&name).is_err());
        file.seek(SeekFrom::Start(0)).unwrap();
        let mut read = String::new();
        file.read_to_string(&mut read).unwrap();
        assert_eq!(read, "secret");
        drop(file);
        assert!(!name.exists(), "{}", name.display());
    }
    /// `file` holds `text`, and a write left nothing beside it.
    fn alone(file: &Path, text: &str) {
        assert_eq!(fs::read_to_string(file).unwrap(), text);
        assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
    }

    /// An editor takes no lock, so its save can land at any moment of a
    /// write: while the new text is written and synced, which takes
    /// milliseconds, or after the comparison. Neither an editor that
    /// renames a new file over the old nor one that writes in place loses
    /// its save, and the edit is refused (STYLE S4).
    #[test]
    fn a_save_made_while_an_edit_is_written_is_kept_and_the_edit_refused() {
        for step in [seam::Step::Written, seam::Step::Compared] {
            for rename in [false, true] {
                let (_temp, file) = document();
                seam::at(step, seam::save(&file, b"saved", rename));
                refused(edit(&file));
                alone(&file, "saved");
            }
        }
    }

    /// With no exchange, an edit publishes as it did: refused for a save up to
    /// the comparison, and otherwise by the rename.
    #[test]
    fn a_file_system_without_the_exchange_has_the_rename() {
        for step in [seam::Step::Written, seam::Step::Compared] {
            for rename in [false, true] {
                let (_temp, file) = document();
                seam::at(step, seam::save(&file, b"saved", rename));
                seam::fail(io::ErrorKind::Unsupported);
                refused(edit(&file));
                alone(&file, "saved");
            }
        }
        let (_temp, file) = document();
        seam::fail(io::ErrorKind::Unsupported);
        edit(&file).unwrap();
        alone(&file, "edited");
        // One that renames when asked to exchange has published the edit too.
        let (temp, file) = document();
        let dir = temp.path().to_owned();
        seam::at(seam::Step::Exchanged, move || {
            let staged = fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| path.extension().is_none())
                .unwrap();
            fs::remove_file(staged).unwrap();
        });
        edit(&file).unwrap();
        alone(&file, "edited");
    }

    /// The new text takes the permissions of the document it replaces, with
    /// the exchange and without it, and a save that is put back keeps its own.
    #[cfg(unix)]
    #[test]
    fn an_edit_keeps_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |file: &Path| fs::metadata(file).unwrap().permissions().mode() & 0o777;
        let set = |file: &Path, mode| {
            fs::set_permissions(file, fs::Permissions::from_mode(mode)).unwrap();
        };
        for exchanged in [true, false] {
            let (_temp, file) = document();
            set(&file, 0o640);
            if !exchanged {
                seam::fail(io::ErrorKind::Unsupported);
            }
            edit(&file).unwrap();
            assert_eq!(mode(&file), 0o640);
            alone(&file, "edited");
        }
        let (_temp, file) = document();
        set(&file, 0o640);
        let save = seam::save(&file, b"saved", true);
        let saved = file.clone();
        seam::at(seam::Step::Compared, move || {
            save();
            set(&saved, 0o604);
        });
        refused(edit(&file));
        assert_eq!(mode(&file), 0o604);
        alone(&file, "saved");
    }

    /// The new text takes the document's access rules whole, whether an edit
    /// or `ob init --force` writes it: its group, its access control list, or
    /// that it has none where its directory gives a new file one, and the
    /// extended attributes a person set (choice 77).
    #[cfg(target_os = "macos")]
    #[test]
    fn what_replaces_a_document_lets_nobody_read_more() {
        use std::os::unix::fs::{MetadataExt, chown};
        use std::process::Command;
        let tool = |program: &str, args: &[&str], file: &Path| {
            let out = Command::new(program).args(args).arg(file).output().unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        let list = |file: &Path| {
            // Compare stable principal UUIDs even when directory services cannot resolve a name.
            let shown = tool("/bin/ls", &["-lne"], file);
            let entries = shown.lines().skip(1).map(str::to_owned);
            entries.collect::<Vec<_>>()
        };
        let replaced = |file: &Path, force: bool| {
            let name = file.to_str().unwrap();
            if force {
                create(name, b"edited", true).unwrap();
            } else {
                edit(file).unwrap();
            }
            alone(file, "edited");
        };
        for force in [false, true] {
            let (_temp, file) = document();
            let given = fs::metadata(&file).unwrap().gid();
            let group = rustix::process::getgroups()
                .unwrap()
                .into_iter()
                .map(|group| group.as_raw())
                .find(|group| *group != given)
                .unwrap();
            chown(&file, None, Some(group)).unwrap();
            tool("/bin/chmod", &["640"], &file);
            tool("/bin/chmod", &["+a", "user:nobody deny read"], &file);
            tool("/usr/bin/xattr", &["-w", "com.example.note", "kept"], &file);
            let entries = list(&file);
            assert_eq!(
                entries,
                [" 0: FFFFEEEE-DDDD-CCCC-BBBB-AAAAFFFFFFFE deny read"]
            );
            replaced(&file, force);
            let meta = fs::metadata(&file).unwrap();
            assert_eq!((meta.gid(), meta.mode() & 0o777), (group, 0o640));
            assert_eq!(list(&file), entries);
            let note = tool("/usr/bin/xattr", &["-p", "com.example.note"], &file);
            assert_eq!(note, "kept\n");

            // An entry the directory gives new files now is none of the
            // document's, and one it inherited before stays.
            let (temp, file) = document();
            tool(
                "/bin/chmod",
                &["+a", "everyone allow read,file_inherit"],
                temp.path(),
            );
            replaced(&file, force);
            assert_eq!(list(&file), Vec::<String>::new());
            fs::remove_file(&file).unwrap();
            fs::write(&file, b"as read").unwrap();
            tool("/bin/chmod", &["-N"], temp.path());
            tool(
                "/bin/chmod",
                &["+a", "user:nobody deny read,file_inherit"],
                temp.path(),
            );
            let entries = list(&file);
            assert_eq!(
                entries,
                [" 0: ABCDEFAB-CDEF-ABCD-EFAB-CDEF0000000C inherited allow read"]
            );
            replaced(&file, force);
            assert_eq!(list(&file), entries);
        }
        // A list that denies the document's replacement refuses the edit, and
        // keeps no new file of ob's there.
        let (_temp, file) = document();
        tool("/bin/chmod", &["+a", "everyone deny delete"], &file);
        let Err(Error::Command(Status::Trouble, message)) = edit(&file) else {
            panic!();
        };
        assert_eq!(
            message,
            format!(
                "cannot write {}: permission denied\nhint: choose a regular file in a directory you can write",
                file.display()
            )
        );
        alone(&file, "as read");
        tool("/bin/chmod", &["-N"], &file);
    }

    /// A change to what is no regular file is refused and never waits: a FIFO
    /// waits for its other end when it is opened. One that takes the
    /// document's place meanwhile is a save.
    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_and_never_waited_for() {
        fn fifo(file: &Path) {
            let made = std::process::Command::new("mkfifo").arg(file).status();
            assert!(made.unwrap().success());
        }
        let (_temp, file) = document();
        fs::remove_file(&file).unwrap();
        fifo(&file);
        let Err(Error::Problem(problem)) = edit(&file) else {
            panic!();
        };
        assert_eq!(
            (problem.status, problem.message),
            (
                Status::Trouble,
                format!("cannot read {}: it is not a regular file", file.display())
            )
        );
        for step in [seam::Step::Compared, seam::Step::Looked] {
            let (_temp, file) = document();
            let name = file.clone();
            seam::at(step, move || {
                fs::remove_file(&name).unwrap();
                fifo(&name);
            });
            refused(edit(&file));
            assert!(!fs::symlink_metadata(&file).unwrap().is_file());
            assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
        }
    }

    /// A save that puts a file where a symlink was leaves the link's target
    /// as ob read it: the name no longer reaches it.
    #[test]
    fn a_save_over_a_symlink_is_kept_and_the_edit_refused() {
        let (temp, target) = document();
        let link = temp.path().join("link");
        symlink("doc.obi.json", &link);
        seam::at(seam::Step::Compared, seam::save(&link, b"saved", true));
        refused(edit(&link));
        assert_eq!(fs::read(&link).unwrap(), b"saved");
        assert_eq!(fs::read(&target).unwrap(), b"as read");
        // With no save, an edit reaches the document through its link, with
        // the exchange and without it.
        fs::remove_file(&link).unwrap();
        symlink("doc.obi.json", &link);
        for exchanged in [true, false] {
            fs::write(&target, b"as read").unwrap();
            if !exchanged {
                seam::fail(io::ErrorKind::Unsupported);
            }
            edit(&link).unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"edited");
            assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
        }
    }

    /// Where the exchange shows what an edit was published over.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    mod exchanged {
        use super::{seam::Step, *};
        use std::time::{Duration, Instant};

        /// A save that lands after the last look at the document is found by
        /// the exchange and put back.
        #[test]
        fn a_save_made_as_an_edit_publishes_is_kept_and_the_edit_refused() {
            for rename in [false, true] {
                let (_temp, file) = document();
                seam::at(Step::Looked, seam::save(&file, b"saved", rename));
                refused(edit(&file));
                alone(&file, "saved");
            }
            // Through a symlink, the save is the target's, and the link stays.
            let (temp, target) = document();
            let link = temp.path().join("link");
            std::os::unix::fs::symlink("doc.obi.json", &link).unwrap();
            seam::at(Step::Looked, seam::save(&target, b"saved", true));
            refused(edit(&link));
            assert_eq!(fs::read(&link).unwrap(), b"saved");
            assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
        }

        /// An editor that writes in place can have opened the document before
        /// the exchange, and write what came out after ob read it.
        #[test]
        fn a_save_into_the_file_that_came_out_is_kept_and_the_edit_refused() {
            let (_temp, file) = document();
            let mut open = fs::OpenOptions::new().write(true).open(&file).unwrap();
            seam::at(Step::Read, move || {
                open.set_len(0).unwrap();
                open.write_all(b"saved").unwrap();
            });
            refused(edit(&file));
            alone(&file, "saved");
        }

        /// Newer saves can land while ob puts one back, over the new text or
        /// into it: the newest stays.
        #[test]
        fn a_newer_save_made_as_one_is_put_back_is_kept() {
            for rename in [false, true] {
                for newer in [false, true] {
                    let (_temp, file) = document();
                    seam::at(Step::Looked, seam::save(&file, b"saved", rename));
                    seam::at(Step::Exchanged, seam::save(&file, b"newer", newer));
                    refused(edit(&file));
                    alone(&file, "newer");

                    let (_temp, file) = document();
                    seam::at(Step::Looked, seam::save(&file, b"saved", rename));
                    seam::at(Step::Exchanged, seam::save(&file, b"newer", newer));
                    seam::at(Step::Exchanged, seam::save(&file, b"newest", true));
                    refused(edit(&file));
                    alone(&file, "newest");
                }
            }
        }

        /// A person's text is told from ob's own by its file: the same bytes
        /// saved over ob's text are a save, and stay.
        #[test]
        fn a_save_of_the_text_ob_wrote_is_kept() {
            use std::os::unix::fs::MetadataExt;
            let (_temp, file) = document();
            seam::at(Step::Looked, seam::save(&file, b"saved", true));
            let saved = std::rc::Rc::new(std::cell::Cell::new(0));
            let (save, name, inode) = (
                seam::save(&file, b"edited", true),
                file.clone(),
                saved.clone(),
            );
            seam::at(Step::Exchanged, move || {
                save();
                inode.set(fs::metadata(name).unwrap().ino());
            });
            refused(edit(&file));
            alone(&file, "edited");
            assert_eq!(fs::metadata(&file).unwrap().ino(), saved.get());
        }

        /// What takes the document's place may be no file ob can read, such as
        /// a symlink or a save of another mode: it is put back unread.
        #[test]
        fn what_ob_cannot_read_is_put_back() {
            use std::os::unix::fs::PermissionsExt;
            let (temp, file) = document();
            let other = temp.path().join("other");
            let name = file.clone();
            seam::at(Step::Looked, move || {
                fs::rename(&name, &other).unwrap();
                std::os::unix::fs::symlink("other", &name).unwrap();
            });
            refused(edit(&file));
            assert!(fs::symlink_metadata(&file).unwrap().is_symlink());
            assert_eq!(fs::read(&file).unwrap(), b"as read");
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);

            let (_temp, file) = document();
            let (save, name) = (seam::save(&file, b"saved", true), file.clone());
            seam::at(Step::Looked, move || {
                save();
                fs::set_permissions(name, fs::Permissions::from_mode(0o200)).unwrap();
            });
            refused(edit(&file));
            fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
            alone(&file, "saved");
        }

        /// A document removed before it is published over stays removed. One
        /// removed while a save is put back is that save again.
        #[test]
        fn a_document_removed_meanwhile_refuses_the_edit() {
            let (temp, file) = document();
            let name = file.clone();
            seam::at(Step::Looked, move || fs::remove_file(name).unwrap());
            refused(edit(&file));
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);

            let (_temp, file) = document();
            seam::at(Step::Looked, seam::save(&file, b"saved", true));
            let name = file.clone();
            seam::at(Step::Exchanged, move || fs::remove_file(name).unwrap());
            refused(edit(&file));
            alone(&file, "saved");
        }

        /// A failure never takes a save with it: one that cannot be put back
        /// stays under the name the message gives. A failure with nothing
        /// exchanged leaves the document as it was.
        #[test]
        fn a_save_that_cannot_be_put_back_stays_where_the_message_says() {
            let failed = |result| match result {
                Err(Error::Command(Status::Trouble, message)) => message,
                other => panic!("{other:?}"),
            };
            let (temp, file) = document();
            seam::at(Step::Looked, seam::save(&file, b"saved", true));
            seam::at(Step::Exchanged, || {
                seam::fail(io::ErrorKind::PermissionDenied);
            });
            let message = failed(edit(&file));
            let kept = fs::read_dir(temp.path())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| *path != file)
                .unwrap();
            assert_eq!(fs::read(&kept).unwrap(), b"saved");
            assert_eq!(
                message,
                format!(
                    "cannot restore {}, which changed after ob read it: permission denied. {} may hold what was saved. Back up both files and compare them before restoring either one",
                    file.display(),
                    kept.display()
                )
            );

            let (_temp, file) = document();
            seam::fail(io::ErrorKind::PermissionDenied);
            assert_eq!(
                failed(edit(&file)),
                format!(
                    "cannot write {}: permission denied\nhint: choose a regular file in a directory you can write",
                    file.display()
                )
            );
            alone(&file, "as read");
        }

        /// A signal ends an edit at once while the temporary name holds ob's
        /// own text, which goes with it, and waits while it may hold a save,
        /// whichever thread it comes to. Each case is a process of its own,
        /// the test below, which the signal ends.
        #[test]
        fn a_signal_never_takes_a_save() {
            use std::os::unix::process::ExitStatusExt;
            for (case, holds, kept) in [
                ("written", "as read", None),
                ("written on another thread", "as read", None),
                ("looked", "as read", None),
                ("exchanged", "edited", None),
                ("exchanged on another thread", "edited", None),
                ("read", "edited", None),
                ("saved", "saved", None),
                ("saved in place", "saved", None),
                ("saved again", "newer", None),
                ("not put back", "edited", Some("saved")),
            ] {
                let (temp, file) = document();
                let ended = std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "storage::tests::exchanged::signalled",
                        "--nocapture",
                    ])
                    .env("OB_TEST_SIGNALLED", case)
                    .env("OB_TEST_DOCUMENT", &file)
                    .output()
                    .unwrap();
                assert_eq!(
                    ended.status.signal(),
                    Some(libc::SIGTERM),
                    "{case}: {ended:?}"
                );
                assert_eq!(fs::read_to_string(&file).unwrap(), holds, "{case}");
                let beside: Vec<_> = fs::read_dir(temp.path())
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .filter(|path| *path != file)
                    .map(|path| fs::read_to_string(path).unwrap())
                    .collect();
                assert_eq!(beside, Vec::from_iter(kept), "{case}");
            }
        }
        #[test]
        fn signalled() {
            let (Ok(case), Some(file)) = (
                std::env::var("OB_TEST_SIGNALLED"),
                std::env::var_os("OB_TEST_DOCUMENT").map(PathBuf::from),
            ) else {
                return;
            };
            // SAFETY: raise takes no memory.
            let signal = || assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
            let elsewhere = move || std::thread::spawn(signal).join().unwrap();
            let save = |bytes, rename| seam::save(&file, bytes, rename);
            match case.as_str() {
                "written" => seam::at(Step::Written, signal),
                "written on another thread" => seam::at(Step::Written, elsewhere),
                "looked" => seam::at(Step::Looked, signal),
                "exchanged" => seam::at(Step::Exchanged, signal),
                "exchanged on another thread" => seam::at(Step::Exchanged, elsewhere),
                "read" => seam::at(Step::Read, signal),
                "saved" => {
                    seam::at(Step::Looked, save(b"saved", true));
                    seam::at(Step::Exchanged, signal);
                }
                "saved in place" => {
                    let mut open = fs::OpenOptions::new().write(true).open(&file).unwrap();
                    seam::at(Step::Read, move || {
                        signal();
                        open.set_len(0).unwrap();
                        open.write_all(b"saved").unwrap();
                    });
                }
                "saved again" => {
                    seam::at(Step::Looked, save(b"saved", true));
                    let newer = save(b"newer", true);
                    seam::at(Step::Exchanged, move || {
                        newer();
                        signal();
                    });
                }
                "not put back" => {
                    seam::at(Step::Looked, save(b"saved", true));
                    seam::at(Step::Exchanged, move || {
                        seam::fail(io::ErrorKind::PermissionDenied);
                        signal();
                    });
                }
                other => panic!("{other}"),
            }
            let result = edit(&file);
            panic!("the signal did not end the edit: {result:?}");
        }

        /// The new text is the document from the exchange on, so another ob
        /// that finds it there waits until this one has settled.
        #[test]
        fn another_ob_waits_until_an_edit_has_settled() {
            for saved in [false, true] {
                let (_temp, file) = document();
                if saved {
                    seam::at(Step::Looked, seam::save(&file, b"saved", true));
                }
                let name = file.clone();
                seam::at(Step::Exchanged, move || {
                    let other = fs::File::open(name).unwrap().try_lock();
                    assert!(matches!(other, Err(fs::TryLockError::WouldBlock)));
                });
                assert_eq!(edit(&file).is_err(), saved);
                // Then it is free. A child another test starts meanwhile holds
                // a copy of the edit's handle until it execs, so the lock may
                // outlast the edit by moments, though never longer.
                let other = fs::File::open(&file).unwrap();
                let deadline = Instant::now() + Duration::from_secs(10);
                loop {
                    match other.try_lock() {
                        Ok(()) => break,
                        Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(e) => panic!("the edit left the document locked: {e:?}"),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn destination_write_failure_names_the_file_and_a_writable_alternative() {
    let Error::Command(_, message) = unwritable(
        "inventory.obi",
        &io::Error::from(io::ErrorKind::PermissionDenied),
    ) else {
        panic!("expected a destination error")
    };
    assert!(message.contains("inventory.obi: permission denied"));
    assert!(message.contains("regular file in a directory you can write"));
}

#[cfg(all(test, unix))]
#[test]
fn an_unresolvable_link_names_the_path_and_its_repair() {
    let tmp = tempfile::tempdir().unwrap();
    let link = tmp.path().join("cycle");
    std::os::unix::fs::symlink("cycle", &link).unwrap();
    let error = stage(link.to_str().unwrap(), b"{}", Over::Any)
        .err()
        .unwrap();
    let Error::Command(_, message) = error else {
        panic!("expected a write error")
    };
    assert!(message.contains("cannot resolve") && message.contains("cycle"));
    assert!(message.contains("hint: repair the link or give a writable file path"));
}
