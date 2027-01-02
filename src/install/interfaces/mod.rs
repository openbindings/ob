//! A command reads one file or address and uses those same bytes to invoke it.
mod ask;
pub(super) mod names;
pub(super) mod operations;

/// An operation used only as a dependency isn't a command of this file.
/// Unbound operations without a declared use still deserve a diagnostic.
fn commands_of(
    document: &openbindings::ConformantDocument,
    exposure: ob_expose::Exposure,
) -> ob_expose::Exposure {
    let uses: std::collections::HashSet<_> = document
        .dependencies()
        .into_iter()
        .flatten()
        .map(|d| d.operation_key().into_owned())
        .collect();
    exposure.retain_commands(|op| !uses.contains(op.key()) || !op.bindings().is_empty())
}
pub(crate) mod paths;
pub(crate) mod run;
use crate::{
    network::Served,
    obi::{self, Problem},
    run::Run,
    service, text,
};
use openbindings::{ConformantDocument, DocumentValidation, VersionRefusal};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
type Result<T> = std::result::Result<T, Problem>;
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    Url {
        location: String,
        served_by: Option<String>,
        shortened: bool,
    },
}
/// Whether an argument can be a shortcut's word, and is no path by its look.
pub(crate) fn is_word(argument: &str) -> bool {
    names::shaped(argument)
}
pub(crate) struct Taken {
    argument: String,
    read: Result<Document>,
    validated: Mutex<Option<Validated>>,
    fetched: Option<Fetched>,
}
/// What an address gave, for the call that reads it next, and how long that took.
struct Fetched {
    served: Mutex<Option<Result<Served>>>,
    took: Duration,
}
type Document = Arc<[u8]>;
type Validated = std::result::Result<DocumentValidation, VersionRefusal>;
impl Taken {
    fn of_file(path: &str) -> Self {
        let read = obi::file_bytes(path, &Run::here()).map(Into::into);
        Self::new(path.to_owned(), read)
    }
    /// Reads an address as a call with this `timeout` does.
    fn of_address(url: &str, timeout: Option<Duration>) -> Self {
        let began = Instant::now();
        let served = service::served(url, timeout);
        let took = began.elapsed();
        let read = (served.as_ref())
            .map(|served| served.bytes.clone())
            .map_err(Clone::clone);
        Self {
            fetched: Some(Fetched {
                served: Mutex::new(Some(served)),
                took,
            }),
            ..Self::new(url.to_owned(), read)
        }
    }
    fn new(argument: String, read: Result<Document>) -> Self {
        Self {
            argument,
            read,
            validated: Mutex::default(),
            fetched: None,
        }
    }
    fn served(&self) -> Option<Result<Served>> {
        self.fetched.as_ref()?.served.lock().ok()?.take()
    }
    /// How long it took to read an address, and the status of an answer that ob
    /// could not use. The deadline of the call covers this read too.
    pub(crate) fn fetching(&self) -> Option<(Duration, Option<u16>)> {
        let unread = self.read.as_ref().err().and_then(|it| it.unread.as_ref());
        let status = unread.and_then(|unread| unread.status);
        Some((self.fetched.as_ref()?.took, status))
    }
    /// The document if it conforms. What it was judged to be is for the one that
    /// reads it next ([validated]).
    fn conformant(&mut self) -> Option<ConformantDocument> {
        if let Some(fetched) = &self.fetched {
            let served = fetched.served.lock().ok()?;
            let served = served.as_ref()?.as_ref().ok()?;
            return served.validation.as_ref().ok()?.conformant();
        }
        let validated = self.document().map(crate::document_limits::validate);
        let document = (validated.as_ref()).and_then(|it| it.as_ref().ok()?.conformant());
        self.validated = Mutex::new(validated);
        document
    }
    pub(crate) fn argument(&self) -> &str {
        &self.argument
    }
    fn document(&self) -> Option<&[u8]> {
        self.read.as_ref().ok().map(|bytes| &**bytes)
    }
}
/// What the call of this thread read, where `argument` is how it names that.
fn taken(argument: &str) -> Option<Result<Document>> {
    let run = Run::here();
    let taken = run.taken().filter(|taken| taken.argument == argument)?;
    Some(taken.read.clone())
}
/// The bytes of a file, where the words of this thread's call were read with it.
pub(crate) fn of_a_file(argument: &str) -> Option<Result<Vec<u8>>> {
    let read = taken(argument)?;
    Some(read.map(|bytes| bytes.to_vec()))
}
/// What the address `argument` gave, where the words of this thread's call were
/// read with it and nobody has taken that yet.
pub(crate) fn of_an_address(argument: &str) -> Option<Result<Served>> {
    let run = Run::here();
    (run.taken().filter(|taken| taken.argument == argument))?.served()
}
/// The document that [document] gives for `argument`, where the call of this
/// thread has judged it as it began and nobody has taken that yet.
pub(crate) fn validated(argument: &str) -> Option<Validated> {
    let run = Run::here();
    let taken = run.taken().filter(|taken| taken.argument == argument)?;
    taken.validated.lock().ok()?.take()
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
    }
}
pub(crate) fn served(asked: &str, last: Option<&str>) -> Origin {
    let location = text::uncredentialed(asked).into_owned();
    let served_by = last.map(|last| text::uncredentialed(last).into_owned());
    Origin::Url {
        shortened: asked.split('#').next() != Some(&*location),
        served_by: served_by.filter(|served_by| *served_by != location),
        location,
    }
}
