//! Applications registered with this ob: what `app:<name>` means wherever a
//! command takes an OBI, and the `ob runtime` commands.
mod bundled;
pub(super) mod commands;
mod differences;
mod exposure;
mod names;
pub(crate) mod paths;
mod registration;
mod review;
pub(crate) mod run;
pub(crate) mod runtime;
mod store;
pub(super) mod update;

use super::folder::Unreadable;
use crate::{
    exit::Status,
    obi::{self, Loaded, Problem},
    text,
};
pub(crate) use registration::Origin;
use registration::Registration;
use std::{
    borrow::Cow,
    sync::{Mutex, PoisonError},
};
use store::{Facts, Store};

type Result<T> = std::result::Result<T, Problem>;

/// The code of a failure of the registered applications.
const CODE: &str = "ERR_APPLICATION";
const PREFIX: &str = "app:";
/// What follows [PREFIX] where an ID does, which no name can start with. The
/// context store's key for an application is of this form, so what is stored
/// for one is never used for another registered later under its name.
const ID: &str = "id:";
/// The runtime's own OBI. No registration can have the name.
const RUNTIME: &str = "app:runtime";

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

/// The document that the words of a command were just read with, by its
/// [exactly] argument, for the call that they become. That call takes it, so it
/// does what was asked also where an update is accepted in between.
static ASKED: Mutex<Option<(String, Vec<u8>, Origin)>> = Mutex::new(None);
fn asked(argument: String, read: Loaded) {
    if let Some(origin) = read.origin {
        let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
        *asked = Some((argument, read.text.to_vec(), origin));
    }
}

/// The document an `app:` argument names: its exact bytes, and where they
/// came from when it was registered.
pub(crate) fn document(argument: &str) -> Result<(Vec<u8>, Origin)> {
    let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, bytes, origin)) = asked.take_if(|(of, ..)| of == argument) {
        return Ok((bytes, origin));
    }
    drop(asked);
    if argument == RUNTIME {
        let runtime = &bundled::RUNTIME;
        return Ok((runtime.document.into(), runtime.origin()));
    }
    let (store, (facts, bytes)) = found(argument, Store::document, |(facts, _)| facts)?;
    of_its_own(&store, &facts.registration)?;
    Ok((bytes, facts.registration.origin))
}

/// How ob names a document whose programs it asks about before one starts;
/// None for one that is the person's own. Only a path or a pipe is theirs where
/// no origin is given.
pub(crate) fn asked_about(argument: &str, origin: Option<&Origin>) -> Option<String> {
    let asked = if obi::is_url(argument) {
        text::public_url(argument).into_owned()
    } else {
        text::visible(argument).into_owned()
    };
    let Some(origin) = origin else {
        return obi::read_only(argument).then_some(asked);
    };
    match origin {
        // Nobody here chose the document by its content.
        Origin::Url {
            location,
            served_by,
            ..
        } => {
            let from = match obi::is_url(argument) {
                true => asked,
                false => format!("{asked} from {}", text::visible(location)),
            };
            Some(match served_by {
                Some(served_by) => format!("{from}, served by {},", text::visible(served_by)),
                None => from,
            })
        }
        Origin::Supplied => Some(format!("{asked}, which a call registered,")),
        Origin::File { .. } | Origin::Bundled { .. } | Origin::Piped => None,
    }
}

/// What a person who is asked for a key should know of the registered
/// application that gets it. None for any other document, whose argument says
/// where it is.
pub(crate) fn registered_from(argument: &str) -> Option<String> {
    if !is_application(argument) || argument == RUNTIME {
        return None;
    }
    let (_, facts) = found(argument, Store::facts, |facts| facts).ok()?;
    Some(commands::registered(&facts.registration))
}

/// The context store's key for an `app:` argument.
pub(crate) fn key(argument: &str) -> Result<String> {
    // Of an application named `id`, what [exactly] gives starts like a key.
    let its_key = |rest: &str| rest.starts_with(ID) && exact(argument).is_none();
    if argument == RUNTIME || argument.strip_prefix(PREFIX).is_some_and(its_key) {
        return Ok(argument.to_owned());
    }
    let (store, facts) = found(argument, Store::facts, |facts| facts)?;
    of_its_own(&store, &facts.registration)?;
    Ok(key_of(&facts.registration.id))
}
fn key_of(id: &str) -> String {
    format!("{PREFIX}{ID}{id}")
}
/// Refuses an application whose ID another one has too. ob gives each its
/// own, so one is a copy, and nobody can tell whose the stored sign-ins are.
fn of_its_own(store: &Store, registration: &Registration) -> Result<()> {
    let name = &registration.name;
    let Some(twin) = store.twin(name, &registration.id)? else {
        return Ok(());
    };
    // One that ob cannot read is no application, so it stands in nobody's way.
    if store.facts(&twin).is_err() {
        return Ok(());
    }
    let message = format!(
        "{} and {} have the same ID, so ob uses neither",
        argument(name),
        argument(&twin)
    );
    let hint = "ob runtime remove <name> removes the copy, and leaves what is stored";
    Err(trouble(message).hint(hint.into()))
}

/// The argument for one registration alone: its name, which messages show,
/// and its ID, so that a later one of the name is not taken for it.
fn exactly(registration: &Registration) -> String {
    format!("{PREFIX}{}:{ID}{}", registration.name, registration.id)
}
/// An `app:` argument as [exactly] gives it for the registration that has the
/// name now, so that each later read is of that one or of none. Any other
/// argument stays as it is, as one does that ob cannot read.
pub(crate) fn pinned(argument: &str) -> Cow<'_, str> {
    let read = || {
        let name = argument.strip_prefix(PREFIX)?;
        let store = Store::read().ok()?.filter(|_| names::shaped(name))?;
        Some(exactly(&store.facts(name).ok()?.registration))
    };
    read().map_or(argument.into(), Into::into)
}
fn exact(argument: &str) -> Option<(&str, &str)> {
    let (name, id) = argument.strip_prefix(PREFIX)?.split_once(':')?;
    Some((name, id.strip_prefix(ID)?))
}
/// An argument as messages show it, without the ID that [exactly] adds.
pub(crate) fn called(argument: &str) -> &str {
    exact(argument).map_or(argument, |(name, _)| &argument[..PREFIX.len() + name.len()])
}

/// A context store key as a person types it: the application's name, or the
/// key itself where no application found has its ID.
pub(crate) fn typed(key: &str) -> String {
    match held(key) {
        Ok(Some((_, facts))) => argument(&facts.registration.name),
        _ => key.to_owned(),
    }
}

/// Whether no application has the ID in a context store key. Only where
/// every registration could be read: one that could not may be the one.
pub(crate) fn gone(key: &str) -> bool {
    matches!(held(key), Ok(None))
}

/// Whether a context store key is that of an application ob does not find, as
/// one is whose record was damaged or deleted.
fn lost(key: &str) -> bool {
    key.strip_prefix(PREFIX)
        .is_some_and(|rest| rest.starts_with(ID))
        && !matches!(held(key), Ok(Some(_)))
}

/// The application with the ID in a context store key. A registration ob
/// cannot read, when none of the others has it, is the failure.
fn held(key: &str) -> std::result::Result<Option<(Store, Facts)>, ()> {
    let id = (key.strip_prefix(PREFIX))
        .and_then(|rest| rest.strip_prefix(ID))
        .ok_or(())?;
    let Some(store) = Store::read().map_err(|_| ())? else {
        return Ok(None);
    };
    let mut unread = false;
    for (_, facts) in store.all(|_| ()).map_err(|_| ())? {
        match facts {
            Ok(facts) if facts.registration.id == id => return Ok(Some((store, facts))),
            Ok(_) => {}
            Err(_) => unread = true,
        }
    }
    if unread { Err(()) } else { Ok(None) }
}

/// Whether the tool of `source` is this ob, where `key` is the context store's
/// key for the document that has it. It is for a document that this ob ships
/// and nobody has changed since. No other document can say it.
pub(crate) fn is_run_by_ob(key: &str, source: &openbindings::Source) -> bool {
    if key == RUNTIME {
        return bundled::RUNTIME.is_run_by(source);
    }
    let Ok(Some((_, facts))) = held(key) else {
        return false;
    };
    bundled::shipped(&facts.registration).is_some_and(|bundled| bundled.is_run_by(source))
}

/// The store, and what `read` gives of the application an `app:` argument
/// names. Where the argument says which registration it is, what was read says
/// whether it is that one: the name may have gone to another at any moment.
fn found<T>(
    argument: &str,
    read: fn(&Store, &str) -> store::Record<T>,
    facts: fn(&T) -> &Facts,
) -> Result<(Store, T)> {
    let rest = argument.strip_prefix(PREFIX).unwrap_or(argument);
    let named = |name: &str, id| -> Result<_> {
        Ok(Store::read()?.map(|store| (store, name.to_owned(), id)))
    };
    let place = if let Some((name, id)) = exact(argument) {
        named(name, Some(id))?
    } else if let Some(id) = rest.strip_prefix(ID) {
        let held = held(argument).unwrap_or_default();
        held.map(|(store, facts)| (store, facts.registration.name, Some(id)))
    } else if names::shaped(rest) {
        named(rest, None)?
    } else {
        None
    };
    let gone = || absent(called(argument));
    let (store, name, id) = place.ok_or_else(gone)?;
    let read = read(&store, &name).map_err(|unread| unreadable(&store, &name, unread))?;
    if id.is_some_and(|id| id != facts(&read).registration.id) {
        return Err(gone());
    }
    Ok((store, read))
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
        // The record may be whole, and either would lose it.
        Unreadable::Io(_) => vec![],
        Unreadable::Missing | Unreadable::Invalid => {
            let restore = bundled::named(name).map(|_| {
                format!("ob runtime restore {name} brings back the one that comes with ob")
            });
            let remove = format!("ob runtime remove {name} removes it");
            restore.into_iter().chain([remove]).collect()
        }
    }
}

/// The origin of a document read from the URL `asked`, which a redirect to
/// `last` answered, if one did.
pub(crate) fn served(asked: &str, last: Option<&str>) -> Origin {
    let location = text::uncredentialed(asked).into_owned();
    let served_by = last.map(|last| text::uncredentialed(last).into_owned());
    Origin::Url {
        shortened: asked.split('#').next() != Some(&*location),
        served_by: served_by.filter(|served_by| *served_by != location),
        location,
    }
}

/// Where the document a command read came from. A saved one keeps the origin
/// it was registered with, so it is still a fetched one if it was then.
pub(crate) fn origin(argument: &str, loaded: &Loaded) -> Result<Origin> {
    if let Some(origin) = &loaded.origin {
        return Ok(origin.clone());
    }
    if obi::is_url(argument) {
        return Ok(served(argument, None));
    }
    // Every read of an application gives its origin. If one did not, nobody
    // could say who vouches for the document.
    if is_application(argument) {
        let argument = called(argument);
        return Err(trouble(format!("cannot tell where {argument} came from")));
    }
    // A pipe or a device, such as the /dev/fd path a shell gives a command's
    // output, says nothing of where its bytes came from.
    if argument == "-" || std::fs::metadata(argument).is_ok_and(|meta| !meta.is_file()) {
        return Ok(Origin::Piped);
    }
    let path = std::path::absolute(argument).unwrap_or_else(|_| argument.into());
    Ok(Origin::File {
        location: path.to_string_lossy().into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tool of a source is this ob only for the very source that ob ships,
    /// in the document that ships it.
    #[test]
    fn only_a_shipped_source_is_run_by_this_ob() {
        let shipped: serde_json::Value = serde_json::from_str(bundled::RUNTIME.document).unwrap();
        let runs = |place: &str, key: &str, change: &dyn Fn(&mut serde_json::Value)| {
            let mut source = shipped["sources"]["ob"].clone();
            change(&mut source);
            let document = serde_json::json!({
                "openbindings": "0.2.0", "operations": {}, "sources": {key: source}
            });
            let read = crate::document_limits::validate(document.to_string().as_bytes()).unwrap();
            let document = read.conformant().unwrap();
            is_run_by_ob(place, &document.source(key).unwrap())
        };
        assert!(runs(RUNTIME, "ob", &|_| ()));
        for place in [
            "/tmp/runtime.obi.json",
            "https://a.test/app:runtime",
            "app:other",
        ] {
            assert!(!runs(place, "ob", &|_| ()), "{place}");
        }
        assert!(!runs(RUNTIME, "other", &|_| ()));
        assert!(!runs(RUNTIME, "ob", &|source| source["kind"] =
            "local.usage-7.6.r1".into()));
        assert!(!runs(RUNTIME, "ob", &|source| {
            let text = source["data"]["document"].as_str().unwrap();
            source["data"]["document"] = text.replace("cmd", " cmd").into();
        }));
        assert!(!runs(RUNTIME, "ob", &|source| {
            source.as_object_mut().unwrap().remove("data");
        }));
    }

    #[test]
    fn a_document_without_an_origin_never_becomes_the_persons_own() {
        for (argument, asks) in [
            ("https://a.test/x", true),
            ("app:acme", true),
            ("tasks.obi", false),
            ("-", false),
        ] {
            assert_eq!(asked_about(argument, None).is_some(), asks, "{argument}");
            let loaded = obi::Versioned::from_bytes(br#"{"openbindings":"0.2.0"}"#.to_vec())
                .loaded(argument)
                .unwrap_or_else(|_| panic!("{argument}"));
            assert!(loaded.origin.is_none());
            // Or it is refused, and never becomes a registration.
            let asked = origin(argument, &loaded).map_or(true, |origin| {
                asked_about(argument, Some(&origin)).is_some()
            });
            assert_eq!(asked, asks, "{argument}");
        }
    }
}
