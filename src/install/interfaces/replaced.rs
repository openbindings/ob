//! What a document changes that takes the place of the one in a file: `ob get` says
//! it before it replaces the file. A sign-in that is stored for the file can be used
//! by the calls of the new document, and nobody gave it for those. So where such a
//! call is another than before, or ob cannot tell, a person has to say yes.
use super::{
    operations::conformant,
    registration::fingerprint,
    run,
    update::{Between, between, claimed},
};
use crate::{
    error,
    obi::Loaded,
    service::{self, Passed},
    text,
};
use openbindings::{ConformantDocument, Source};

pub(crate) struct Replaced {
    /// All that changes, a line each.
    pub changes: Vec<String>,
    /// The same as far as text shows it.
    pub shown: Vec<String>,
    /// Whether it takes a yes.
    pub asks: bool,
    /// Whether ob could compare the two.
    pub compared: bool,
    /// What such a yes is for: these two documents and these changes.
    pub digest: String,
    /// The sources with something stored that goes on.
    passed: Vec<Passed>,
}
impl Replaced {
    /// `new` in the place of what `file` holds: these bytes, or nothing, or what ob
    /// cannot read. `shows` is the command that shows the new one.
    pub fn of(file: &str, old: Option<Result<&[u8], &str>>, new: &Loaded, shows: &str) -> Self {
        let is = new.validation.conformant();
        let bytes = old.and_then(Result::ok);
        let was = bytes.and_then(conformant);
        let compared = was.is_some() && is.is_some();
        let mut between = match (&was, &is) {
            _ if bytes == Some(&*new.text) => Between::untold(None),
            (Some(was), Some(is)) => {
                let versions = (&run::version_in(file, was), &run::version_in(file, is));
                between(
                    file,
                    versions,
                    claimed(was, is).into_iter().collect(),
                    shows,
                )
            }
            // No call can be made of the new one.
            (_, None) => Between::untold(Some(
                "ob cannot tell what changes, since the document at the address does not conform"
                    .into(),
            )),
            (None, Some(_)) => Between::untold(old.map(|old| {
                let why = old.map_or_else(|why| why, |_| "the file now holds no OBI that conforms");
                format!("ob cannot tell what changes: {why}")
            })),
        };
        let unknown = |source: &Source| {
            // Of one with the same bytes, nothing changes.
            bytes != Some(&*new.text)
                && !(was.as_ref().and_then(|was| was.source(source.key())))
                    .is_some_and(|was| was.kind() == source.kind())
        };
        if let Some(line) = is.and_then(|is| signs_in(file, &is, unknown)) {
            between.ask(line);
        }
        Self {
            changes: between.all(),
            shown: between.shown(),
            asks: between.asks(),
            compared,
            digest: between.digest((file, bytes.map(fingerprint), fingerprint(&new.text))),
            passed: between.touched(),
        }
    }

    /// Replaces the file by `save`, and lets what is stored for its sources go on
    /// where their calls send it as before, as for a source whose title alone is
    /// another.
    pub fn save(&self, file: &str, save: impl FnOnce() -> error::Result<()>) -> error::Result<()> {
        match &self.passed[..] {
            [] => save(),
            passed => service::follow_file(file, passed, save),
        }
    }
}

/// What to say where something is stored for a source of a document that is
/// `unknown`, since the one before had no such source: it is of an earlier file.
fn signs_in(
    file: &str,
    document: &ConformantDocument,
    unknown: impl Fn(&Source) -> bool,
) -> Option<String> {
    let sources = document.sources().into_iter().flatten().filter(unknown);
    let stored: Vec<_> = sources
        .filter(|source| !matches!(run::stored(file, source), Some(None)))
        .map(|source| text::excerpt(source.key()))
        .collect();
    let of = text::series(&stored, "and");
    (!stored.is_empty()).then(|| {
        format!("calls can use the sign-in that is stored for {of}, and ob cannot tell whether you gave it for them")
    })
}
