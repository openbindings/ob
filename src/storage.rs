use crate::error::{Error, Result};
use crate::{exit::Status, obi, text};
use same_file::Handle;
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::{Builder, NamedTempFile};

/// Serialize ob writers of one document. A waiter may have opened the old
/// inode before its predecessor renamed the file; retry on the new inode.
fn lock_current(path: &str) -> io::Result<Handle> {
    loop {
        regular(&fs::metadata(path)?)?;
        let file = fs::File::open(path)?;
        regular(&file.metadata()?)?;
        file.lock()?;
        let locked = Handle::from_file(file)?;
        if locked == Handle::from_path(path)? {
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
    if path == "-" {
        return write(path, bytes);
    }
    if !force {
        if fs::symlink_metadata(path).is_ok() {
            return Err(exists(path));
        }
        return write(path, bytes);
    }
    loop {
        match lock_current(path) {
            // --force replaces the file as given, read-only or not, as cp -f does.
            Ok(_lock) => return stage(path, bytes, Over::Any)?.publish(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(unwritable(path, &e)),
        }
        match write(path, bytes) {
            // Another creator just won. Lock and replace the published file.
            Err(Error::Command(Status::Refused, _)) => {
                // A dangling symlink also occupies an entry with no openable file.
                if fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()) {
                    return stage(path, bytes, Over::Any)?.publish();
                }
            }
            result => return result,
        }
    }
}

fn exists(path: &str) -> Error {
    Error::refused(format!(
        "{} already exists; give --force to replace it",
        text::name(path)
    ))
}

/// Write a new document, or to standard output for `-`. An edit of an
/// existing one publishes through [replace].
pub(crate) fn write(path: &str, bytes: &[u8]) -> Result<()> {
    if path == "-" {
        io::stdout().lock().write_all(bytes)?;
        return Ok(());
    }
    stage(path, bytes, Over::Nothing)?.publish()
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
/// temporary name that goes when this does. Publishing it is one rename, so
/// what decides whether to publish can come last.
pub(crate) struct Staged<'a> {
    path: &'a str,
    dest: PathBuf,
    temp: NamedTempFile,
    over: Over,
}

/// The new text of an edit in place, ready to replace the document it was
/// planned from ([Staged::replace]).
pub(crate) fn edit<'a>(path: &'a str, bytes: &[u8]) -> Result<Staged<'a>> {
    stage(path, bytes, Over::Document)
}

fn stage<'a>(path: &'a str, bytes: &[u8], over: Over) -> Result<Staged<'a>> {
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
                )));
            }
        }
    } else {
        None
    };
    let dest = resolved.unwrap_or_else(|| PathBuf::from(path));
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let failure = |e: io::Error| unwritable(path, &e);
    if over == Over::Document {
        // Opening for writing changes nothing; it asks the system whether
        // this user may write the file, as an editor saving it in place would.
        match fs::OpenOptions::new().write(true).open(&dest) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                let readonly = fs::metadata(&dest).is_ok_and(|m| m.permissions().readonly());
                return Err(if readonly {
                    Error::usage(format!(
                        "cannot write {}: it is read-only",
                        text::name(path)
                    ))
                } else {
                    failure(e)
                });
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(failure(e)),
            _ => {}
        }
    }
    // The file whose permissions the new text takes. Where there is none, a
    // new document is subject to the caller's umask, as File::create leaves
    // it, a dangling link's included; the copy of another stays private
    // until it has the other's permissions.
    let model = if replace {
        fs::metadata(&dest).ok()
    } else {
        None
    };
    let temp = temporary(parent, model.is_some()).map_err(|e| no_sibling(path, &e, replace))?;
    temp.as_file().write_all(bytes).map_err(failure)?;
    if let Some(meta) = model {
        temp.as_file()
            .set_permissions(meta.permissions())
            .map_err(failure)?;
    }
    temp.as_file().sync_all().map_err(failure)?;
    #[cfg(test)]
    seam::reached(seam::Step::Written);
    Ok(Staged {
        path,
        dest,
        temp,
        over,
    })
}

/// A file in `dir` under a temporary name, its owner's alone when `private`,
/// that goes when this does. It is opened here, and written through
/// `as_file`, so that a failure is the system's, which `obi::reason` words:
/// the library's own add the temporary file's path to the text.
pub(crate) fn temporary(dir: &Path, private: bool) -> io::Result<NamedTempFile> {
    Builder::new().prefix(".ob-").make_in(dir, |path| {
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = private;
        options.open(path)
    })
}

/// A name in a message escapes controls and the backslash (STYLE S3).
fn unwritable(path: &str, e: &io::Error) -> Error {
    Error::usage(format!(
        "cannot write {}: {}",
        text::name(path),
        obi::reason(e)
    ))
}

/// Why the file that is to become `path` could not be created beside it: the
/// temporary file goes in the document's directory, so a failure names it.
fn no_sibling(path: &str, e: &io::Error, replace: bool) -> Error {
    let parent = Path::new(path)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .to_string_lossy();
    let shown = text::name(&parent);
    let name = text::name(path);
    match e.kind() {
        io::ErrorKind::NotFound => Error::usage(format!(
            "cannot write {name}: the directory {shown} does not exist"
        )),
        io::ErrorKind::NotADirectory => {
            Error::usage(format!("cannot write {name}: {shown} is not a directory"))
        }
        // The file may be writable, but every write publishes a new file
        // beside it, which its directory must allow (e2e2-ci).
        io::ErrorKind::PermissionDenied if replace => Error::usage(format!(
            "cannot write {name}: the directory {shown} is not writable, and ob replaces the file through a new one there"
        )),
        io::ErrorKind::PermissionDenied => Error::usage(format!(
            "cannot write {name}: the directory {shown} is not writable"
        )),
        _ => unwritable(path, e),
    }
}

impl Staged<'_> {
    /// Publish over the document, if it still holds `old`, the bytes the edit
    /// was planned from. An editor takes no lock, so the comparison comes
    /// last and only the rename follows it: the text is already written.
    pub(crate) fn replace(self, old: &[u8]) -> Result<()> {
        let snapshot = lock_snapshot(self.path, old)?;
        #[cfg(test)]
        seam::reached(seam::Step::Compared);
        // The destination, then the name, which differ where it is a symlink.
        let names = [self.dest.as_path(), Path::new(self.path)];
        if !names.into_iter().all(|name| snapshot.is_still(name)) {
            return Err(changed(self.path));
        }
        self.publish()
    }

    /// One rename. A new document's checks that its name is free, so racing
    /// creators cannot replace each other.
    fn publish(self) -> Result<()> {
        let result = match self.over {
            Over::Nothing => self.temp.persist_noclobber(&self.dest),
            Over::Any | Over::Document => self.temp.persist(&self.dest),
        };
        match result {
            Ok(_) => Ok(()),
            Err(e)
                if self.over == Over::Nothing && e.error.kind() == io::ErrorKind::AlreadyExists =>
            {
                Err(exists(self.path))
            }
            Err(e) => Err(unwritable(self.path, &e.error)),
        }
    }
}

/// Publish a planned edit only if the bytes that were used to plan it are still current.
pub(crate) fn replace(path: &str, old: &[u8], new: &[u8]) -> Result<()> {
    edit(path, new)?.replace(old)
}

/// A document locked while it held the bytes a change was planned from.
pub(crate) struct Snapshot {
    file: Handle,
    /// The file as it was before its bytes were read.
    seen: fs::Metadata,
}
impl Snapshot {
    /// Whether `name` is this file, with no write since its bytes were read:
    /// one look, where reading them again would leave time for a save.
    fn is_still(&self, name: &Path) -> bool {
        Handle::from_path(name).is_ok_and(|now| {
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
    let file = lock_current(path).map_err(unreadable)?;
    let seen = file.as_file().metadata().map_err(unreadable)?;
    let mut current = Vec::new();
    file.as_file()
        .take(old.len() as u64 + 1)
        .read_to_end(&mut current)
        .map_err(unreadable)?;
    if current != old {
        return Err(changed(path));
    }
    Ok(Snapshot { file, seen })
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

pub(crate) fn diff(name: &str, before: &str, after: &str) -> Result<()> {
    diff_to(&mut io::stdout().lock(), name, before, after)
}

pub(crate) fn diff_to(out: &mut impl Write, name: &str, before: &str, after: &str) -> Result<()> {
    // A header names the document as every line does, controls escaped,
    // so a file name holding a newline stays on its header line.
    // A tool such as patch reads the name, so a backslash stays as it is.
    let name = &text::visible(name);
    // Millions of empty lines are admissible in 32 MiB of JSON. Switch to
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
                write!(out, "{sign}{line}")?;
            }
            if !body.is_empty() && !body.ends_with('\n') {
                writeln!(out, "\n\\ No newline at end of file")?;
            }
        }
        out.flush()?;
        return Ok(());
    }
    let diff = similar::TextDiff::from_lines(before, after);
    write!(out, "{}", diff.unified_diff().header(name, name))?;
    Ok(())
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
    use std::{cell::RefCell, fs, path::Path};

    #[derive(Clone, Copy, PartialEq)]
    pub(crate) enum Step {
        /// The new text is written and synced, under its temporary name.
        Written,
        /// The file was found to hold the bytes the edit was planned from.
        Compared,
    }
    type Save = Box<dyn FnOnce()>;
    thread_local! {
        static SAVE: RefCell<Option<(Step, Save)>> = const { RefCell::new(None) };
    }
    /// Run `save` when this thread's next write reaches `step`.
    pub(crate) fn at(step: Step, save: impl FnOnce() + 'static) {
        SAVE.set(Some((step, Box::new(save))));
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
        if let Some((_, save)) = SAVE.with_borrow_mut(|s| s.take_if(|(at, _)| *at == step)) {
            save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An editor takes no lock, so its save can land at any moment of a
    /// write: while the new text is written and synced, which takes
    /// milliseconds, or after the comparison. Neither an editor that
    /// renames a new file over the old nor one that writes in place loses
    /// its save, and the edit is refused (STYLE S4).
    #[test]
    fn a_save_made_while_an_edit_is_written_is_kept_and_the_edit_refused() {
        for step in [seam::Step::Written, seam::Step::Compared] {
            for rename in [false, true] {
                let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
                let file = temp.path().join("doc.obi.json");
                let path = file.to_str().unwrap();
                fs::write(&file, b"as read").unwrap();
                seam::at(step, seam::save(&file, b"saved", rename));
                refused(replace(path, b"as read", b"edited"));
                assert_eq!(fs::read(&file).unwrap(), b"saved");
                assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
            }
        }
    }

    /// A save that puts a file where a symlink was leaves the link's target
    /// as ob read it: the name no longer reaches it.
    #[cfg(unix)]
    #[test]
    fn a_save_over_a_symlink_is_kept_and_the_edit_refused() {
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let target = temp.path().join("target");
        let link = temp.path().join("link");
        fs::write(&target, b"as read").unwrap();
        std::os::unix::fs::symlink("target", &link).unwrap();
        seam::at(seam::Step::Compared, seam::save(&link, b"saved", true));
        refused(replace(link.to_str().unwrap(), b"as read", b"edited"));
        assert_eq!(fs::read(&link).unwrap(), b"saved");
        assert_eq!(fs::read(&target).unwrap(), b"as read");
        // With no save, an edit reaches the document through its link.
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("target", &link).unwrap();
        replace(link.to_str().unwrap(), b"as read", b"edited").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"edited");
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    }

    fn refused(result: Result<()>) {
        let Err(Error::Problem(problem)) = result else {
            panic!("{result:?}");
        };
        assert_eq!(problem.code, "ERR_DOCUMENT_CHANGED");
    }
}
