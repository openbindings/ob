use crate::error::{Error, Result};
use crate::{obi, text};
use same_file::Handle;
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
};
use tempfile::Builder;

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

pub(crate) fn read(path: &str, writing: bool) -> Result<(obi::Loaded, Option<Handle>)> {
    if path == "-" || !writing {
        return Ok((versioned(path)?.loaded(path)?, None));
    }
    let failure = |e: io::Error| unreadable(path, &e);
    let lock = lock_current(path).map_err(failure)?;
    let bytes = obi::admitted(lock.as_file()).map_err(failure)?;
    let loaded = obi::Versioned::from_bytes(bytes).loaded(path)?;
    Ok((loaded, Some(lock)))
}

/// A document argument that is a path or `-`, read without fetching.
pub(crate) fn versioned(path: &str) -> Result<obi::Versioned> {
    if path == "-" {
        return Ok(obi::Reader::default().versioned(path)?);
    }
    let bytes = fs::File::open(path)
        .and_then(obi::admitted)
        .map_err(|e| unreadable(path, &e))?;
    Ok(obi::Versioned::from_bytes(bytes))
}

/// A file argument ob could not read; a missing one is named as J19 names it.
pub(crate) fn unreadable(path: &str, e: &io::Error) -> Error {
    let path = text::name(path);
    if e.kind() == io::ErrorKind::NotFound {
        return Error::usage(format!("{path} does not exist"));
    }
    Error::usage(format!("cannot read {path}: {}", obi::reason(e)))
}

pub(crate) fn create(path: &str, bytes: &[u8], force: bool) -> Result<()> {
    if path == "-" {
        return write(path, bytes, false);
    }
    if !force {
        if fs::symlink_metadata(path).is_ok() {
            return Err(exists(path));
        }
        return write(path, bytes, false);
    }
    loop {
        match lock_current(path) {
            // --force replaces the file as given, read-only or not, as cp -f does.
            Ok(_lock) => return write_as(path, bytes, true, false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(Error::usage(format!(
                    "cannot write {}: {}",
                    text::name(path),
                    obi::reason(&e)
                )));
            }
        }
        match write(path, bytes, false) {
            // Another creator just won. Lock and replace the published file.
            Err(Error::Command(crate::exit::Status::Refused, _)) => {
                // A dangling symlink also occupies an entry with no openable file.
                if fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()) {
                    return write(path, bytes, true);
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

/// Finish a complete sibling file before publishing the new directory entry.
/// persist_noclobber checks existence at publication, including racing creators.
/// An edit in place never replaces a file its owner made read-only: the
/// rename that publishes the edit would ignore the file's own mode, so the
/// edit is refused as the write it is (e2e-ci).
pub(crate) fn write(path: &str, bytes: &[u8], replace: bool) -> Result<()> {
    write_as(path, bytes, replace, replace)
}

fn write_as(path: &str, bytes: &[u8], replace: bool, protected: bool) -> Result<()> {
    if path == "-" {
        io::stdout().lock().write_all(bytes)?;
        return Ok(());
    }
    // Replace the contents of an existing document reached through a symlink.
    // A new file, including force-creation over a dangling link, uses its named path.
    // A name in a message escapes controls and the backslash (STYLE S3).
    let shown_path = text::name(path);
    let resolved = if replace && fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()) {
        match fs::canonicalize(path) {
            Ok(target) => Some(target),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(Error::usage(format!(
                    "cannot resolve {shown_path}: {}",
                    obi::reason(&e)
                )));
            }
        }
    } else {
        None
    };
    let dest = resolved.as_deref().unwrap_or_else(|| Path::new(path));
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let failure =
        |e: io::Error| Error::usage(format!("cannot write {shown_path}: {}", obi::reason(&e)));
    if protected {
        // Opening for writing changes nothing; it asks the system whether
        // this user may write the file, as an editor saving it in place would.
        match fs::OpenOptions::new().write(true).open(dest) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                let readonly = fs::metadata(dest).is_ok_and(|m| m.permissions().readonly());
                return Err(if readonly {
                    Error::usage(format!("cannot write {shown_path}: it is read-only"))
                } else {
                    failure(e)
                });
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(failure(e)),
            _ => {}
        }
    }
    let mut builder = Builder::new();
    builder.prefix(".ob-");
    #[cfg(unix)]
    if !replace {
        use std::os::unix::fs::PermissionsExt;
        // Like File::create, leave a new document subject to the caller's umask.
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut temp = builder.tempfile_in(parent).map_err(|e| {
        // The temporary file goes in the document's directory: name it.
        let parent = Path::new(path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_string_lossy();
        let shown = text::name(&parent);
        let path = &shown_path;
        match e.kind() {
            io::ErrorKind::NotFound => Error::usage(format!(
                "cannot write {path}: the directory {shown} does not exist"
            )),
            io::ErrorKind::NotADirectory => {
                Error::usage(format!("cannot write {path}: {shown} is not a directory"))
            }
            // The file may be writable, but every write publishes a new file
            // beside it, which its directory must allow (e2e2-ci).
            io::ErrorKind::PermissionDenied if replace => Error::usage(format!(
                "cannot write {path}: the directory {shown} is not writable, and ob replaces the file through a new one there"
            )),
            io::ErrorKind::PermissionDenied => Error::usage(format!(
                "cannot write {path}: the directory {shown} is not writable"
            )),
            _ => failure(e),
        }
    })?;
    temp.write_all(bytes).map_err(failure)?;
    if replace && let Ok(meta) = fs::metadata(dest) {
        temp.as_file()
            .set_permissions(meta.permissions())
            .map_err(failure)?;
    }
    temp.as_file().sync_all().map_err(failure)?;
    let result = if replace {
        temp.persist(dest)
    } else {
        temp.persist_noclobber(dest)
    };
    match result {
        Ok(_) => Ok(()),
        Err(e) if !replace && e.error.kind() == io::ErrorKind::AlreadyExists => Err(exists(path)),
        Err(e) => Err(failure(e.error)),
    }
}

/// Publish a planned edit only if the bytes that were used to plan it are still current.
pub(crate) fn replace(path: &str, old: &[u8], new: &[u8]) -> Result<()> {
    let _guard = lock_snapshot(path, old)?;
    write(path, new, true)
}

/// Lock `path` for a change planned from `old`, unless its bytes changed
/// meanwhile: then the change is refused, naming the file as given, and
/// running the command again plans it from what the file holds now.
pub(crate) fn lock_snapshot(path: &str, old: &[u8]) -> Result<Handle> {
    let file = lock_current(path).map_err(|e| unreadable(path, &e))?;
    let mut current = Vec::new();
    file.as_file()
        .take(old.len() as u64 + 1)
        .read_to_end(&mut current)?;
    if current != old {
        let name = text::name(path);
        return Err(Error::refused(format!(
            "{name} changed after ob read it; nothing was written\nhint: run the same command again to start from the file as it is now"
        )));
    }
    Ok(file)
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
