//! PD-8 trial, not an API: registrations, one file to a group in a state
//! directory, so that a broken one is its own group's trouble alone. A file
//! holds the texts as given, which are admitted again whenever it is read.
use super::{
    EXPORT, MARKER,
    group::{GRANTS_BYTES, Group, OBI_BYTES, Revision, UNGRANTABLE, admit, digest, is_name},
    natives::{self, RUNTIME, TOOLKIT},
    refused, trouble,
};
use crate::{
    obi::{self, Problem},
    storage, text,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const SUFFIX: &str = ".group.json";
/// Room for both texts with every character of them escaped in two.
const STORED_BYTES: usize = 2 * (OBI_BYTES + GRANTS_BYTES) + 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    revision: u64,
    obi: String,
    grants: String,
}

fn path(state: &Path, name: &str) -> PathBuf {
    state.join(format!("{name}{SUFFIX}"))
}

/// Why a group cannot have this name, if it cannot: it is no name, or ob
/// answers it already. The whole tree is asked, aliases included, and so are
/// the words that ob answers with a hint.
fn unavailable(name: &str) -> Option<&'static str> {
    let removed = |(path, _): &(&str, &str)| path.split(' ').next() == Some(name);
    if !is_name(name) {
        Some("is not lowercase letters, digits and hyphens after a first letter")
    } else if [RUNTIME, TOOLKIT].contains(&name) {
        Some("is a group built into ob")
    } else if crate::commands::root().find_subcommand(name).is_some() {
        Some("is ob's own command")
    } else if crate::commands::topic(name).is_some() {
        Some("is an ob help topic")
    } else if crate::REMOVED.iter().any(removed) {
        Some("is a word ob answers with a hint")
    } else {
        None
    }
}

/// The names that have a registration, readable or not, in order. A state
/// directory that does not exist has none.
pub(super) fn names(state: &Path) -> Result<Vec<String>, Problem> {
    let listed = || -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(state)? {
            let file = entry?.file_name();
            let name = file.to_str().and_then(|file| file.strip_suffix(SUFFIX));
            names.extend(name.filter(|name| is_name(name)).map(str::to_owned));
        }
        names.sort_unstable();
        Ok(names)
    };
    match listed() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        listed => listed.map_err(|error| unusable(state, &error)),
    }
}

/// The group registered as `name`, if one is.
pub(super) fn load(state: &Path, name: &str) -> Result<Option<Group>, Problem> {
    let file = path(state, name);
    let bytes = match regular_bytes(&file, STORED_BYTES) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(trouble(format!(
                "cannot read the registration of {}: {}",
                text::name(name),
                obi::reason(&error)
            ))
            .hint(recovery(state)));
        }
    };
    let stored = serde_json::from_slice::<Stored>(&bytes);
    let whole = stored.is_ok();
    let barred = unavailable(name);
    let refuse = |why: &str| {
        let problem = refused(format!(
            "the registration of {} is refused: {}",
            text::name(name),
            text::visible(why)
        ))
        .hint(keep(&file, whole));
        let remove = typed(state, &format!("toolkit remove {name}"));
        if barred.is_none() {
            return problem.hint(format!(
                "only after that, {remove} deletes that file and frees the name; other groups are \
                 unaffected"
            ));
        }
        // Removal cannot make this name one that a registration can have.
        problem
            .hint(format!(
                "only after that, {remove} deletes that file; other groups are unaffected"
            ))
            .hint(format!(
                "to register texts saved from that file, use another name: no group can be \
                 registered as {}",
                text::name(name)
            ))
    };
    if let Some(why) = barred {
        return Err(refuse(&format!("its name {why}")));
    }
    let stored = stored.map_err(|_| refuse("its file is damaged"))?;
    if stored.revision == 0 {
        return Err(refuse("its file is damaged"));
    }
    let revision = Revision::Registered(stored.revision);
    let Stored { obi, grants, .. } = stored;
    admit(name, revision, obi, grants, &[&natives::TEXT])
        .map(Some)
        .map_err(|why| refuse(&why))
}

pub(super) fn register(
    state: &Path,
    name: &str,
    obi: &str,
    grants: &str,
) -> Result<String, Problem> {
    if let Some(why) = unavailable(name) {
        return Err(refused(format!(
            "a group cannot be named {}: it {why}",
            text::visible(&format!("{name:?}"))
        )));
    }
    let group = selected(name, 1, obi, grants)?;
    storage::private_dir(state).map_err(|error| unusable(state, &error))?;
    let _lock = lock(state)?;
    write(state, &group, false)?;
    Ok(format!("registered {name} at revision 1\n"))
}

/// Replace `expected`, the revision the caller means, or leave it active.
pub(super) fn refresh(
    state: &Path,
    name: &str,
    expected: &str,
    obi: &str,
    grants: &str,
) -> Result<String, Problem> {
    let number = expected.parse::<u64>().ok().filter(|number| *number > 0);
    let Some((number, next)) = number.and_then(|number| Some((number, number.checked_add(1)?)))
    else {
        return Err(trouble(format!(
            "{} is not a revision to replace; toolkit list shows them",
            text::visible(&format!("{expected:?}"))
        )));
    };
    registrable(name)?;
    let _lock = lock(state)?;
    let current = load(state, name)?.ok_or_else(|| unregistered(name))?;
    if current.revision != Revision::Registered(number) {
        return Err(refused(format!(
            "{name} is at {}, not revision {number}; nothing changed",
            current.revision
        )));
    }
    let group = selected(name, next, obi, grants)
        .map_err(|problem| problem.hint(format!("{name} stays at revision {number}")))?;
    write(state, &group, true)?;
    Ok(format!("refreshed {name} to revision {next}\n"))
}

/// The file is not read, so a broken registration can be removed too.
pub(super) fn remove(state: &Path, name: &str) -> Result<String, Problem> {
    registrable(name)?;
    let _lock = lock(state)?;
    match fs::remove_file(path(state, name)) {
        Ok(()) => Ok(format!("removed {name}\n")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(unregistered(name)),
        Err(error) => Err(trouble(format!(
            "cannot remove {name}: {}",
            obi::reason(&error)
        ))),
    }
}

/// A line for each registration, or with `long` the entry that help has, and
/// for one that cannot be served the reason and what to do about it.
pub(super) fn list(state: &Path, long: bool) -> Result<String, Problem> {
    let mut lines = String::new();
    for name in names(state)? {
        match load(state, &name) {
            Ok(Some(group)) if long => {
                for line in group.summary().entry(&name) {
                    lines.push_str(&format!("{line}\n"));
                }
            }
            Ok(Some(group)) => {
                let obi = digest(&group.obi);
                lines.push_str(&format!("{name}\t{}\tsha256:{obi}\n", group.revision));
            }
            // Removed since the names were read.
            Ok(None) => {}
            Err(problem) if long => {
                lines.push_str(&format!("{name}: unavailable\n  {}\n", problem.message));
                for hint in &problem.hints {
                    lines.push_str(&format!("  hint: {hint}\n"));
                }
            }
            Err(problem) => {
                lines.push_str(&format!("{name}\tunavailable\t{}\n", problem.message));
            }
        }
    }
    Ok(lines)
}

/// What [copy] gives of one registration.
#[derive(Serialize)]
struct Copied<'a> {
    name: &'a str,
    revision: u64,
    obi: &'a str,
    grants: &'a str,
}

/// The registration of `name` as one line of JSON, with both texts as given.
/// It is loaded once, as for a call, so the revision and the texts are of one
/// registration, and one that cannot be served is not copied. Nothing is
/// locked or written.
pub(super) fn copy(state: &Path, name: &str) -> Result<String, Problem> {
    registrable(name)?;
    let group = load(state, name)?.ok_or_else(|| unregistered(name))?;
    let Revision::Registered(revision) = group.revision else {
        unreachable!("a built-in group is never stored")
    };
    let copied = Copied {
        name: &group.name,
        revision,
        obi: &group.obi,
        grants: &group.grants,
    };
    let copied = serde_json::to_string(&copied).expect("texts and a number are JSON");
    Ok(format!("{copied}\n"))
}

/// The two files a person gives, admitted as `name` would be when it is read.
fn selected(name: &str, revision: u64, obi: &str, grants: &str) -> Result<Group, Problem> {
    let obi = given("OBI", obi, OBI_BYTES)?;
    let grants = given("grants", grants, GRANTS_BYTES)?;
    let revision = Revision::Registered(revision);
    admit(name, revision, obi, grants, &[&natives::TEXT]).map_err(|why| {
        let problem = refused(format!(
            "the application is refused: {}",
            text::visible(&why)
        ));
        if !why.ends_with(UNGRANTABLE) {
            return problem;
        }
        let ids: Vec<&str> = natives::TEXT.iter().map(|native| native.id).collect();
        problem.hint(format!(
            "a registered group can be granted {}; ob {EXPORT} --help describes a pair to register",
            text::series(&ids, "and")
        ))
    })
}

fn given(what: &str, file: &str, limit: usize) -> Result<String, Problem> {
    let failed = |why: String| {
        trouble(format!(
            "cannot read the {what} {}: {why}",
            text::name(file)
        ))
    };
    let bytes = regular_bytes(Path::new(file), limit).map_err(|e| failed(obi::reason(&e)))?;
    String::from_utf8(bytes).map_err(|_| failed("it is not UTF-8".to_owned()))
}

/// A regular file of at most `limit` bytes. Its kind is looked at before it
/// is opened and again once open, when a FIFO that has taken its place is
/// not waited for.
fn regular_bytes(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let regular = |meta: fs::Metadata| {
        if meta.is_dir() {
            Err(io::ErrorKind::IsADirectory.into())
        } else if !meta.is_file() {
            Err(io::Error::other("it is not a regular file"))
        } else {
            Ok(())
        }
    };
    regular(fs::metadata(path)?)?;
    #[allow(unused_mut)]
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.read(true).open(path)?;
    regular(file.metadata()?)?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::other(format!("it is longer than {limit} bytes")));
    }
    Ok(bytes)
}

/// Held for a whole change, so that no other `ob` changes the state between
/// what this one read and what it writes.
fn lock(state: &Path) -> Result<File, Problem> {
    File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.join(".lock"))
        .and_then(|file| file.lock().map(|()| file))
        .map_err(|error| unusable(state, &error))
}

/// Publish a registration with one rename: a reader has the old or the new.
fn write(state: &Path, group: &Group, replace: bool) -> Result<(), Problem> {
    let Revision::Registered(revision) = group.revision else {
        unreachable!("a built-in group is never stored")
    };
    let stored = Stored {
        revision,
        obi: group.obi.clone(),
        grants: group.grants.clone(),
    };
    let bytes = serde_json::to_vec(&stored).expect("texts and a number are JSON");
    let dest = path(state, &group.name);
    let written = || -> io::Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(state)?;
        temp.write_all(&bytes)?;
        temp.as_file().sync_all()?;
        if replace {
            temp.persist(&dest).map_err(|failed| failed.error)?;
        } else {
            temp.persist_noclobber(&dest)
                .map_err(|failed| failed.error)?;
        }
        Ok(())
    };
    written().map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => refused(format!("{} is already registered", group.name))
            .hint("toolkit refresh replaces a revision of it".to_owned()),
        _ => trouble(format!(
            "cannot register {}: {}",
            group.name,
            obi::reason(&error)
        )),
    })
}

/// Whether `name` can have a file at all, before a path is made of it.
fn registrable(name: &str) -> Result<(), Problem> {
    if is_name(name) {
        Ok(())
    } else {
        Err(trouble(format!(
            "{} is not the name of a group",
            text::visible(&format!("{name:?}"))
        )))
    }
}

fn unregistered(name: &str) -> Problem {
    trouble(format!("no group is registered as {name}"))
}

fn unusable(state: &Path, error: &io::Error) -> Problem {
    let hint = if error.kind() == io::ErrorKind::NotFound {
        "check the path of the state directory; one that does not exist has no registrations to \
         refresh or remove"
            .to_owned()
    } else {
        recovery(state)
    };
    trouble(format!(
        "cannot use the registrations in {}: {}",
        text::name(&state.to_string_lossy()),
        obi::reason(error)
    ))
    .hint(hint)
}

/// What to do before a refused registration is changed: its file can be the
/// only copy of its texts. `whole` is whether both can be read from it.
fn keep(file: &Path, whole: bool) -> String {
    let file = file.to_string_lossy();
    let file = text::document_argument(&file);
    if whole {
        format!(
            "{file} still has both texts, as its JSON strings obi and grants; save each as decoded \
             text, not as quoted and escaped JSON, to a file of its own before changing anything"
        )
    } else {
        format!(
            "{file} can be the only copy of its texts; copy that file to another directory \
             before changing anything"
        )
    }
}

/// The placeholder is quoted since a shell takes a bare one for a redirection.
fn recovery(state: &Path) -> String {
    format!(
        "{} writes this build's toolkit to a new directory; it restores no registration and \
         changes nothing here",
        typed(state, "runtime recover '<new-state>'")
    )
}

/// A command of a group as a person types it for this state directory.
fn typed(state: &Path, words: &str) -> String {
    let state = state.to_string_lossy();
    format!("ob {MARKER} {} -- {words}", text::document_argument(&state))
}
