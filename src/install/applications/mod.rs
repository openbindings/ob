//! Applications registered with this ob: what `app:<name>` means wherever a
//! command takes an OBI, and the `ob runtime` commands.
pub(super) mod commands;
mod names;
mod registration;
mod store;

use super::folder::Unreadable;
use crate::{
    exit::Status,
    obi::{self, Loaded, Problem},
    text,
};
pub(crate) use registration::Origin;
use registration::Registration;
use store::Store;

type Result<T> = std::result::Result<T, Problem>;

/// The code of a failure of the registered applications.
const CODE: &str = "ERR_APPLICATION";
const PREFIX: &str = "app:";
/// What follows [PREFIX] where an ID does, which no name can start with. The
/// context store's key for an application is of this form, so what is stored
/// for one is never used for another registered later under its name.
const ID: &str = "id:";

/// Whether an argument names a registered application rather than a file.
pub(crate) fn is_application(argument: &str) -> bool {
    argument.starts_with(PREFIX)
}
fn argument(name: &str) -> String {
    format!("{PREFIX}{name}")
}
fn trouble(message: String) -> Problem {
    Problem::new(Status::Trouble, CODE, message)
}

/// The document an `app:` argument names: its exact bytes, and where they
/// came from when it was registered.
pub(crate) fn document(argument: &str) -> Result<(Vec<u8>, Origin)> {
    let (store, name) = found(argument)?;
    let (registration, bytes) =
        (store.document(&name)).map_err(|unread| unreadable(&store, &name, unread))?;
    Ok((bytes, registration.origin))
}

/// The context store's key for an `app:` argument.
pub(crate) fn key(argument: &str) -> Result<String> {
    if (argument.strip_prefix(PREFIX)).is_some_and(|rest| rest.starts_with(ID)) {
        return Ok(argument.to_owned());
    }
    let (store, name) = found(argument)?;
    let registration = (store.facts(&name)).map_err(|unread| unreadable(&store, &name, unread))?;
    Ok(key_of(&registration))
}
fn key_of(registration: &Registration) -> String {
    format!("{PREFIX}{ID}{}", registration.id)
}

/// A context store key as a person types it: the application's name, or the
/// key itself where no application found has its ID.
pub(crate) fn typed(key: &str) -> String {
    match held(key) {
        Ok(Some((_, name))) => argument(&name),
        _ => key.to_owned(),
    }
}

/// Whether no application has the ID in a context store key. Only where
/// every registration could be read: one that could not may be the one.
pub(crate) fn gone(key: &str) -> bool {
    matches!(held(key), Ok(None))
}

/// The application with the ID in a context store key. A registration ob
/// cannot read, when none of the others has it, is the failure.
fn held(key: &str) -> std::result::Result<Option<(Store, String)>, ()> {
    let id = (key.strip_prefix(PREFIX))
        .and_then(|rest| rest.strip_prefix(ID))
        .ok_or(())?;
    let Some(store) = Store::read().map_err(|_| ())? else {
        return Ok(None);
    };
    let mut unread = false;
    let names = store.names(|_| ()).map_err(|_| ())?;
    for name in names {
        match store.facts(&name) {
            Ok(registration) if registration.id == id => return Ok(Some((store, name))),
            Ok(_) | Err(Unreadable::Missing) => {}
            Err(_) => unread = true,
        }
    }
    if unread { Err(()) } else { Ok(None) }
}

/// The store and the name of the application an `app:` argument names.
fn found(argument: &str) -> Result<(Store, String)> {
    let rest = argument.strip_prefix(PREFIX).unwrap_or(argument);
    let found = if rest.starts_with(ID) {
        held(argument).unwrap_or_default()
    } else if names::shaped(rest) {
        Store::read()?.map(|store| (store, rest.to_owned()))
    } else {
        None
    };
    found.ok_or_else(|| absent(argument))
}

fn absent(argument: &str) -> Problem {
    let problem = obi::unread(
        obi::Unread::NotFound,
        None,
        format!("no application is registered as {}", text::name(argument)),
    );
    if std::fs::symlink_metadata(argument).is_ok() {
        return problem.hint(format!(
            "{} names the file",
            text::shell(&format!("./{argument}"))
        ));
    }
    problem.hint("ob runtime list shows the registered applications".into())
}

fn unreadable(store: &Store, name: &str, unread: Unreadable) -> Problem {
    let argument = argument(name);
    if matches!(unread, Unreadable::Missing) {
        return absent(&argument);
    }
    let message = format!(
        "cannot read {argument}: {}",
        unread.reason(&store.path(name))
    );
    let mut problem = obi::unread(obi::Unread::NotReadable, None, message);
    problem.hints = repairs(name, unread);
    problem
}
/// What to do about a registration ob cannot read.
fn repairs(name: &str, unread: Unreadable) -> Vec<String> {
    match unread {
        Unreadable::Exposed(problem) => problem.hints,
        Unreadable::Newer => vec![crate::storage::NEWER_HINT.to_owned()],
        _ => vec![format!("ob runtime remove {name} removes it")],
    }
}

/// Where the document a command read came from. A saved one keeps the origin
/// it was registered with, so it is still a fetched one if it was then.
pub(crate) fn origin(argument: &str, loaded: &Loaded) -> Origin {
    if let Some(saved) = &loaded.saved {
        return saved.clone();
    }
    if obi::is_url(argument) {
        return Origin::Url {
            location: text::uncredentialed(argument).into_owned(),
        };
    }
    // A pipe or a device, such as the /dev/fd path a shell gives a command's
    // output, says nothing of where its bytes came from.
    if argument == "-" || !std::fs::metadata(argument).is_ok_and(|meta| meta.is_file()) {
        return Origin::Unknown;
    }
    let path = std::path::absolute(argument).unwrap_or_else(|_| argument.into());
    Origin::File {
        location: path.to_string_lossy().into_owned(),
    }
}
