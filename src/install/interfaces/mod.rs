//! Applications registered with this ob: what `interface:<name>` means wherever a
//! command takes an OBI, and the `ob runtime` commands.
mod ask;
mod bundled;
pub(super) mod commands;
mod differences;
mod exposure;
mod former;
mod names;
pub(super) mod own;
pub(crate) mod paths;
mod registration;
mod review;
pub(crate) mod run;
pub(crate) mod runtime;
mod store;
pub(super) mod update;
pub(crate) use update::binding_told;

use super::folder::Unreadable;
use crate::{
    exit::Status,
    obi::{self, Loaded, Problem},
    run::Run,
    service::store::{self as contexts, Began, Key, Lookup},
    text,
};
use openbindings::{DocumentValidation, VersionRefusal};
pub(crate) use registration::Origin;
use registration::Registration;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use store::{Facts, Store};

type Result<T> = std::result::Result<T, Problem>;

/// The code of a failure of the registered interfaces.
const CODE: &str = "ERR_REGISTERED_INTERFACE";
const PREFIX: &str = "interface:";
/// What follows [PREFIX] where an ID does, which no name can start with. The
/// context store's key for an application is of this form, so what is stored
/// for one is never used for another registered later under its name.
const ID: &str = "id:";
/// The runtime's own OBI. No registration can have the name.
const RUNTIME: &str = "interface:runtime";

/// Whether an argument names a registered interface rather than a file.
pub(crate) fn is_interface(argument: &str) -> bool {
    argument.starts_with(PREFIX)
}
fn argument(name: &str) -> String {
    format!("{PREFIX}{name}")
}
fn trouble(message: String) -> Problem {
    Problem::new(Status::Trouble, CODE, message)
}

/// The one read that a call makes of a registration: which one it is, with its
/// document, or why ob could not read it. The [run](Run) of the call has it,
/// and all that the call does is by this, also where an update is accepted
/// since or the name goes to another registration.
pub(crate) struct Taken {
    /// How the call names the document from then on: as [exactly] does, or as
    /// it was given where ob could not read it.
    argument: String,
    read: Result<(Registration, Arc<[u8]>)>,
    /// What was stored for the sources of the operation at that moment, by their
    /// keys. A source of which ob could not tell quietly is left out.
    stored: BTreeMap<String, Began>,
    /// The document as it was judged for that, for the one that reads it next:
    /// a large one takes long to read twice.
    validated: Mutex<Option<Validated>>,
}
type Validated = std::result::Result<DocumentValidation, VersionRefusal>;
/// What became of a registration since a call read it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Since {
    Same,
    /// It has another version now, or ob cannot read it.
    Changed,
    Removed,
}
impl Taken {
    /// None for an argument that names no registration.
    pub(crate) fn by(argument: &str) -> Option<Self> {
        if !is_interface(argument) || argument == RUNTIME {
            return None;
        }
        let read = read(argument).map(|(its, bytes)| (its, bytes.into()));
        let argument = match &read {
            Ok((registration, _)) => exactly(registration),
            Err(_) => argument.to_owned(),
        };
        Some(Self {
            argument,
            read,
            stored: BTreeMap::new(),
            validated: Mutex::default(),
        })
    }
    /// Reads what is stored for this operation and its steps, so that it and the document are
    /// of one moment. False where the registration has another version by now:
    /// the call has done nothing yet, and begins again.
    pub(crate) fn begins(&mut self, operation: &str) -> bool {
        let validated = self.document().map(crate::document_limits::validate);
        let document = (validated.as_ref()).and_then(|it| it.as_ref().ok()?.conformant());
        self.validated = Mutex::new(validated);
        let operation = (document.as_ref()).and_then(|it| it.operation_identified_by(operation));
        let (Some(document), Some(operation)) = (&document, operation) else {
            return true;
        };
        let own = operation.bindings();
        let own = own.iter().map(|binding| binding.source());
        // A graph calls other operations of the document, at the same version.
        let graph = own.clone().any(|source| source.kind() == ob_graph::KIND);
        let sources: Vec<_> = match document.sources().filter(|_| graph) {
            Some(all) => all.into_iter().collect(),
            None => own.collect(),
        };
        #[cfg(test)]
        crate::loopback::begins();
        // A call whose document has native references uses nothing stored. It
        // asks only whether there is something.
        let opens = !document.uses_native_references();
        let stored = contexts::at_the_start(&self.argument, &sources, opens, || self.since());
        stored.map(|stored| self.stored = stored).is_some()
    }
    pub(crate) fn since(&self) -> Since {
        let Ok((then, _)) = &self.read else {
            return Since::Same;
        };
        // One read tells, also where its name goes to and fro between two.
        let name = format!("{PREFIX}{}", then.name);
        match found(&name, Store::facts, |facts| facts) {
            Ok((_, now)) if now.registration.id != then.id => Since::Removed,
            Ok((_, now)) if now.registration.digest == then.digest => Since::Same,
            Err(_) if gone(&format!("{PREFIX}{ID}{}", then.id)) => Since::Removed,
            _ => Since::Changed,
        }
    }
    pub(crate) fn stored(&self, source: &str) -> Option<&Lookup> {
        self.stored.get(source).map(|(_, found)| found)
    }
    pub(crate) fn key(&self, source: &str) -> Option<&Key> {
        self.stored.get(source)?.0.as_ref()
    }
    pub(crate) fn argument(&self) -> &str {
        &self.argument
    }
    fn document(&self) -> Option<&[u8]> {
        self.read.as_ref().ok().map(|(_, bytes)| &**bytes)
    }
}
/// What the call of this thread read, where `argument` is how it names that.
fn taken(argument: &str) -> Option<Result<(Registration, Arc<[u8]>)>> {
    let run = Run::here();
    let taken = run.taken().filter(|taken| taken.argument == argument)?;
    Some(taken.read.clone())
}
/// The document that [document] gives for `argument`, where the call of this
/// thread has judged it as it began and nobody has taken that yet.
pub(crate) fn validated(argument: &str) -> Option<Validated> {
    let run = Run::here();
    let taken = run.taken().filter(|taken| taken.argument == argument)?;
    taken.validated.lock().ok()?.take()
}
fn read(argument: &str) -> Result<(Registration, Vec<u8>)> {
    let (store, (facts, bytes)) = found(argument, Store::document, |(facts, _)| facts)?;
    of_its_own(&store, &facts.registration)?;
    Ok((facts.registration, bytes))
}

/// The document an `interface:` argument names: its exact bytes, and where they
/// came from when it was registered.
pub(crate) fn document(argument: &str) -> Result<(Vec<u8>, Origin)> {
    if argument == RUNTIME {
        let runtime = &bundled::RUNTIME;
        return Ok((runtime.document.into(), runtime.origin()));
    }
    let (registration, bytes) = match taken(argument) {
        Some(read) => read.map(|(its, bytes)| (its, bytes.to_vec()))?,
        None => read(argument)?,
    };
    Ok((bytes, registration.origin))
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
    if !is_interface(argument) || argument == RUNTIME {
        return None;
    }
    let registration = match taken(argument) {
        Some(read) => read.ok()?.0,
        None => {
            found(argument, Store::facts, |facts| facts)
                .ok()?
                .1
                .registration
        }
    };
    Some(commands::registered(&registration))
}

/// The context store's key for an `interface:` argument.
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

/// What tells the versions of one registration apart, of a fingerprint: 128 bits,
/// since Windows leaves a record little room. Who forged one would mislead only
/// the store of the person who accepted both versions.
pub(crate) fn mark(version: &str) -> &str {
    let digits = version.strip_prefix("sha256:").unwrap_or(version);
    digits.get(..32).unwrap_or(digits)
}
/// Whether `version`, a [mark], is the one registered under a context store key.
/// None where ob cannot tell.
pub(crate) fn is_version(key: &str, version: &str) -> Option<bool> {
    let held = held(key).ok()?;
    Some(match held {
        Some((_, facts)) => mark(&facts.registration.digest) == version,
        None => version == REMOVED,
    })
}
/// In place of the version of a registration that a person removed.
pub(crate) const REMOVED: &str = "removed";
/// The fingerprint of the version that is registered under such a key.
pub(crate) fn version(key: &str) -> Option<String> {
    Some(held(key).ok()??.1.registration.digest)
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

/// Whether the tool of `source` is this ob, where `argument` is how the call
/// names the document that has it. It is for a document that this ob ships and
/// nobody had changed when the call read it. No other document can say it.
pub(crate) fn is_run_by_ob(argument: &str, source: &openbindings::Source) -> bool {
    let shipped = match taken(argument) {
        _ if argument == RUNTIME => Some(&bundled::RUNTIME),
        Some(Ok((registration, _))) => bundled::shipped(&registration),
        _ => None,
    };
    shipped.is_some_and(|bundled| bundled.is_run_by(source))
}

/// The store, and what `read` gives of the application an `interface:` argument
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
        return Err(another(called(argument)));
    }
    Ok((store, read))
}

fn absent(argument: &str) -> Problem {
    let problem = obi::unread(
        obi::Unread::NotFound,
        None,
        format!("no interface is registered as {}", text::name(argument)),
    );
    if std::fs::symlink_metadata(argument).is_ok() {
        return problem.hint(format!(
            "{} names the file",
            text::shell(&format!("./{argument}"))
        ));
    }
    problem.hint("ob runtime list shows the registered interfaces".into())
}

/// The one that a call began with is gone, and its name leads to another.
fn another(argument: &str) -> Problem {
    let message = format!(
        "{} was removed after this call began, and another registration has the name now",
        text::name(argument)
    );
    obi::unread(obi::Unread::NotFound, None, message)
        .hint("run the command again to call that one".into())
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
    problem.hints = repairs(store, name, unread);
    problem
}
/// What to do about a registration ob cannot read.
fn repairs(store: &Store, name: &str, unread: Unreadable) -> Vec<String> {
    match unread {
        Unreadable::Exposed(problem) => problem.hints,
        // Damage in two places can look like this too.
        Unreadable::Newer => {
            let mut hint = crate::storage::NEWER_HINT.to_owned();
            if let Some(aside) = store.aside(name) {
                hint.push_str(". If no newer ob wrote it, it is damaged: ");
                hint.push_str(&aside);
            }
            vec![hint]
        }
        // The record may be whole, and either would lose it.
        Unreadable::Io(_) => vec![],
        Unreadable::Missing | Unreadable::Invalid => {
            let does = match store.is_a_persons(name) {
                Some(true) => None,
                Some(false) => Some("brings back the one that comes with ob"),
                None => Some(
                    "puts the one that comes with ob in its place; ob cannot tell whose this one was",
                ),
            };
            let restore = (does.filter(|_| bundled::named(name).is_some()))
                .map(|does| format!("ob runtime restore {name} {does}"));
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
    if is_interface(argument) {
        let argument = called(argument);
        return Err(trouble(format!("cannot tell where {argument} came from")));
    }
    // A pipe or a device, such as the /dev/fd path a shell gives a command's
    // output, says nothing of where its bytes came from.
    if argument == "-"
        || obi::is_device(argument)
        || std::fs::metadata(argument).is_ok_and(|meta| !meta.is_file())
    {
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
            "https://a.test/interface:runtime",
            "interface:other",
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
            ("interface:acme", true),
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
