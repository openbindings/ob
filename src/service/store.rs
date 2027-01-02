//! One private record per document and source key. The digest of the entry
//! inside the record must also match before a caller may use the context.
use super::carry::{self, Keep, Left, Passage, Side, Terms};
use super::credentials::{Backend, SIGN_IN};
use super::*;
use crate::output::Warning;
use crate::storage::{Part, RecordVersion};
use openbindings::{ConformantDocument, JsonRef, JsonValue, Source};
use openbindings_context::Context;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read as _;
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
};

/// Renewal tokens supplied with newly acquired credentials, keyed by JSON Pointer.
/// A credential acquired without a renewal token clears the previous one.
pub(super) type AcquiredRenewals = BTreeMap<String, Option<Renewal>>;
type Renewals = BTreeMap<String, Renewal>;

#[derive(Clone, Deserialize, Serialize)]
struct Record {
    #[serde(default)]
    version: RecordVersion,
    pub document: String,
    pub source: String,
    /// The digest of the source entry the context was stored for
    /// ([super::entry]): never its kind and data themselves, which can hold a
    /// whole embedded description. A record ob wrote before it kept the
    /// digest holds those instead, which are ignored, and has none: it
    /// matches no entry.
    #[serde(default)]
    entry: Option<String>,
    /// What tells whether a later version of the source can have it, for a source
    /// in a file, which anyone can edit ([Key::counted]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    terms: Option<Terms>,
    /// Names the act of a person who gave the newest sign-in here. The note of what
    /// that was given for ([super::covered]) has the same name, so that no other
    /// sign-in ever has this note, also not one with the same value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    given: Option<String>,
    context: String,
    /// The choices a person made for each operation, by its key, among the
    /// alternatives the kind elects between per call ([Provider::choices]),
    /// as each one's JSON object: the rest of the context is the source's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    choices: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    renewals: Renewals,
    /// Per credential, the digest of the value its last renewal replaced.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    renewed_from: BTreeMap<String, String>,
}
struct RecordWrite {
    record: Record,
    backend: Backend,
    has_marker: bool,
    /// Whether anything is another than what is there.
    changes: bool,
}
impl RecordWrite {
    #[cfg(test)]
    fn nothing(key: &Key) -> Self {
        Self {
            record: Record {
                version: RecordVersion,
                document: key.document.clone(),
                source: key.source.clone(),
                entry: None,
                terms: None,
                given: None,
                context: "{}".into(),
                choices: BTreeMap::new(),
                renewals: BTreeMap::new(),
                renewed_from: BTreeMap::new(),
            },
            backend: Backend::Files,
            has_marker: false,
            changes: true,
        }
    }
    /// Whether there was something to write.
    fn save(&self, store: &Store) -> Result<bool> {
        if self.changes {
            store.write_record(&self.record, self.backend, self.has_marker)?;
        }
        Ok(self.changes)
    }
    /// Whether a store with this `limit` has room for it, and can encrypt it.
    fn check(&self, limit: Option<u64>) -> Result<()> {
        let bytes = self.record.bytes()?;
        check_record_size(&self.record, bytes.len(), limit, self.backend)?;
        self.backend.sealed(bytes).map(drop)
    }
    /// Takes out the renewal tokens that came with new credentials where there is
    /// no room for them, and says so.
    fn leave_renewals(
        &mut self,
        acquired: &AcquiredRenewals,
        limit: Option<u64>,
    ) -> Result<Option<Warning>> {
        let bytes = self.record.bytes()?.len() as u64;
        let Some(limit) = limit.filter(|limit| bytes > *limit) else {
            return Ok(None);
        };
        let before = self.record.renewals.len();
        (self.record.renewals).retain(|place, _| !acquired.contains_key(place));
        Ok((self.record.renewals.len() < before).then(|| {
            Warning::new(format!(
                "the renewal token for {} is not stored: with it the record would take {bytes} bytes, and {} holds at most {limit} in one. Sign in again when the credential expires",
                text::visible(&self.record.source),
                self.backend.name()
            ))
        }))
    }
}
impl Record {
    fn fits(&self, limit: u64) -> Result<bool> {
        Ok(self.bytes()?.len() as u64 <= limit)
    }
    fn bytes(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(self).map_err(|e| {
            Error::usage(format!(
                "cannot write the context record for {} in {}: {e}",
                text::visible(&self.source),
                text::visible(&self.document)
            ))
            .hint("check the context object and retry ob context set")
        })
    }
    fn found(&self, at: &Place) -> Read<Found> {
        Ok(Found {
            context: self.context(at)?,
            choices: self.choices(at)?,
            renewal_places: self.renewals.keys().cloned().collect(),
            left: vec![],
            given: self.given.clone(),
        })
    }
    fn context(&self, at: &Place) -> Read<Context> {
        context::parse(self.context.as_bytes()).map_err(|_| at.damaged().into())
    }
    fn choices(&self, at: &Place) -> Read<Choices> {
        (self.choices.iter())
            .map(|(operation, choice)| {
                let choice = context::parse(choice.as_bytes()).map_err(|_| at.damaged())?;
                Ok((operation.clone(), choice))
            })
            .collect()
    }
    /// Names a whole replacement drops from a record left by an earlier entry.
    fn removed_by(
        &self,
        at: &Place,
        source: Option<&Context>,
        choice: Option<(&str, &Context)>,
        removed: &mut Vec<String>,
    ) {
        if let Ok(old) = self.context(at) {
            removed_members(
                old.value().value().view(),
                source.map(|s| s.value().value().view()),
                "",
                removed,
            );
        }
        for (operation, stored) in &self.choices {
            let path = format!("/choices/{}", super::challenge::token(operation));
            let next = choice.filter(|(name, _)| *name == operation);
            if next.is_none() {
                removed.push(path.clone());
            }
            if let Ok(old) = context::parse(stored.as_bytes()) {
                removed_members(
                    old.value().value().view(),
                    next.map(|(_, c)| c.value().value().view()),
                    &path,
                    removed,
                );
            }
        }
    }

    /// The entry the record was stored for.
    fn key(self) -> Key {
        Key {
            document: self.document,
            source: self.source,
            entry: self.entry,
            of: None,
            terms: self.terms,
        }
    }
}
/// What of a record is for an entry of its source, if anything, and what is not.
struct Counted {
    record: Option<Record>,
    left: Vec<Left>,
}
/// The document and source a record says it was stored for, read as far as
/// the record can be: one cut short still holds its first members. None
/// unless they are the ones the record's ID names.
fn identity(id: &str, bytes: &[u8]) -> Option<(String, String)> {
    struct Members(Option<String>, Option<String>);
    impl<'de> serde::de::Visitor<'de> for &mut Members {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a context record")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<(), A::Error> {
            while let Some(name) = map.next_key::<String>()? {
                match name.as_str() {
                    "document" => self.0 = Some(map.next_value()?),
                    "source" => self.1 = Some(map.next_value()?),
                    _ => {
                        map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
            }
            Ok(())
        }
    }
    let mut found = Members(None, None);
    let _ = serde::Deserializer::deserialize_map(
        &mut serde_json::Deserializer::from_slice(bytes),
        &mut found,
    );
    let (document, source) = (found.0?, found.1?);
    (record_id(&document, &source) == id).then_some((document, source))
}
/// Where a record is kept: its file, or, beside a marker in that file, the
/// system's credential store.
struct Place {
    path: PathBuf,
    backend: Backend,
}
impl Place {
    /// The record there is not one ob writes.
    fn damaged(&self) -> Unreadable {
        Unreadable {
            path: self.path.clone(),
            repair: None,
            cause: if !self.backend.in_its_file() {
                "its record in the system credential store is not a valid context record".into()
            } else {
                format!(
                    "{} is not a valid context record",
                    text::visible(&self.path.to_string_lossy())
                )
            },
        }
    }
    /// Windows does not decrypt the record there.
    fn shut(&self, status: u32) -> Unread {
        let shown = text::visible(&self.path.to_string_lossy()).into_owned();
        Unread::Newer(Unreadable {
            path: self.path.clone(),
            cause: format!(
                "Windows does not decrypt {shown} for this session (status {status:#x})"
            ),
            repair: Some(format!(
                "{SIGN_IN}. If the file was changed, if it came from another computer or account, or if an administrator reset your password, it may stay unreadable: del {} removes it",
                text::shell(&self.path.to_string_lossy())
            )),
        })
    }
    /// The record there is one a newer ob wrote.
    fn newer(&self) -> Unread {
        Unread::Newer(Unreadable {
            path: self.path.clone(),
            repair: Some(crate::storage::NEWER_HINT.into()),
            cause: if !self.backend.in_its_file() {
                "its record in the system credential store was written by a newer ob".into()
            } else {
                format!(
                    "{} was written by a newer ob",
                    text::visible(&self.path.to_string_lossy())
                )
            },
        })
    }
}
/// Why a record was not read.
enum Unread {
    /// ob cannot read this one, whatever else is stored.
    Record(Unreadable),
    /// A newer ob wrote this one, or it is in a credential store this ob does
    /// not know, or Windows does not decrypt it now, so this ob leaves it as it
    /// is: it does not write over it.
    Newer(Unreadable),
    /// The store refused, or failed: another read of it would too.
    Store(Error),
}
impl From<Unreadable> for Unread {
    fn from(record: Unreadable) -> Self {
        Self::Record(record)
    }
}
impl From<Error> for Unread {
    fn from(error: Error) -> Self {
        Self::Store(error)
    }
}
impl Unread {
    /// The error, for the record of `source` in `document` (STYLE S4).
    fn stored_for(self, document: &str, source: &str) -> Error {
        match self {
            Self::Record(record) | Self::Newer(record) => record.stored_for(document, source),
            Self::Store(error) => error,
        }
    }
}
type Read<T> = std::result::Result<T, Unread>;
/// How to read a system's store: [Backend::read], which can ask a person, or
/// [Backend::read_without_prompt].
type Native = fn(Backend, &str) -> Result<Option<Vec<u8>>>;
/// A record ob cannot read, and why. Nothing else in the store stops for it,
/// and it is removed, or replaced by what is stored anew, unread, unless a
/// newer ob wrote it ([Unread::Newer]).
struct Unreadable {
    path: PathBuf,
    cause: String,
    /// What makes the record readable again, when something does, such as
    /// the chmod that closes a file opened to others.
    repair: Option<String>,
}
impl Unreadable {
    /// The error, for the record of `source` in `document`.
    fn stored_for(self, document: &str, source: &str) -> Error {
        let (message, removes) = self.said(document, source);
        Error::usage(message).hint(removes)
    }
    /// That ob cannot read the context stored for `source` in `document`,
    /// the store's key for it, and how to repair or remove the record.
    fn said(&self, document: &str, source: &str) -> (String, String) {
        let typed = context::as_typed(document);
        let message = format!(
            "cannot read the context stored for {} {}: {}",
            obi::label(&typed),
            text::visible(source),
            self.cause
        );
        let removes = if let Some(repair) = &self.repair {
            repair.clone()
        } else if self.directory() {
            self.removed_by_hand()
        } else if let Ok(Some(name)) = explicit_profile() {
            // A preview may itself fail to read this record.
            format!(
                "check that OB_PROFILE is still set to {name} before removing it. See ob context remove --help"
            )
        } else {
            format!(
                "ob context remove {} {} removes it",
                text::document_argument(&typed),
                text::shell(source)
            )
        };
        (message, removes)
    }
    /// Whether a directory is in the record's place. ob writes none there,
    /// so it neither replaces nor empties one.
    fn directory(&self) -> bool {
        fs::symlink_metadata(&self.path).is_ok_and(|meta| meta.is_dir())
    }
    /// The command that removes what is there, whoever's it is.
    fn removed_by_hand(&self) -> String {
        let command = match (self.directory(), cfg!(windows)) {
            (false, false) => "rm",
            (true, false) => "rm -r",
            (false, true) => "del",
            (true, true) => "Remove-Item -Recurse",
        };
        format!(
            "{command} {} removes it",
            text::shell(&self.path.to_string_lossy())
        )
    }
}
/// A record a listing could not read.
pub(super) struct Unlisted {
    /// The document and source it was stored for, where that can be told.
    stored_for: Option<(String, String)>,
    record: Unreadable,
    newer: bool,
}
impl Unlisted {
    /// Whether the record may be one of `document`'s.
    pub(super) fn may_be_of(&self, document: &str) -> bool {
        self.stored_for.as_ref().is_none_or(|(d, _)| d == document)
    }
    /// The warning: what ob cannot read, and what to do about it.
    pub(super) fn warning(&self) -> String {
        match &self.stored_for {
            Some((document, source)) => {
                let (message, removes) = self.record.said(document, source);
                format!("{message}; {removes}")
            }
            None if self.newer => format!(
                "cannot read a stored context record: {}; {}",
                self.record.cause,
                (self.record.repair.as_deref()).unwrap_or(crate::storage::NEWER_HINT)
            ),
            // Nothing says whose it is, so the file itself is removed.
            None => format!(
                "cannot read a stored context record: {}; {}",
                self.record.cause,
                self.record.removed_by_hand()
            ),
        }
    }
}
#[derive(Clone)]
pub(crate) struct Key {
    pub document: String,
    pub source: String,
    /// The digest of the source's entry, its kind and its data, compared as
    /// JSON values, so reformatting a document keeps its context; absent
    /// data stays distinct from null ([super::entry]). None only for a
    /// record in the earlier form ([Record::entry]).
    entry: Option<String>,
    /// The kind and the data that it is the digest of. None for a record's key.
    of: Option<(String, Option<JsonValue>)>,
    /// As in its record. None for the key of a source.
    terms: Option<Terms>,
}
impl Key {
    fn warn_renewal_removed(&self, warnings: &Warnings) {
        warnings.warn(format!(
            "could not renew the stored credential for {}. Its renewal token was removed. Sign in again or replace the credential with ob context set",
            text::visible(&self.source)
        ));
    }
    pub fn from_source(doc: &str, source: &Source) -> Result<Self> {
        Self::new(
            doc,
            source.key(),
            &source.kind(),
            source.data().as_ref().map(openbindings::JsonValue::view),
        )
    }
    pub fn new(
        doc: &str,
        source: &str,
        kind: &str,
        data: Option<openbindings::JsonRef<'_>>,
    ) -> Result<Self> {
        Ok(Self::at(document_name(doc)?, source, kind, data))
    }
    fn at(
        document: String,
        source: &str,
        kind: &str,
        data: Option<openbindings::JsonRef<'_>>,
    ) -> Self {
        Self {
            document,
            source: source.into(),
            entry: Some(super::entry::digest(kind, data)),
            of: Some((kind.to_owned(), data.map(JsonRef::to_owned))),
            terms: None,
        }
    }
    /// The kind and the data of its source. None for a record's key.
    pub(super) fn kind_and_data(&self) -> Option<(&str, Option<JsonRef<'_>>)> {
        let (kind, data) = self.of.as_ref()?;
        Some((kind, data.as_ref().map(JsonValue::view)))
    }
    /// What of the record is for this entry: all of it where it was stored for
    /// this very one. Where a file has changed its source since, what passes the
    /// check of its new use ([super::carry]).
    fn counted(&self, record: &Record, at: &Place) -> Read<Counted> {
        let of = |record, left| Ok(Counted { record, left });
        if self.matches(record) {
            return of(Some(record.clone()), vec![]);
        }
        let is_of = self.document == record.document && self.source == record.source;
        let Some(terms) = record.terms.as_ref().filter(|_| is_of) else {
            return of(None, vec![]);
        };
        let found = record.found(at)?;
        let (keep, left) = self.keeps(terms, &found);
        let Some(keep) = keep else {
            return of(None, left);
        };
        let kept = keep.of(&found)?;
        let mut counted = Record {
            entry: self.entry.clone(),
            terms: self.terms_for(&kept),
            context: kept.context.value().value().text().into(),
            ..record.clone()
        };
        (counted.choices).retain(|operation, _| kept.choices.contains_key(operation));
        counted.renewals.retain(|at, _| keep.renews(at));
        counted.renewed_from.retain(|at, _| keep.renews(at));
        of(Some(counted), left)
    }
    /// What this entry takes of `found`, which was stored for another one with
    /// these terms, and what it does not.
    fn keeps(&self, terms: &Terms, found: &Found) -> (Option<Keep>, Vec<Left>) {
        let Some((kind, data)) = &self.of else {
            return (None, vec![]);
        };
        let builtins = crate::installed_kinds::builtins();
        let provider = builtins.for_invoke(kind);
        let data = data.as_ref().map(JsonValue::view);
        let stored = carry::Stored::read(provider, found, data);
        let reach = provider.map(|it| it.reach(data, None)).unwrap_or_default();
        let reach = &reach;
        let passage = Passage::since(terms.clone(), Side { kind, data, reach }, &stored);
        let credentials = passage.credentials(&stored);
        let left = carry::left(passage.fate, Some(&stored), &credentials);
        (passage.keep(&stored), left)
    }
    /// Whether a call through this entry uses something that is stored under
    /// `other`, the key of a record that holds `found`.
    pub(super) fn takes(&self, other: &Key, found: Option<&Found>) -> bool {
        self.same_entry(other)
            || (other.terms.as_ref().zip(found))
                .is_some_and(|(terms, found)| self.keeps(terms, found).0.is_some())
    }
    /// What a later version of the source is compared with, for `found`. Only for
    /// a file: an OBI at an address, and one that is registered, keeps what is
    /// stored for exactly what it was.
    fn terms_for(&self, found: &Found) -> Option<Terms> {
        let (kind, data) = self.of.as_ref()?;
        if obi::is_url(&self.document) {
            return None;
        }
        let builtins = crate::installed_kinds::builtins();
        let provider = builtins.for_invoke(kind)?;
        let data = data.as_ref().map(JsonValue::view);
        let stored = carry::Stored::read(Some(provider), found, data);
        Some(Terms::of(kind, &provider.reach(data, None)).only(&stored))
    }
    /// Whether two keys name one entry: the same document and source, and
    /// the same kind and data.
    pub fn same_entry(&self, other: &Key) -> bool {
        self.document == other.document
            && self.source == other.source
            && self.entry.is_some()
            && self.entry == other.entry
    }
    /// The digest of the source's entry.
    pub(super) fn entry(&self) -> Option<&str> {
        self.entry.as_deref()
    }
    fn matches(&self, record: &Record) -> bool {
        self.document == record.document
            && self.source == record.source
            && self.entry.is_some()
            && self.entry == record.entry
    }
    fn current(&self) -> bool {
        obi::is_url(&self.document)
            || matches!(
                context::freshness((self, None), &mut std::collections::HashMap::new()),
                context::Freshness::Current { .. }
            )
    }
    fn looked_up(&self, record: &Record, at: &Place) -> Result<Lookup> {
        let read = || -> Read<Lookup> {
            let Counted { record, left } = self.counted(record, at)?;
            Ok(match record {
                Some(record) => Lookup::Found(Found {
                    left,
                    ..record.found(at)?
                }),
                None => Lookup::OtherEntry(left),
            })
        };
        read().map_err(|unread| unread.stored_for(&self.document, &self.source))
    }
    fn found(&self, record: &Record, at: &Place) -> Result<Option<Found>> {
        Ok(match self.looked_up(record, at)? {
            Lookup::Found(found) => Some(found),
            _ => None,
        })
    }
}
/// The choices stored for each operation of a source, by its key: what a
/// person chose among the alternatives the kind elects between per call,
/// as declared by its kind ([Provider::choices]).
pub(crate) type Choices = BTreeMap<String, Context>;
/// What a record holds for a source: the context every binding of the
/// source gets, and the choices stored for each operation.
#[derive(Clone)]
pub(crate) struct Found {
    pub context: Context,
    pub choices: Choices,
    pub renewal_places: Vec<String>,
    /// What else is stored, and not for the source as it is now, and why.
    pub left: Vec<Left>,
    /// As in its record.
    pub given: Option<String>,
}
impl Found {
    /// Whether the same is stored, and given by the same act.
    pub(super) fn is(&self, other: &Self) -> bool {
        let same = |one: &Context, other: &Context| {
            one.value().value().semantic_eq(other.value().value()) == Some(true)
        };
        self.given == other.given
            && same(&self.context, &other.context)
            && self.choices.len() == other.choices.len()
            && (self.choices.iter())
                .all(|(key, one)| other.choices.get(key).is_some_and(|it| same(one, it)))
    }
    /// Whether a person took away what a call of `operation` found, given what
    /// is stored now for the same entry. A replacement choice still counts.
    /// Replacing the source object alone preserves its operation choices.
    fn is_gone(&self, now: &Lookup, operation: &str) -> bool {
        match now {
            Lookup::Absent => true,
            Lookup::OtherEntry(_) => false,
            Lookup::Found(now) => {
                self.choices.contains_key(operation) && !now.choices.contains_key(operation)
            }
        }
    }
    /// The source context with any choice stored specifically for this operation.
    pub fn for_operation(&self, operation: &str) -> Result<Context> {
        match self.choices.get(operation) {
            Some(choice) => super::context::merged(Some(&self.context), choice, &[]),
            None => Ok(self.context.clone()),
        }
    }
}
pub(super) struct Renewed {
    pub place: String,
    pub access: String,
    renewal: Option<Renewal>,
}
/// Once the claim is on disk, dropping the exchange also reports its loss.
struct ClaimedRenewal<'a> {
    key: &'a Key,
    warnings: &'a Warnings,
    saved: bool,
}
impl Drop for ClaimedRenewal<'_> {
    fn drop(&mut self) {
        if !self.saved {
            self.key.warn_renewal_removed(self.warnings);
        }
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
    /// Objects stored before that a merge added to member by member, where
    /// the answer's challenge leaves them open (C2), and now hold more or
    /// other members.
    pub updated: Vec<String>,
    /// Members the object adds to what was stored before.
    pub added: Vec<String>,
    /// JSON Pointers to members a replacement drops, including descendants.
    pub removed: Vec<String>,
    /// Top-level members of the current object the replacement drops.
    pub removed_whole: Vec<String>,
    /// What was stored belonged to an earlier kind or data of the source,
    /// so none of it was kept.
    pub earlier: bool,
    /// What was stored for an earlier data of the source, and is not for this
    /// one, so it was not kept.
    pub left: Vec<Left>,
    /// The operation a choice was stored for, and what storing changed of
    /// what was stored for it: its members, by name.
    pub choice: Option<(String, Box<Stored>)>,
    /// The operations whose own stored choices still win over a choice
    /// stored for every operation of the source.
    pub own_choices: Vec<String>,
    /// Nothing was stored before; `added` names every member.
    pub first: bool,
    /// That there was no room for a renewal token.
    pub renewal_left: Option<Warning>,
    /// All that was stored for this entry before, where that was read.
    had: Option<Found>,
    /// All that is stored for it now. None after a preview.
    pub now: Option<Found>,
    /// What to say of the calls that a new sign-in is for.
    pub counts: Option<String>,
    /// Why these calls are not noted.
    pub unnoted: Option<Warning>,
}
/// Where an answer can be stored ([Store::room]).
pub(super) struct Room {
    pub destination: String,
    pub renewal: Renewable,
}
/// Whether what is stored of an answer can be renewed.
pub(super) enum Renewable {
    Yes,
    No,
    /// There is no room for the token that does it.
    Not(Warning),
}
/// What of a record goes on, if anything ([super::carry]).
pub(crate) type Rule<'a> = Box<dyn Fn(&Found) -> Option<Keep> + 'a>;
/// What an edit leaves stored for a source's entry ([Store::publish]).
pub(crate) enum Next<'a> {
    /// Nothing: the record goes with the entry.
    Removed,
    /// This object, which a person gave for the entry; the choices stored for its
    /// operations, if any, stay.
    Acquired(Context),
    /// Of the record stored for the entry this one replaces, the key given,
    /// what the rule lets go on. It reads the record under the store's lock, so
    /// that nothing goes on unchecked.
    Checked(Key, Rule<'a>),
}
/// What the store holds for a document and source.
#[derive(Clone)]
pub(crate) enum Lookup {
    Found(Found),
    /// A record acquired for an earlier kind or data of the source, of which
    /// nothing is for this one, and why, where ob can say it.
    OtherEntry(Vec<Left>),
    Absent,
}
/// A kept context and the document it belongs to, read under the writer's lock.
pub(super) enum CallLookup {
    Current(Lookup),
    Replaced(Box<Replacement>),
}

pub(super) struct Replacement {
    pub document: ConformantDocument,
    pub key: Key,
    pub found: Found,
}

/// Legacy registration keys were never file paths. Real file keys are absolute.
fn preview_key(document: &str) -> bool {
    document.starts_with("interface:")
}

/// Use one spelling of each URL. Resolve absolute paths, including dots,
/// by name, so each spelling of one document finds the same record.
pub(super) fn document_name(name: &str) -> Result<String> {
    if name == "-" {
        return Err(
            Error::usage("a document from standard input has no context store key")
                .hint("save the document to a file or give --context @FILE for one call"),
        );
    }
    if obi::is_url(name) {
        return fetch::document_key(name);
    }
    unicode_document_path(obi::whole(Path::new(name))?)
}

/// Whether context may be stored for `source` of `document`. Nothing is
/// asked of a person to find out, so it may where ob cannot tell.
pub(crate) fn may_hold(document: &str, source: &Source) -> bool {
    let read = || {
        let key = Key::from_source(document, source).ok()?;
        (Store::configured().ok()?).read_without_prompt(&key.document, &key.source)
    };
    !matches!(read(), Some(None))
}

/// What a call would use of what is stored for this very `source` of
/// `document`. None where ob cannot tell without asking a person.
pub(crate) fn stored(document: &str, source: &Source) -> Option<Option<Found>> {
    let key = Key::from_source(document, source).ok()?;
    let found = (Store::configured().ok()?).read_without_prompt(&key.document, &key.source)?;
    match found {
        Some((record, at)) => key.found(&record, &at).ok(),
        None => Some(None),
    }
}

/// Whether a person removed what a call of `operation` found stored since. What
/// remains under another entry is checked separately.
pub(super) fn removed(key: &Key, operation: &str, found: &Found) -> bool {
    removed_since(key, Some((operation, found)))
}

/// A first save made during preflight has no original operation choice
/// to compare. Check only for removal of the whole record.
pub(super) fn saved_answer_removed(key: &Key) -> bool {
    removed_since(key, None)
}

fn removed_since(key: &Key, original: Option<(&str, &Found)>) -> bool {
    let removed = || -> Result<bool> {
        let store = Store::configured()?;
        let _lock = store.lock(false)?;
        // A file may move or change during a question. A missing login
        // still ends the wait even if the old source cannot be checked.
        if !store.has(key) {
            return Ok(true);
        }
        // Compare with the entry originally loaded, even if the file
        // moved while ob asked. Removing one choice can leave siblings.
        // A replacement entry is distinguished by looked_up and is_gone.
        let Some((operation, found)) = original else {
            return Ok(false);
        };
        if !found.choices.contains_key(operation) {
            return Ok(false);
        }
        let id = record_id(&key.document, &key.source);
        Ok(match store.read_with(&id, Backend::read_without_prompt) {
            Ok(Some((record, at))) => found.is_gone(&key.looked_up(&record, &at)?, operation),
            _ => false,
        })
    };
    removed().unwrap_or(false)
}

/// That a call ends because a person removed what it began with.
pub(super) fn was_removed(source: &str, while_: &str, so: &str) -> Error {
    let source = text::visible(source);
    let message =
        format!("what was stored for source {source} was removed while {while_}, so {so}");
    Error::not_begun(message).hint("run the command again")
}
/// The same where something else was stored in its place.
fn was_replaced(source: &str, while_: &str, so: &str) -> Error {
    let source = text::visible(source);
    let message =
        format!("what was stored for source {source} was replaced while {while_}, so {so}");
    Error::not_begun(message).hint("run the command again")
}

fn unicode_document_path(path: PathBuf) -> Result<String> {
    path.into_os_string().into_string().map_err(|_| {
        Error::usage("the absolute document path is not UTF-8")
            .hint("move the document to a UTF-8 path and retry")
    })
}
pub(super) const LOCK_NOTICE: std::time::Duration = std::time::Duration::from_millis(250);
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
pub(super) fn record_limit() -> u64 {
    #[cfg(test)]
    if let Some(limit) = crate::oauth_renewal::RECORD_LIMIT.get() {
        return *limit;
    }
    openbindings::JsonLimits::default().max_bytes as u64 * 12 + 65536
}

fn check_record_size(
    record: &Record,
    bytes: usize,
    limit: Option<u64>,
    backend: Backend,
) -> Result<()> {
    match limit {
        Some(limit) if bytes as u64 > limit => Err(over_limit(record, bytes, limit, backend)),
        _ => Ok(()),
    }
}
fn over_limit(record: &Record, bytes: usize, limit: u64, backend: Backend) -> Error {
    let error = Error::usage(format!(
        "the context for {} {} is not stored: with it the record would take {bytes} bytes, and {} holds at most {limit} in one",
        obi::label(&record.document),
        text::visible(&record.source),
        backend.name()
    ))
    .hint("remove unused members or per-operation choices");
    match backend.in_its_file() {
        true => error,
        false => error.hint("give it to each call with --context @FILE, or set OB_CONFIG_DIR, which keeps all of ob's state in private files in another directory"),
    }
}
fn credential_digest(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

fn record_id(document: &str, source: &str) -> String {
    let mut hash = Sha256::new();
    hash.update((document.len() as u64).to_be_bytes());
    hash.update(document.as_bytes());
    hash.update(source.as_bytes());
    format!("{:x}", hash.finalize())
}
/// A choice of context for this process. All workers and in-process calls
/// see the same choice. No mutable "current" file for another run to change.
pub(crate) fn explicit_profile() -> Result<Option<&'static str>> {
    use std::sync::OnceLock;
    static SELECTED: OnceLock<std::result::Result<Option<String>, &'static str>> = OnceLock::new();
    SELECTED.get_or_init(|| {
        let Some(name) = std::env::var_os("OB_PROFILE") else {
            return Ok(None);
        };
        let valid = name.to_str().filter(|s| {
            s.len() <= 32
                && s.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
        match valid {
            Some(name) => Ok(Some(name.to_owned())),
            None => Err("invalid OB_PROFILE. Use 1 to 32 lowercase ASCII letters, digits or hyphens, starting with a letter"),
        }
    }).as_ref().map(|name| name.as_deref()).map_err(|why| Error::usage(*why))
}

/// Only hints need to distinguish an explicit default from no selector.
/// Both use the original store.
pub(super) fn profile() -> Result<Option<&'static str>> {
    Ok(explicit_profile()?.filter(|name| *name != "default"))
}

pub(crate) struct Store {
    profile: Option<&'static str>,
    dir: PathBuf,
    forced_files: bool,
    /// The document that a person sees who gives a sign-in here ([Store::seen]).
    seen: Option<JsonValue>,
}
impl Store {
    pub fn configured() -> Result<Self> {
        // One base for all per-user state, shared with delegate registrations.
        let (root, forced_files) = crate::install::state_dir().map_err(|cause| {
            Error::usage(cause).hint("set OB_CONFIG_DIR to a private directory")
        })?;
        let profile = profile()?;
        let dir = match profile {
            Some(name) => root.join(format!("contexts-{name}")),
            None => root.join("contexts"),
        };
        Ok(Self {
            dir,
            forced_files,
            profile,
            seen: None,
        })
    }
    /// For a person who gives a sign-in for this document as it is. What that is
    /// for is noted with it.
    pub fn seen(mut self, document: JsonRef<'_>) -> Self {
        self.seen = Some(document.to_owned());
        self
    }
    /// Another folder beside the records.
    fn beside(&self, name: &str) -> Self {
        Self {
            dir: self.dir.join(name),
            forced_files: self.forced_files,
            profile: self.profile,
            seen: None,
        }
    }

    // The marker has a private directory. Keychain and Secret Service
    // entries share a system namespace, so distinguish those separately.
    fn native_id(&self, id: &str) -> String {
        match self.profile {
            Some(name) => format!("profile-{name}-{id}"),
            None => id.to_owned(),
        }
    }

    pub(super) fn named_profile(&self) -> Option<&str> {
        self.profile
    }

    fn lock(&self, create: bool) -> Result<Option<File>> {
        let file = self.lock_file(create)?;
        if let Some(file) = &file {
            let access = if create { WRITE } else { READ };
            self.wait_for_lock(file, access)?;
            self.tidy(false);
        }
        Ok(file)
    }

    fn wait_for_lock(&self, file: &File, access: &'static str) -> Result<()> {
        use std::time::{Duration, Instant};
        let acquired = || match file.try_lock() {
            Ok(()) => Ok(true),
            Err(fs::TryLockError::WouldBlock) => Ok(false),
            Err(fs::TryLockError::Error(e)) => Err(failed(&self.dir, access)(e)),
        };
        if acquired()? {
            return Ok(());
        }
        let started = Instant::now();
        let mut announced = false;
        let mut remaining = invoke::lock_time_left()?;
        loop {
            if !announced && started.elapsed() >= LOCK_NOTICE {
                Run::here().notice("waiting for the context store lock");
                announced = true;
                if remaining.is_none() && Run::here().is_process() {
                    return file.lock().map_err(failed(&self.dir, access));
                }
            }
            let retry = Duration::from_millis(10);
            std::thread::sleep(remaining.map_or(retry, |left| left.min(retry)));
            remaining = invoke::lock_time_left()?;
            Run::here().going_on()?;
            if acquired()? {
                return Ok(());
            }
        }
    }

    fn lock_file(&self, create: bool) -> Result<Option<File>> {
        let access = if create { WRITE } else { READ };
        if create {
            private_dir(&self.dir)?;
        }
        let metadata = match fs::symlink_metadata(&self.dir) {
            Ok(metadata) => metadata,
            Err(e) if !create && e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failed(&self.dir, access)(e)),
        };
        check_private(&metadata, Part::Named(&self.dir), &self.dir, true)?;
        let mut options = OpenOptions::new();
        options.create(true).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        unfollowed(&mut options);
        let lock = self.dir.join(".lock");
        let new = fs::symlink_metadata(&lock).is_err();
        let file = options.open(&lock).map_err(failed(&self.dir, access))?;
        if new {
            crate::storage::private_file(&file, &lock).map_err(failed(&self.dir, access))?;
        }
        check_private(
            &file.metadata().map_err(failed(&self.dir, access))?,
            Part::Open(&file),
            &lock,
            false,
        )?;
        Ok(Some(file))
    }

    fn place(&self, id: &str, backend: Backend) -> Place {
        Place {
            path: self.dir.join(id),
            backend,
        }
    }
    /// The store a new record goes to.
    fn default_backend(&self) -> Backend {
        if self.forced_files {
            Backend::Files
        } else {
            Backend::default_for_user()
        }
    }
    /// The store that the next write leaves a record of `backend` in: its own,
    /// except that on Windows a file does not stay a plain one.
    fn goes_on(&self, backend: Backend) -> Backend {
        #[cfg(any(windows, test))]
        if backend == Backend::Files && !self.forced_files && sealed::is_used() {
            return Backend::Sealed;
        }
        backend
    }
    /// Where storing context for the entry keeps it, as a question names it:
    /// the OS keychain, or the directory of files. A record already there
    /// stays where it is ([Store::goes_on]), as [Store::set_locked] keeps it.
    pub(crate) fn destination(&self, key: &Key) -> Result<String> {
        Ok(self.destination_and_limit(key)?.0)
    }
    pub(super) fn destination_and_limit(&self, key: &Key) -> Result<(String, Option<u64>)> {
        let backend = match self.lock(false)? {
            Some(_lock) => self.backend_locked(key)?,
            None => self.default_backend(),
        };
        let name = match backend {
            #[cfg(any(windows, test))]
            Backend::Sealed => format!(
                "{} (encrypted by Windows)",
                text::visible(&self.dir.to_string_lossy())
            ),
            Backend::Files => text::visible(&self.dir.to_string_lossy()).into_owned(),
            #[cfg(any(test, not(windows)))]
            _ => "the OS keychain".to_owned(),
        };
        let name = match self.profile {
            Some(profile) => format!("{name} (profile {profile})"),
            None => name,
        };
        Ok((name, backend.record_limit()))
    }
    /// Where the record of `key` is or would go, for a caller that holds the lock.
    fn backend_locked(&self, key: &Key) -> Result<Backend> {
        let id = record_id(&key.document, &key.source);
        let found = match self.record_file(&id, Backend::read) {
            Ok(found) => found.map(|(backend, _)| self.goes_on(backend)),
            Err(Unread::Record(_)) => None,
            Err(unread) => return Err(unread.stored_for(&key.document, &key.source)),
        };
        Ok(found.unwrap_or_else(|| self.default_backend()))
    }
    /// The bytes of the record's file, which must be a regular file and the
    /// user's alone. `exposed`: of one that other users could have written
    /// too, to tell whose it is, which its ID confirms, and nothing else.
    fn bytes(&self, id: &str, exposed: bool) -> Read<Option<Vec<u8>>> {
        let path = self.dir.join(id);
        let shown = text::visible(&path.to_string_lossy()).into_owned();
        let unread = |cause| Unreadable {
            path: path.clone(),
            cause,
            repair: None,
        };
        let failed = |error: io::Error| unread(format!("{shown}: {}", obi::reason(&error)));
        let check = |meta: &fs::Metadata, part| match exposure(meta, part, false) {
            Err(Exposure::Owner | Exposure::Open(_)) if exposed => Ok(()),
            checked => checked.map_err(|exposure| Unreadable {
                repair: exposure.repair(&path),
                ..unread(format!("{shown} {}", exposure.is()))
            }),
        };
        // Before it is opened, since it may not be a file at all, and once it
        // is, so one put in its place between is refused too.
        match fs::symlink_metadata(&path) {
            Ok(meta) => check(&meta, Part::Named(&path))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failed(e).into()),
        }
        let mut options = OpenOptions::new();
        options.read(true);
        unfollowed(&mut options);
        let file = options.open(&path).map_err(failed)?;
        let meta = file.metadata().map_err(failed)?;
        check(&meta, Part::Open(&file))?;
        // A source key can occupy one full admitted document, and context
        // one full admitted JSON value. A JSON string escapes at most 6:1.
        // A record in the earlier form held the source's data in place of
        // the digest, and its key and data fit in that one document.
        let limit = record_limit();
        let damaged = || self.place(id, Backend::Files).damaged();
        if meta.len() > limit {
            return Err(damaged().into());
        }
        let mut bytes = vec![];
        file.take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(failed)?;
        if bytes.len() as u64 > limit {
            return Err(damaged().into());
        }
        Ok(Some(bytes))
    }
    /// The store the bytes of the record's file name.
    fn backend(&self, id: &str, bytes: &[u8]) -> Read<Backend> {
        let place = self.place(id, Backend::Files);
        let Some(backend) = Backend::from_marker(bytes) else {
            if Backend::marks(bytes) {
                // A newer ob's, or another system's, such as Linux's on a
                // Mac: its secret is there, so the marker stays.
                let shown = text::visible(&place.path.to_string_lossy()).into_owned();
                return Err(Unread::Newer(Unreadable {
                    path: place.path,
                    cause: format!(
                        "{shown} marks a record in a credential store this ob does not know"
                    ),
                    repair: Some(crate::storage::NEWER_HINT.into()),
                }));
            }
            return Err(place.damaged().into());
        };
        if self.forced_files && backend.is_the_systems() {
            let shown = text::visible(&place.path.to_string_lossy()).into_owned();
            return Err(Unreadable {
                path: place.path,
                cause: format!(
                    "{shown} marks a record in the system credential store, which ob does not use under OB_CONFIG_DIR"
                ),
                repair: None,
            }
            .into());
        }
        Ok(backend)
    }
    fn record_file(&self, id: &str, native: Native) -> Read<Option<(Backend, Vec<u8>)>> {
        let bytes = match self.bytes(id, false) {
            Err(Unread::Record(record)) => return Err(self.withheld(id, record, native)),
            bytes => bytes?,
        };
        let Some(bytes) = bytes else {
            return Ok(None);
        };
        Ok(Some((self.backend(id, &bytes)?, bytes)))
    }
    /// Why ob does not use a record whose file it refused. Other users could
    /// have written it, but a newer ob may have too, and what is stored anew
    /// must not replace that one. One that `native` cannot read is not known to be
    /// newer.
    fn withheld(&self, id: &str, record: Unreadable, native: Native) -> Unread {
        let Ok(Some(bytes)) = self.bytes(id, true) else {
            return record.into();
        };
        let held = (self.backend(id, &bytes))
            .and_then(|backend| self.contents(id, backend, bytes, native));
        let newer = match held {
            Ok(bytes) => bytes.is_some_and(|bytes| crate::storage::newer(&bytes)),
            Err(unread) => matches!(unread, Unread::Newer(_)),
        };
        if newer {
            Unread::Newer(record)
        } else {
            record.into()
        }
    }
    /// The record and where it is kept.
    fn read(&self, id: &str) -> Read<Option<(Record, Place)>> {
        self.read_with(id, Backend::read)
    }
    fn read_with(&self, id: &str, native: Native) -> Read<Option<(Record, Place)>> {
        let Some((backend, bytes)) = self.record_file(id, native)? else {
            return Ok(None);
        };
        let Some(bytes) = self.contents(id, backend, bytes, native)? else {
            return Ok(None);
        };
        let place = self.place(id, backend);
        Ok(Some((decode(id, &bytes, &place)?, place)))
    }
    /// The record's bytes: the file's, or what the system's credential store
    /// holds beside the file's marker.
    fn contents(
        &self,
        id: &str,
        backend: Backend,
        file: Vec<u8>,
        native: Native,
    ) -> Read<Option<Vec<u8>>> {
        if !backend.in_its_file() {
            return Ok(native(backend, &self.native_id(id))?);
        }
        let opened = backend.opened(file);
        (opened.map(Some)).map_err(|status| self.place(id, backend).shut(status))
    }
    /// Hash the source data only when this document and source have a record.
    pub fn get(
        &self,
        path: &str,
        source: &str,
        kind: &str,
        data: Option<openbindings::JsonRef<'_>>,
    ) -> Result<Option<Context>> {
        Ok(self
            .get_record(path, source, kind, data)?
            .map(|record| record.context))
    }
    pub fn get_record(
        &self,
        path: &str,
        source: &str,
        kind: &str,
        data: Option<openbindings::JsonRef<'_>>,
    ) -> Result<Option<Found>> {
        let document = document_name(path)?;
        let snapshot = {
            let Some(_lock) = self.lock(false)? else {
                return Ok(None);
            };
            self.read_for(&document, source)?
        };
        let Some((record, at)) = snapshot else {
            return Ok(None);
        };
        let key = Key::at(document, source, kind, data);
        key.found(&record, &at)
    }
    pub fn lookup(&self, key: &Key) -> Result<Lookup> {
        let Some(_lock) = self.lock(false)? else {
            return Ok(Lookup::Absent);
        };
        self.lookup_locked(key)
    }

    /// Both invocation lookups wait for writers with the same deadline and
    /// progress notice. No store directory means no records.
    async fn lock_for_call(waiting: &invoke::Waiting) -> Result<Option<(Self, File)>> {
        let (store, file) = read_on_worker(|| {
            let store = Self::configured()?;
            let file = store.lock_file(false)?;
            Ok((store, file))
        })
        .await?;
        let Some(file) = file else {
            return Ok(None);
        };
        let lock = match file.try_lock() {
            Ok(()) => file,
            Err(fs::TryLockError::Error(e)) => return Err(failed(&store.dir, READ)(e)),
            Err(fs::TryLockError::WouldBlock) => {
                waiting.set(Some(invoke::LOCK));
                let dir = store.dir.clone();
                let lock = read_on_worker(move || {
                    file.lock().map_err(failed(&dir, READ))?;
                    Ok(file)
                });
                tokio::pin!(lock);
                let result = tokio::select! { biased;
                    result = &mut lock => result,
                    _ = tokio::time::sleep(LOCK_NOTICE) => {
                        Run::here().notice("waiting for the context store lock");
                        lock.await
                    }
                };
                waiting.set(None);
                result?
            }
        };
        read_on_worker(move || {
            store.tidy(false);
            Ok(Some((store, lock)))
        })
        .await
    }

    /// Check only the directory entry. Any entry, including a dangling
    /// symlink, might represent withheld context. Never open a record or
    /// contact a credential backend for a proof that cannot use it.
    pub(super) async fn has_marker_for_call(
        path: &str,
        source: &str,
        waiting: &invoke::Waiting,
    ) -> Result<bool> {
        let (document, source) = (document_name(path)?, source.to_owned());
        let Some((store, lock)) = Self::lock_for_call(waiting).await? else {
            return Ok(false);
        };
        read_on_worker(move || {
            let _lock = lock;
            let path = store.dir.join(record_id(&document, &source));
            match fs::symlink_metadata(&path) {
                Ok(_) => Ok(true),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(failed(&path, READ)(e)),
            }
        })
        .await
    }

    pub(super) async fn lookup_for_call(key: Key, waiting: &invoke::Waiting) -> Result<CallLookup> {
        #[cfg(test)]
        crate::loopback::begins();
        let Some((store, lock)) = Self::lock_for_call(waiting).await? else {
            return Ok(CallLookup::Current(Lookup::Absent));
        };
        let run = Run::here();
        read_on_worker(move || {
            let _lock = lock;
            let record = store.read_for(&key.document, &key.source)?;
            let found = match &record {
                Some((record, at)) => key.looked_up(record, at)?,
                None => Lookup::Absent,
            };
            // A graph goes on with the document that it has looked through, and
            // a command with the one that its words were read with.
            if let Some((record, _)) = record.filter(|(record, _)| !key.matches(record))
                && let Some(new) = store.replacement(&key, &record)?
            {
                // This record belongs to the new on-disk entry. A step or
                // file command fixed to the earlier document must not carry
                // the new grant backwards, even for compatible sources.
                if run.step().is_some() || run.taken().is_some() {
                    return Ok(CallLookup::Current(Lookup::OtherEntry(vec![])));
                }
                return Ok(CallLookup::Replaced(Box::new(new)));
            }
            Ok(CallLookup::Current(found))
        })
        .await
    }

    /// An invocation may have read its file just before publish kept the
    /// context for the new entry. Only use that record with its own document.
    /// A record stale for the file on disk still requires fresh context. One that also
    /// passes for the entry that was read belongs to the new one all the same.
    fn replacement(&self, before: &Key, record: &Record) -> Result<Option<Replacement>> {
        // A call goes on with the version of the interface that it read.
        if obi::read_only(&before.document) {
            return Ok(None);
        }
        let mut options = File::options();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let Ok(file) = crate::storage::patient(|| options.open(&before.document)) else {
            return Ok(None);
        };
        if !file.metadata()?.is_file() {
            return Ok(None);
        }
        let bytes = obi::admitted(file)?;
        let Ok(loaded) = obi::Versioned::from_bytes(bytes).loaded(&before.document) else {
            return Ok(None);
        };
        let Some(document) = loaded.validation.conformant() else {
            return Ok(None);
        };
        let Some(source) = document.source(&before.source) else {
            return Ok(None);
        };
        let key = Key::from_source(&before.document, &source)?;
        if key.same_entry(before) || !key.matches(record) {
            return Ok(None);
        }
        Ok(match self.lookup_locked(&key)? {
            Lookup::Found(found) => Some(Replacement {
                document,
                key,
                found,
            }),
            _ => None,
        })
    }

    /// An advisory comparison never asks the user to unlock a credential.
    /// An unavailable record leaves the prediction unknown.
    pub fn lookup_for_refresh(
        &self,
        path: &str,
        before: Option<&Source>,
        after: &Source,
    ) -> Option<(Option<Found>, Option<Found>)> {
        let document = document_name(path).ok()?;
        let source = after.key();
        let Some((record, at)) = self.read_without_prompt(&document, source)? else {
            return Some((None, None));
        };
        let found = |of: &Source| {
            let data = of.data();
            let data = data.as_ref().map(JsonValue::view);
            let key = Key::at(document.clone(), source, &of.kind(), data);
            key.found(&record, &at).ok()
        };
        let new = found(after)?;
        let old = match before {
            Some(before) => found(before)?,
            None => new.clone(),
        };
        Some((old, new))
    }

    pub fn has_context_without_prompt(&self, key: &Key) -> bool {
        self.read_without_prompt(&key.document, &key.source)
            .flatten()
            .is_some_and(|(record, at)| key.found(&record, &at).is_ok_and(|found| found.is_some()))
    }

    fn read_without_prompt(&self, document: &str, source: &str) -> Option<Option<(Record, Place)>> {
        let Some(_lock) = self.lock(false).ok()? else {
            return Some(None);
        };
        self.read_with(&record_id(document, source), Backend::read_without_prompt)
            .ok()
    }

    fn read_for(&self, document: &str, source: &str) -> Result<Option<(Record, Place)>> {
        self.read(&record_id(document, source))
            .map_err(|unread| unread.stored_for(document, source))
    }
    fn lookup_locked(&self, key: &Key) -> Result<Lookup> {
        let Some((record, at)) = self.read_for(&key.document, &key.source)? else {
            return Ok(Lookup::Absent);
        };
        key.looked_up(&record, &at)
    }
    /// Whether there is a record, without a look into it.
    fn has(&self, key: &Key) -> bool {
        let path = self.dir.join(record_id(&key.document, &key.source));
        fs::symlink_metadata(path).is_ok()
    }
    /// Claim one renewal token after the service rejected a stored credential.
    /// Remove it before the exchange, so cancellation and a failed renewal
    /// both leave it gone. The lock prevents a concurrent rotation, removal
    /// or replacement from being undone when the exchange finishes.
    pub(super) async fn renew(
        &self,
        key: &Key,
        places: &[String],
        sent: &Context,
        original: &Context,
        warnings: &Warnings,
        answer: impl AsyncFn(&str, &str) -> Option<Context>,
    ) -> Result<Option<(Renewed, Context)>> {
        let Some(_lock) = self.lock(false)? else {
            return Ok(None);
        };
        let named = |unread: Unread| unread.stored_for(&key.document, &key.source);
        let Some((mut record, at)) = self
            .read_for(&key.document, &key.source)?
            .filter(|_| key.current())
        else {
            return Ok(None);
        };
        // What is not for this version of the source stays in the record, and out
        // of this.
        let Some(counted) = key.counted(&record, &at).map_err(named)?.record else {
            return Ok(None);
        };
        let usable = counted.context(&at).map_err(named)?;
        let stored = record.context(&at).map_err(named)?;
        let Some((place, previous, reuse)) = places.iter().find_map(|place| {
            let sent = sent.value().value().at(place)?.as_str()?;
            let original = original.value().value().at(place)?.as_str()?;
            if sent != original {
                return None;
            }
            let access = usable.value().value().at(place)?.as_str()?;
            let reuse = access != sent
                && counted
                    .renewed_from
                    .get(place)
                    .is_some_and(|digest| *digest == credential_digest(&sent));
            // Renew only the credential the service rejected. One stored since this
            // call's request went out, by hand or by another sign-in, is not this call's.
            let claim = access == sent && counted.renewals.contains_key(place);
            (reuse || claim).then_some((place, access, reuse))
        }) else {
            return Ok(None);
        };
        if reuse {
            // Another caller renewed exactly the credential we sent.
            let Some(next) = answer(place, &previous).await else {
                return Ok(None);
            };
            let retry = Renewed {
                place: place.clone(),
                access: previous.into_owned(),
                renewal: None,
            };
            return Ok(Some((retry, next)));
        }
        // The synchronous lock, read and identity checks may have spanned
        // an interruption. Leave an unclaimed token in its original record.
        invocation_checkpoint().await;
        let renewal = record
            .renewals
            .remove(place)
            .expect("matched a stored renewal");
        record.renewed_from.remove(place);
        self.write_record(&record, at.backend, true)?;
        let mut claim = ClaimedRenewal {
            key,
            warnings,
            saved: false,
        };
        let Some((access, renewal)) = renewal.renew().await else {
            return Ok(None);
        };
        let Some(retry) = answer(place, &access).await else {
            return Ok(None);
        };
        if !key.current() {
            return Ok(None);
        }
        let Some(next) = context::renewed(&stored, place, &access) else {
            return Ok(None);
        };
        record.context = next.value().value().text().into();
        record
            .renewed_from
            .insert(place.clone(), credential_digest(&previous));
        record.renewals.insert(place.clone(), renewal);
        if let Some(limit) = at.backend.record_limit()
            && !record.fits(limit)?
        {
            record.renewals.remove(place);
            // If only the credential fits, callers can still use it on a new call.
            if !record.fits(limit)? {
                record.renewed_from.remove(place);
            }
        }
        if self.write_record(&record, at.backend, true).is_err() {
            return Ok(None);
        }
        claim.saved = true;
        let kept = record.renewals.remove(place);
        if kept.is_none() {
            warnings.warn(format!(
                "could not keep the renewal token for {} because the credential record would exceed {} bytes. Sign in again when the credential expires",
                text::visible(&key.source), at.backend.record_limit().expect("the renewal was removed only at the store limit")
            ));
        }
        Ok(Some((
            Renewed {
                place: place.clone(),
                access,
                renewal: kept,
            },
            retry,
        )))
    }

    /// A second rejection discards only the renewal token this caller used.
    pub(super) fn discard(&self, key: &Key, retry: &Renewed, warnings: &Warnings) -> Result<()> {
        let Some(renewal) = &retry.renewal else {
            return Ok(());
        };
        let Some(_lock) = self.lock(false)? else {
            return Ok(());
        };
        let named = |unread: Unread| unread.stored_for(&key.document, &key.source);
        if let Some((mut record, at)) = self.read_for(&key.document, &key.source)?
            && let Some(counted) = key.counted(&record, &at).map_err(named)?.record
            && counted.renewals.get(&retry.place) == Some(renewal)
        {
            let stored = record.context(&at).map_err(named)?;
            if stored
                .value()
                .value()
                .at(&retry.place)
                .and_then(|v| v.as_str())
                .as_deref()
                == Some(retry.access.as_str())
            {
                record.renewals.remove(&retry.place);
                record.renewed_from.remove(&retry.place);
                self.write_record(&record, at.backend, true)?;
                key.warn_renewal_removed(warnings);
            }
        }
        Ok(())
    }

    /// Store `value` as the whole object for the entry (ob context set). The
    /// choices stored for its operations are kept: they are no member of
    /// the object, and ob context remove removes them.
    pub fn set(&self, key: &Key, value: &Context, dry_run: bool) -> Result<Stored> {
        let _lock = self.lock_for_set(key, dry_run)?;
        let (mut stored, write) =
            self.prepare_store(key, value, None, None, &AcquiredRenewals::new(), dry_run)?;
        if let Some(write) = write {
            self.give(key, &write, true, &mut stored)?;
        }
        Ok(stored)
    }
    /// Saves what a person gives, and notes what for ([super::covered]). Nothing else
    /// is stored in between, so no note takes the place of a newer one. Where ob
    /// is stopped in between, the note there is for another act, and says nothing.
    /// `whole`: all of it is given now.
    fn give(&self, key: &Key, write: &RecordWrite, whole: bool, stored: &mut Stored) -> Result<()> {
        stored.changed = write.save(self)?;
        let at = self.place(&record_id(&key.document, &key.source), write.backend);
        let now = write.record.found(&at);
        let now = now.map_err(|unread| unread.stored_for(&key.document, &key.source))?;
        let had = stored.had.as_ref();
        if let Some(document) = &self.seen {
            let given = covered::Given {
                had,
                now: &now,
                whole,
            };
            match covered::note(self, key, document.view(), &given) {
                Ok(counts) => stored.counts = counts,
                Err(why) => {
                    // The one that is there can be for this very sign-in, from before.
                    let id = record_id(&key.document, &key.source);
                    let _ = fs::remove_file(self.notes().dir.join(id));
                    stored.unnoted = Some(covered::unnoted(&key.source, &why.message));
                }
            }
        }
        stored.now = Some(now);
        Ok(())
    }
    /// Refuses a preview of what would not fit. Another look at the record is
    /// taken only where its store has a limit, which the macOS Keychain, the one
    /// that can ask a person at each look, does not have.
    /// The caller holds the lock, which a second handle would wait for forever.
    fn check_room(&self, key: &Key, value: &Context, choices: &Choices) -> Result<()> {
        if self.backend_locked(key)?.record_limit().is_none() {
            return Ok(());
        }
        let write = self.record_to_write(key, value, Some(choices), true, |_| {})?;
        write.check(write.backend.record_limit())
    }
    /// Where an answer would go and what of it, looked at before a person is asked
    /// whether to store it. An error says why it cannot be stored. Renewal tokens
    /// that do not fit beside their credentials are taken out of
    /// `acquired_renewals`.
    pub(super) fn room(
        &self,
        key: &Key,
        value: &Context,
        open: &[String],
        choice: Option<(&str, &Context)>,
        acquired_renewals: &mut AcquiredRenewals,
    ) -> Result<Room> {
        let (destination, limit) = self.destination_and_limit(key)?;
        self.room_within(limit, key, value, open, choice, acquired_renewals)
            .map(|renewal| Room {
                destination,
                renewal,
            })
    }
    fn room_within(
        &self,
        limit: Option<u64>,
        key: &Key,
        value: &Context,
        open: &[String],
        choice: Option<(&str, &Context)>,
        acquired_renewals: &mut AcquiredRenewals,
    ) -> Result<Renewable> {
        let renewable = match acquired_renewals.values().any(Option::is_some) {
            true => Renewable::Yes,
            false => Renewable::No,
        };
        if limit.is_none() {
            return Ok(renewable);
        }
        let _lock = self.lock(false)?;
        let (_, write) =
            self.prepare_store(key, value, Some(open), choice, acquired_renewals, false)?;
        let Some(mut write) = write else {
            return Ok(renewable);
        };
        let left = write.leave_renewals(acquired_renewals, limit)?;
        write.check(limit)?;
        Ok(match left {
            None => renewable,
            Some(warning) => {
                (acquired_renewals.values_mut()).for_each(|renewal| *renewal = None);
                Renewable::Not(warning)
            }
        })
    }
    /// Store `value` as the whole choice object for `operation`, in place
    /// of what is stored for it (ob context set --operation), keeping the
    /// context stored for the source and for its other operations
    /// (Decision panel 2026-12-02, round 2, row 79). A record for an
    /// earlier entry of the source, or one ob cannot read, is replaced, as
    /// [Store::set] replaces it.
    pub fn set_choice(
        &self,
        key: &Key,
        operation: &str,
        value: &Context,
        dry_run: bool,
    ) -> Result<Stored> {
        let _lock = self.lock_for_set(key, dry_run)?;
        let mut stored = Stored::default();
        let mut found = || -> Read<Option<Found>> {
            let Some((r, at)) = self.read(&record_id(&key.document, &key.source))? else {
                return Ok(None);
            };
            let Counted { record, left } = key.counted(&r, &at)?;
            Ok(match record {
                Some(counted) => {
                    stored.left = left;
                    Some(counted.found(&at)?)
                }
                None => {
                    stored.earlier = true;
                    r.removed_by(&at, None, Some((operation, value)), &mut stored.removed);
                    None
                }
            })
        };
        let found = match found() {
            Err(Unread::Record(_)) => None,
            found => found.map_err(|unread| unread.stored_for(&key.document, &key.source))?,
        };
        stored.had.clone_from(&found);
        let (context, mut choices) = match found {
            Some(found) => (found.context, found.choices),
            None => (context::parse(b"{}")?, Choices::new()),
        };
        let mut chosen = Stored::default();
        match choices.get(operation) {
            Some(before) => {
                compared(&mut chosen, before, value, value, None);
                chosen.changed =
                    before.value().value().semantic_eq(value.value().value()) != Some(true);
            }
            None => {
                chosen.added = (context::members(value).into_iter())
                    .map(|(name, _)| name)
                    .collect();
                chosen.first = true;
                chosen.changed = true;
            }
        }
        stored.changed = chosen.changed;
        stored.choice = Some((operation.to_owned(), Box::new(chosen)));
        choices.insert(operation.to_owned(), value.clone());
        if dry_run {
            self.check_room(key, &context, &choices)?;
        } else {
            let gives = covered::gives(key, stored.had.as_ref(), (&context, &choices));
            let write = self.prepare_record(key, &context, Some(&choices), gives, |_| {})?;
            self.give(key, &write, false, &mut stored)?;
        }
        Ok(stored)
    }
    /// Store `value`, a choice object, for every operation of the source (ob
    /// context set --all-operations): its members are added to the source's
    /// context as an answer at a terminal adds them ([Store::merge]), so
    /// credentials and the operations' own choices stay.
    pub fn set_choice_for_all(&self, key: &Key, value: &Context, dry_run: bool) -> Result<Stored> {
        let _lock = self.lock_for_set(key, dry_run)?;
        let none = AcquiredRenewals::new();
        let (mut stored, write) =
            self.prepare_store(key, value, Some(&[]), None, &none, dry_run)?;
        if let Some(write) = write {
            self.give(key, &write, false, &mut stored)?;
        }
        Ok(stored)
    }
    /// Remove the choices stored for `operation` from the record stored for
    /// the document and source, whichever entry it was stored for; whether
    /// any were stored. A record left holding nothing goes.
    pub fn remove_choice(&self, doc: &str, source: &str, operation: &str) -> Result<bool> {
        let document = document_name(doc)?;
        let Some(_lock) = self.lock(false)? else {
            return Ok(false);
        };
        // As in [Store::remove].
        self.tidy(true);
        let named = |unread: Unread| unread.stored_for(&document, source);
        let Some((record, at)) = self.read_for(&document, source)? else {
            return Ok(false);
        };
        let mut choices = record.choices(&at).map_err(named)?;
        if choices.remove(operation).is_none() {
            return Ok(false);
        }
        let context = record.context(&at).map_err(named)?;
        if choices.is_empty() && context::members(&context).is_empty() {
            self.remove_locked(&document, source)?;
        } else {
            self.set_locked(&record.key(), &context, Some(&choices), |_| {})?;
        }
        Ok(true)
    }
    /// Add `value`'s members to what is stored for the entry, keeping the
    /// others: what a person answers at a prompt is what that challenge
    /// asked for, not all the source needs. A member it gives again replaces
    /// what is stored, unless its challenge leaves it an open object, one of
    /// `open` ([context::merged]), which is added to member by member.
    /// Where a person removed since what the call found, `found`, nothing is
    /// stored: the answer can hold some of it. The same holds where somebody has
    /// given something else since in a place that the answer would write.
    /// `choice`: what the person chose for an operation among the
    /// alternatives the kind elects between, added the same way to what is
    /// stored for that operation alone.
    pub(super) fn merge(
        &self,
        key: &Key,
        found: Option<&Found>,
        value: &Context,
        open: &[String],
        choice: Option<(&str, &Context)>,
        acquired_renewals: &AcquiredRenewals,
    ) -> Result<Option<Stored>> {
        let _lock = self.lock(true)?;
        // A source replacement can publish while an invocation is trying
        // the answer. Check under the same lock that publishes replacements.
        // A URL is never fetched again just to save context.
        if !key.current() || found.is_some() && !self.has(key) {
            return Ok(None);
        }
        let (mut stored, write) =
            self.prepare_store(key, value, Some(open), choice, acquired_renewals, false)?;
        if is_given_since(found, stored.had.as_ref(), value, open) {
            return Ok(None);
        }
        if let Some(mut write) = write {
            // Another process can add to the record while the question is open.
            let limit = write.backend.record_limit();
            stored.renewal_left = write.leave_renewals(acquired_renewals, limit)?;
            self.give(key, &write, false, &mut stored)?;
        }
        Ok(Some(stored))
    }
    /// `open`: whether `value` is merged, and where.
    fn prepare_store(
        &self,
        key: &Key,
        value: &Context,
        open: Option<&[String]>,
        choice: Option<(&str, &Context)>,
        acquired_renewals: &AcquiredRenewals,
        dry_run: bool,
    ) -> Result<(Stored, Option<RecordWrite>)> {
        let merge = open.is_some();
        let mut stored = Stored::default();
        let mut found = || -> Read<Option<Found>> {
            let Some((r, at)) = self.read(&record_id(&key.document, &key.source))? else {
                return Ok(None);
            };
            let Counted { record, left } = key.counted(&r, &at)?;
            Ok(match record {
                Some(counted) => {
                    // A whole-object write clears renewal history even at equal values.
                    stored.changed = !key.matches(&r) || !merge && !counted.renewed_from.is_empty();
                    stored.left = left;
                    Some(counted.found(&at)?)
                }
                None => {
                    stored.earlier = true;
                    if !merge {
                        r.removed_by(&at, Some(value), None, &mut stored.removed);
                    }
                    None
                }
            })
        };
        let base = match found() {
            // Storing replaces the whole object, so nothing of a record ob
            // cannot read is wanted; adding to one would drop the rest.
            Err(Unread::Record(_)) if !merge => None,
            found => found.map_err(|unread| unread.stored_for(&key.document, &key.source))?,
        };
        stored.had.clone_from(&base);
        let (base, mut choices) = match base {
            Some(found) => (Some(found.context), found.choices),
            None => (None, Choices::new()),
        };
        let next = match (&base, open) {
            (Some(base), Some(open)) => context::merged(Some(base), value, open)?,
            _ => value.clone(),
        };
        if let Some(base) = &base {
            compared(&mut stored, base, value, &next, open);
        }
        if merge {
            let given = context::members(value);
            stored.own_choices = (choices.iter())
                .filter(|(_, own)| {
                    let own = own.value().value();
                    given.iter().any(|(name, _)| own.get(name).is_some())
                })
                .map(|(operation, _)| operation.clone())
                .collect();
        }
        if dry_run {
            self.check_room(key, &next, &choices)?;
            stored.changed |= base.as_ref().is_none_or(|old| {
                old.value().value().semantic_eq(next.value().value()) != Some(true)
            });
            return Ok((stored, None));
        }
        // A choice the source's context makes already needs no copy for
        // the operation, unless the operation's own differs.
        let choice = match choice {
            Some((operation, choice)) => {
                let own = choices.get(operation);
                context::beside(choice, &next, own)?.map(|choice| (operation, choice))
            }
            None => None,
        };
        if let Some((operation, choice)) = choice {
            let open = open.unwrap_or_default();
            let mut chosen = Stored::default();
            let next = match choices.get(operation) {
                Some(before) => {
                    let next = context::merged(Some(before), &choice, open)?;
                    compared(&mut chosen, before, &choice, &next, Some(open));
                    chosen.changed =
                        before.value().value().semantic_eq(next.value().value()) != Some(true);
                    next
                }
                None => {
                    chosen.added = (context::members(&choice).into_iter())
                        .map(|(name, _)| name)
                        .collect();
                    chosen.first = true;
                    chosen.changed = true;
                    choice
                }
            };
            stored.choice = Some((operation.to_owned(), Box::new(chosen)));
            choices.insert(operation.to_owned(), next);
        }
        let gives = !merge || covered::gives(key, stored.had.as_ref(), (&next, &choices));
        let write = self.prepare_record(key, &next, Some(&choices), gives, |record| {
            // An explicit write to this place supersedes even an equal renewed value.
            record
                .renewed_from
                .retain(|place, _| value.value().value().at(place).is_none());
            for (place, renewal) in acquired_renewals {
                if let Some(renewal) = renewal
                    && value
                        .value()
                        .value()
                        .at(place)
                        .and_then(|v| v.as_str())
                        .is_some()
                {
                    record.renewals.insert(place.clone(), renewal.clone());
                } else {
                    record.renewals.remove(place);
                }
            }
        })?;
        Ok((stored, Some(write)))
    }
    /// Write `value` as the context stored for the entry, with `choices`
    /// for its operations; None keeps those of the entry's record, if any. No
    /// person gives anything with it.
    fn set_locked(
        &self,
        key: &Key,
        value: &Context,
        choices: Option<&Choices>,
        update: impl FnOnce(&mut Record),
    ) -> Result<bool> {
        self.prepare_record(key, value, choices, false, update)?
            .save(self)
    }
    fn prepare_record(
        &self,
        key: &Key,
        value: &Context,
        choices: Option<&Choices>,
        gives: bool,
        update: impl FnOnce(&mut Record),
    ) -> Result<RecordWrite> {
        self.record_to_write(key, value, choices, gives, update)
    }

    // A dry run must be able to check the encoded size without finishing
    // an update, even if the store appeared after the initial lock check.
    /// `gives`: a person gives a sign-in with it.
    fn record_to_write(
        &self,
        key: &Key,
        value: &Context,
        choices: Option<&Choices>,
        gives: bool,
        update: impl FnOnce(&mut Record),
    ) -> Result<RecordWrite> {
        let id = record_id(&key.document, &key.source);
        // A record ob cannot read is replaced, in the store it names, if any.
        let existing = match self.record_file(&id, Backend::read) {
            Err(Unread::Record(record)) if !record.directory() => None,
            found => found.map_err(|unread| unread.stored_for(&key.document, &key.source))?,
        };
        let has_marker = existing.is_some();
        let backend = existing
            .as_ref()
            .map_or_else(|| self.default_backend(), |(it, _)| self.goes_on(*it));
        let stays = (existing.as_ref()).is_some_and(|(it, _)| *it == backend);
        let place = self.place(&id, backend);
        let there = match existing {
            Some((backend, file)) => self
                .contents(&id, backend, file, Backend::read)
                .map_err(|unread| unread.stored_for(&key.document, &key.source))?
                .and_then(|bytes| decode(&id, &bytes, &place).ok()),
            None => None,
        };
        // It is written anew where it was stored for another version of the source.
        let stays = stays && there.as_ref().is_some_and(|r| key.matches(r));
        let previous = there.and_then(|r| key.counted(&r, &place).ok()?.record);
        let choices: BTreeMap<String, String> = match choices {
            Some(choices) => (choices.iter())
                .map(|(operation, choice)| {
                    (operation.clone(), choice.value().value().text().into())
                })
                .collect(),
            None => previous
                .as_ref()
                .map(|r| r.choices.clone())
                .unwrap_or_default(),
        };
        let mut record = Record {
            version: RecordVersion,
            document: key.document.clone(),
            source: key.source.clone(),
            entry: key.entry.clone(),
            terms: None,
            given: previous.as_ref().and_then(|r| r.given.clone()),
            context: value.value().value().text().into(),
            choices,
            renewals: Default::default(),
            renewed_from: Default::default(),
        };
        record.terms = match (key.of.is_some(), &previous) {
            // The key of a record says nothing of its source.
            (false, Some(previous)) => previous.terms.clone(),
            _ => record.found(&place).ok().and_then(|it| key.terms_for(&it)),
        };
        if let Some(r) = &previous
            && !(r.renewals.is_empty() && r.renewed_from.is_empty())
            && let Ok(old) = r.context(&place)
        {
            let unchanged = |at: &str| {
                let before = old.value().value().at(at).and_then(|v| v.as_str());
                before.is_some() && before == value.value().value().at(at).and_then(|v| v.as_str())
            };
            record.renewals = r.renewals.clone();
            record.renewals.retain(|at, _| unchanged(at));
            record.renewed_from = r.renewed_from.clone();
            record.renewed_from.retain(|at, _| unchanged(at));
        }
        update(&mut record);
        let is_there = previous.as_ref().is_some_and(|r| {
            stays
                && r.renewals == record.renewals
                && r.renewed_from == record.renewed_from
                && r.context(&place).is_ok_and(|stored| {
                    stored.value().value().semantic_eq(value.value().value()) == Some(true)
                })
                && r.choices(&place)
                    .is_ok_and(|stored| same_choices(&stored, &record.choices))
        });
        if gives && !is_there {
            record.given = Some(super::oauth::random()?);
        }
        // Without them it is for the source as it is now, and for no later one.
        if let Some(limit) = backend.record_limit()
            && !record.fits(limit)?
        {
            record.terms = None;
        }
        Ok(RecordWrite {
            record,
            backend,
            has_marker,
            changes: !is_there,
        })
    }
    fn write_record(&self, record: &Record, backend: Backend, has_marker: bool) -> Result<()> {
        let id = record_id(&record.document, &record.source);
        // A note that something is to go holds no login, and has to be written also
        // in a session that cannot encrypt one.
        let backend = match record.entry {
            Some(_) => self.goes_on(backend),
            None => backend,
        };
        let bytes = record.bytes()?;
        check_record_size(record, bytes.len(), backend.record_limit(), backend)?;
        match backend.marker() {
            None => self.persist(&id, &backend.sealed(bytes)?)?,
            Some(marker) => {
                // Publish the index under the lock first. A missing native
                // record reads as absent, including after an interrupted create.
                if !has_marker {
                    self.persist(&id, marker)?;
                }
                if let Err(e) = backend.write(&self.native_id(&id), &bytes) {
                    if !has_marker {
                        let _ = fs::remove_file(self.dir.join(&id));
                    }
                    return Err(e);
                }
            }
        }
        Ok(())
    }
    fn persist(&self, id: &str, bytes: &[u8]) -> Result<()> {
        let write = || failed(&self.dir, WRITE);
        let temp = crate::storage::temporary(&self.dir, true).map_err(write())?;
        #[cfg(unix)]
        crate::storage::access::unlisted(Part::Open(temp.as_file())).map_err(write())?;
        temp.as_file().write_all(bytes).map_err(write())?;
        temp.as_file().sync_all().map_err(write())?;
        #[cfg(test)]
        crate::loopback::writes();
        temp.persist(self.dir.join(id))
            .map_err(|e| write()(e.error))?;
        Ok(())
    }

    /// Every record, or the one stored for a document and source, whichever
    /// entry it was stored for, and those ob cannot read.
    // Retain only the caller's projection while scanning. In particular, a
    // masked listing never collects every secret-bearing record in memory.
    pub(super) fn list<T>(
        &self,
        only: Option<(&str, &str)>,
        mut project: impl FnMut(Key, &Context, &Choices, bool) -> T,
    ) -> Result<(Vec<T>, Vec<Unlisted>)> {
        self.scan(only, |key, context, choices, renewal, lock| {
            // Each record is already read in full. Checking its document can
            // take time, and other calls must still be able to use the store.
            lock.unlock().map_err(failed(&self.dir, READ))?;
            let row = project(key, context, choices, renewal);
            self.wait_for_lock(lock, READ)?;
            Ok(row)
        })
    }

    /// The ID of every record.
    fn ids(&self) -> Result<Vec<String>> {
        let mut ids = vec![];
        for file in fs::read_dir(&self.dir).map_err(failed(&self.dir, READ))? {
            let name = file.map_err(failed(&self.dir, READ))?.file_name();
            ids.extend(
                name.to_str()
                    .filter(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                    .map(str::to_owned),
            );
        }
        Ok(ids)
    }
    fn scan<T>(
        &self,
        only: Option<(&str, &str)>,
        mut project: impl FnMut(Key, &Context, &Choices, bool, &File) -> Result<T>,
    ) -> Result<(Vec<T>, Vec<Unlisted>)> {
        let (mut entries, mut unlisted) = (vec![], vec![]);
        let Some(lock) = self.lock(false)? else {
            return Ok((entries, unlisted));
        };
        let ids = match only {
            Some((document, source)) => vec![record_id(document, source)],
            None => self.ids()?,
        };
        for id in ids {
            let found = || -> Read<Option<(Key, Context, Choices, bool)>> {
                Ok(match self.read(&id)? {
                    // Preview IDs are opaque. They must never be interpreted as
                    // paths in the caller's working directory.
                    Some((r, _)) if preview_key(&r.document) => None,
                    Some((r, at)) => {
                        let context = r.context(&at)?;
                        let choices = r.choices(&at)?;
                        let renewal = !r.renewals.is_empty();
                        Some((r.key(), context, choices, renewal))
                    }
                    None => None,
                })
            };
            let (record, newer) = match found() {
                Ok(Some((key, context, choices, renewal))) => {
                    entries.push(project(key, &context, &choices, renewal, &lock)?);
                    continue;
                }
                Ok(None) => continue,
                Err(Unread::Record(record)) => (record, false),
                Err(Unread::Newer(record)) => (record, true),
                Err(Unread::Store(error)) => return Err(error),
            };
            let stored_for = only
                .map(|(document, source)| (document.to_owned(), source.to_owned()))
                .or_else(|| self.stored_for(&id));
            if stored_for.as_ref().is_some_and(|(doc, _)| preview_key(doc)) {
                continue;
            }
            unlisted.push(Unlisted {
                stored_for,
                record,
                newer,
            });
        }
        Ok((entries, unlisted))
    }
    /// The keys of the records stored for `key`'s source and entry under
    /// another document: where its context was kept before the document
    /// was moved or copied (Decision panel 2026-12-02, item 55). Old
    /// preview records never participate in file sign-in transfers.
    /// Nobody is asked to open what is another document's, so a record that ob
    /// cannot read without a question is not among them.
    pub(crate) fn elsewhere(&self, key: &Key) -> Result<Vec<(Key, Found)>> {
        if preview_key(&key.document) {
            return Ok(vec![]);
        }
        let Some(_lock) = self.lock(false)? else {
            return Ok(vec![]);
        };
        let mut found = vec![];
        for id in self.ids()? {
            let read = self.read_with(&id, Backend::read_without_prompt);
            let Ok(Some((record, at))) = read else {
                continue;
            };
            let Ok(stored) = record.found(&at) else {
                continue;
            };
            let of = record.key();
            if of.document != key.document
                && !preview_key(&of.document)
                && of.source == key.source
                && key.entry.is_some()
                && of.entry == key.entry
            {
                found.push((of, stored));
            }
        }
        Ok(found)
    }
    /// Move the record stored for `from` to `to`, the same source and entry
    /// under another document, with the choices stored for its operations.
    /// None, and nothing moved, when `to` has a record by now or the record
    /// no longer matches `from`.
    pub(crate) fn relocate(&self, from: &Key, to: &Key) -> Result<Option<Found>> {
        let _lock = self.lock(true)?;
        let read = |key: &Key| {
            (self.read(&record_id(&key.document, &key.source)))
                .map_err(|unread| unread.stored_for(&key.document, &key.source))
        };
        if from.source != to.source || from.entry != to.entry || read(to)?.is_some() {
            return Ok(None);
        }
        let Some((record, at)) = read(from)?.filter(|(record, _)| from.matches(record)) else {
            return Ok(None);
        };
        let damaged = |unread: Unread| unread.stored_for(&from.document, &from.source);
        let found = record.found(&at).map_err(damaged)?;
        self.set_locked(to, &found.context, Some(&found.choices), |new| {
            new.given.clone_from(&record.given);
            new.terms = record.terms;
            new.renewals = record.renewals;
            new.renewed_from = record.renewed_from;
        })?;
        if let Some(note) = self.covered(from, found.given.as_deref()) {
            // Without it, ob asks.
            let _ = self.cover(to, &note.moved_to(to));
        }
        if let Err(error) = self.remove_locked(&from.document, &from.source) {
            // Kept under one document only: the new record goes again.
            let _ = self.remove_locked(&to.document, &to.source);
            return Err(error);
        }
        Ok(Some(found))
    }
    /// What a record ob cannot read was stored for, where that can be told.
    fn stored_for(&self, id: &str) -> Option<(String, String)> {
        let file = self.bytes(id, true).ok()??;
        let backend = self.backend(id, &file).ok()?;
        identity(id, &self.contents(id, backend, file, Backend::read).ok()??)
    }
    /// The record that `rule` leaves for the entry `key` of what is for `from` of
    /// `old`; None where it leaves nothing, or nothing changes.
    fn kept(
        &self,
        (from, key): (&Key, &Key),
        rule: &Rule<'_>,
        (old, at): &(Record, Place),
    ) -> Result<Option<RecordWrite>> {
        let named = |unread: Unread| unread.stored_for(&key.document, &key.source);
        let Some(old) = from.counted(old, at).map_err(named)?.record else {
            return Ok(None);
        };
        let found = old.found(at).map_err(named)?;
        let Some(keep) = rule(&found) else {
            return Ok(None);
        };
        let kept = keep.of(&found)?;
        let write =
            self.prepare_record(key, &kept.context, Some(&kept.choices), false, |record| {
                let goes_on = |at: &String| keep.renews(at);
                record.given.clone_from(&old.given);
                record.renewals = old.renewals.clone();
                record.renewals.retain(|at, _| goes_on(at));
                record.renewed_from = old.renewed_from.clone();
                record.renewed_from.retain(|at, _| goes_on(at));
            })?;
        Ok(Some(write).filter(|write| write.changes))
    }

    /// The notes of what each stored sign-in was given for ([super::covered]), in
    /// files with the names of their records. They hold no secret, so they are no
    /// part of a record, whose size a system's store can limit.
    fn notes(&self) -> Self {
        self.beside("covered")
    }
    /// What the sign-in stored for `key` was `given` for, as far as ob noted it. A
    /// note that ob cannot read is as good as none.
    pub(super) fn covered(&self, key: &Key, given: Option<&str>) -> Option<covered::Covered> {
        self.noted(key).filter(|note| note.is_of(given))
    }
    /// The same, or the note of a sign-in before.
    pub(super) fn noted(&self, key: &Key) -> Option<covered::Covered> {
        let id = record_id(&key.document, &key.source);
        let notes = self.notes();
        let size = fs::symlink_metadata(notes.dir.join(&id)).ok()?.len();
        let bytes = (size <= covered::LIMIT as u64).then(|| notes.bytes(&id, false).ok()?)??;
        covered::Covered::read(&bytes, key)
    }
    /// Notes what the sign-in stored for `key` is given for. The caller holds the
    /// lock, and has seen what is stored since.
    pub(super) fn cover(&self, key: &Key, note: &covered::Covered) -> Result<()> {
        let (notes, bytes) = (self.notes(), note.bytes()?);
        private_dir(&notes.dir)?;
        notes.persist(&record_id(&key.document, &key.source), &bytes)
    }
    /// After a yes to `calls`: adds them to the note of each sign-in, if all are
    /// still what the call found. Gives the sources whose note cannot be written.
    pub(super) fn agree(
        &self,
        sends: &[covered::Sends],
        calls: &[(covered::Called, covered::Noted)],
        so: &str,
    ) -> Result<BTreeMap<String, String>> {
        let lock = self.lock(false)?;
        for covered::Sends { key, found, .. } in sends {
            let now = match &lock {
                Some(_) => self.lookup_locked(key)?,
                None => Lookup::Absent,
            };
            match now {
                Lookup::Found(now) if now.is(found) => {}
                Lookup::Absent => return Err(was_removed(&key.source, "ob asked", so)),
                _ => return Err(was_replaced(&key.source, "ob asked", so)),
            }
        }
        let mut unnoted = BTreeMap::new();
        for covered::Sends { key, found, .. } in sends {
            let given = found.given.as_deref();
            let mut note =
                (self.covered(key, given)).unwrap_or_else(|| covered::Covered::empty(key, given));
            note.add(calls);
            if let Err(why) = self.cover(key, &note) {
                unnoted.insert(key.source.clone(), why.message);
            }
        }
        Ok(unnoted)
    }

    fn tidy(&self, _may_ask: bool) {
        let _ = self.swept();
        let _ = self.notes().swept();
    }
    /// Hold the store lock until publication so a failed document write can
    /// restore the original credentials without overwriting a concurrent set.
    pub(crate) fn publish(
        &self,
        changes: &[(Key, Next<'_>)],
        publish: impl FnOnce() -> crate::error::Result<()>,
    ) -> Result<bool> {
        if changes.is_empty() {
            publish()?;
            return Ok(false);
        }
        let creating = (changes.iter()).any(|(_, next)| !matches!(next, Next::Removed));
        let Some(_lock) = self.lock(creating)? else {
            publish()?;
            return Ok(false);
        };
        let mut undo = Vec::new();
        let mut removed = false;
        let commit = || -> Result<()> {
            for (key, next) in changes {
                let named = |unread: Unread| unread.stored_for(&key.document, &key.source);
                let old = self
                    .read(&record_id(&key.document, &key.source))
                    .map_err(named)?;
                let of = |entry: &Key| -> Result<bool> {
                    let Some((record, at)) = &old else {
                        return Ok(false);
                    };
                    let counted = entry.counted(record, at).map_err(named)?;
                    Ok(counted.record.is_some())
                };
                match next {
                    Next::Removed if !of(key)? => continue,
                    Next::Checked(from, _) if !of(from)? => continue,
                    _ => (),
                }
                if let Some((record, at)) = &old {
                    record.found(at).map_err(named)?;
                }
                let kept = match (&old, next) {
                    (Some(old), Next::Checked(from, rule)) => self.kept((from, key), rule, old)?,
                    _ => None,
                };
                let note = (self.notes()).bytes(&record_id(&key.document, &key.source), false);
                let had = match &old {
                    Some((record, at)) => key.found(record, at)?,
                    None => None,
                };
                undo.push((key, old, note.ok().flatten()));
                match next {
                    Next::Acquired(value) => {
                        let write = self.prepare_record(key, value, None, true, |record| {
                            record.renewed_from.clear();
                        })?;
                        let mut stored = Stored {
                            had,
                            ..Stored::default()
                        };
                        self.give(key, &write, true, &mut stored)?;
                    }
                    Next::Checked(..) => {
                        if let Some(write) = kept {
                            write.save(self)?;
                        }
                    }
                    Next::Removed => {
                        removed |= self.remove_locked(&key.document, &key.source)?;
                    }
                }
            }
            publish()?;
            Ok(())
        };
        if let Err(e) = commit() {
            let mut unrestored = Vec::new();
            for (key, prior, note) in undo.into_iter().rev() {
                let result = match prior {
                    Some((record, at)) => at
                        .path
                        .try_exists()
                        .map_err(failed(&self.dir, WRITE))
                        .and_then(|exists| self.write_record(&record, at.backend, exists)),
                    None => self.remove_locked(&key.document, &key.source).map(|_| ()),
                };
                // Without its note, ob asks.
                if let Some(note) = note {
                    let id = record_id(&key.document, &key.source);
                    let _ = self.notes().persist(&id, &note);
                }
                if result.is_err() {
                    unrestored.push(format!(
                        "{} {}",
                        obi::label(&key.document),
                        text::visible(&key.source)
                    ));
                }
            }
            if !unrestored.is_empty() {
                return Err(Error::new(
                    3,
                    "",
                    format!(
                        "the previous stored context could not be restored for {}. Inspect these entries with ob context list and replace missing context with ob context set",
                        unrestored.join(", ")
                    ),
                ));
            }
            return Err(e);
        }
        Ok(removed)
    }

    /// Delete the temporary files of an ob that was stopped while it wrote a
    /// record, which can hold a key. Each is written under the lock, so none
    /// found under it is in use.
    fn swept(&self) -> Result<()> {
        let read = || failed(&self.dir, READ);
        for item in fs::read_dir(&self.dir).map_err(read())? {
            let item = item.map_err(read())?;
            let left = item.file_name().to_string_lossy().starts_with(".ob-");
            // A link or a folder of that name is not ob's.
            if left && item.file_type().map_err(read())?.is_file() {
                fs::remove_file(item.path()).map_err(failed(&self.dir, WRITE))?;
            }
        }
        Ok(())
    }
    fn lock_for_set(&self, key: &Key, dry_run: bool) -> Result<Option<File>> {
        if dry_run {
            self.preview_lock(&key.document, &key.source)
        } else {
            self.lock(true)
        }
    }

    fn preview_lock(&self, _document: &str, _source: &str) -> Result<Option<File>> {
        let Some(lock) = self.lock_file(false)? else {
            return Ok(None);
        };
        self.wait_for_lock(&lock, READ)?;
        Ok(Some(lock))
    }

    /// Inspect only the named record. The ordinary lock and read_for finish
    /// interrupted updates, which can delete files even on a read.
    pub(super) fn preview_removal(
        &self,
        doc: &str,
        source: &str,
        operation: Option<&str>,
    ) -> Result<bool> {
        let document = document_name(doc)?;
        let Some(_lock) = self.preview_lock(&document, source)? else {
            return Ok(false);
        };
        let named = |unread: Unread| unread.stored_for(&document, source);
        let Some((record, at)) = self.read(&record_id(&document, source)).map_err(named)? else {
            return Ok(false);
        };
        if let Some(operation) = operation {
            let choices = record.choices(&at).map_err(named)?;
            if !choices.contains_key(operation) {
                return Ok(false);
            }
            record.context(&at).map_err(named)?;
        }
        Ok(true)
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
        // A note without its record is of no use, and does no harm.
        let _ = fs::remove_file(self.notes().dir.join(&id));
        self.remove_id(&id, document, source)
    }
    fn remove_id(&self, id: &str, document: &str, source: &str) -> Result<bool> {
        // One that other users could have written is removed like any other.
        let found = (self.bytes(id, true))
            .and_then(|bytes| bytes.map(|bytes| self.backend(id, &bytes)).transpose());
        let (backend, present) = match found {
            Ok(None) => return Ok(false),
            Ok(Some(backend)) if backend.in_its_file() => (backend, true),
            Ok(Some(backend)) => (backend, backend.read(&self.native_id(id))?.is_some()),
            // What ob cannot read may mark a record in the system's store,
            // which removing one that is absent leaves as it is.
            Err(Unread::Record(record)) if !record.directory() => (self.default_backend(), true),
            Err(unread) => return Err(unread.stored_for(document, source)),
        };
        if present {
            backend.remove(&self.native_id(id))?;
        }
        #[cfg(test)]
        crate::loopback::writes();
        fs::remove_file(self.dir.join(id)).map_err(failed(&self.dir, WRITE))?;
        Ok(present)
    }
}
/// Whether somebody has given something else than the call `found`, by what is stored
/// `now`, in a place that `value` would write. `open` as in [Store::merge].
fn is_given_since(
    found: Option<&Found>,
    now: Option<&Found>,
    value: &Context,
    open: &[String],
) -> bool {
    let given = |of: Option<&Found>| of.and_then(|it| it.given.clone());
    if given(found) == given(now) {
        return false;
    }
    let mut places: Vec<(String, JsonRef<'_>)> =
        vec![(String::new(), value.value().value().view())];
    while let Some((at, value)) = places.pop() {
        if (at.is_empty() || open.contains(&at))
            && let Some(members) = value.members()
        {
            places.extend(members.map(|member| {
                let name = member.name.as_str().unwrap_or_else(|| member.name.text());
                (
                    format!("{at}/{}", super::challenge::token(&name)),
                    member.value,
                )
            }));
            continue;
        }
        let stored = |of: Option<&Found>| {
            of.and_then(|it| Some(it.context.value().value().at(&at)?.to_owned()))
        };
        let (was, is) = (stored(found), stored(now));
        let view = Option::map;
        if !carry::same(
            view(was.as_ref(), JsonValue::view),
            view(is.as_ref(), JsonValue::view),
        ) {
            return true;
        }
    }
    false
}
/// What storing `value` in place of, or merged into, `base` changed, by
/// member name, as `next`: added, kept, replaced, updated or, for a whole
/// object stored in its place (`open` None), removed.
fn compared(
    stored: &mut Stored,
    base: &Context,
    value: &Context,
    next: &Context,
    open: Option<&[String]>,
) {
    let merge = open.is_some();
    let old = context::members(base);
    let given = context::members(value);
    let after = context::members(next);
    stored.added = given
        .iter()
        .filter(|(name, _)| !old.iter().any(|(n, _)| n == name))
        .map(|(name, _)| name.clone())
        .collect();
    for (name, old_value) in &old {
        let now = after.iter().find(|(n, _)| n == name).map(|(_, v)| *v);
        let same = now
            .is_some_and(|now| (*old_value).to_owned().semantic_eq(&now.to_owned()) == Some(true));
        if !merge && !same {
            removed_members(
                *old_value,
                now,
                &format!("/{}", super::challenge::token(name)),
                &mut stored.removed,
            );
        }
        let open = open.unwrap_or_default();
        match given.iter().find(|(n, _)| n == name) {
            Some(_) if same => stored.kept.push(name.clone()),
            Some((_, given))
                if open.contains(&format!("/{}", super::challenge::token(name)))
                    && old_value.members().is_some()
                    && given.members().is_some() =>
            {
                stored.updated.push(name.clone());
            }
            Some(_) => stored.replaced.push(name.clone()),
            None if merge => stored.kept.push(name.clone()),
            None => stored.removed_whole.push(name.clone()),
        }
    }
}
/// Report lost member names by JSON Pointer, including in arrays of objects.
fn removed_members(
    old: openbindings::JsonRef<'_>,
    next: Option<openbindings::JsonRef<'_>>,
    path: &str,
    removed: &mut Vec<String>,
) {
    for member in old.members().into_iter().flatten() {
        let name = member.name.as_str().unwrap_or_else(|| member.name.text());
        let child = format!("{path}/{}", super::challenge::token(&name));
        let value = next.and_then(|n| n.get(&name));
        if value.is_none() {
            removed.push(child.clone());
        }
        removed_members(member.value, value, &child, removed);
    }
    for (i, element) in old.elements().into_iter().flatten().enumerate() {
        removed_members(
            element,
            next.and_then(|n| n.element(i)),
            &format!("{path}/{i}"),
            removed,
        );
    }
}
/// Whether the choices a record holds, `stored`, are `written`, as JSON
/// values.
fn same_choices(stored: &Choices, written: &BTreeMap<String, String>) -> bool {
    stored.len() == written.len()
        && stored.iter().all(|(operation, choice)| {
            (written.get(operation))
                .and_then(|text| openbindings::JsonValue::parse(text).ok())
                .is_some_and(|text| choice.value().value().semantic_eq(&text) == Some(true))
        })
}
fn decode(id: &str, bytes: &[u8], at: &Place) -> Read<Record> {
    if crate::storage::newer(bytes) {
        return Err(at.newer());
    }
    serde_json::from_slice(bytes)
        .ok()
        .filter(|record: &Record| id == record_id(&record.document, &record.source))
        .ok_or_else(|| at.damaged().into())
}
fn private_dir(dir: &Path) -> Result<()> {
    crate::storage::private_dir(dir).map_err(failed(dir, WRITE))?;
    Ok(())
}
#[cfg(windows)]
fn no_reparse(options: &mut OpenOptions) {
    use std::os::windows::fs::OpenOptionsExt;
    options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
}
/// The store holds secrets: each part of it, beside the records, must be
/// what it should be, and the user's alone. A refusal names the part and how
/// to repair it.
fn check_private(meta: &fs::Metadata, part: Part<'_>, path: &Path, dir: bool) -> Result<()> {
    exposure(meta, part, dir).map_err(|e| privacy_error(e, path, dir))
}
fn privacy_error(exposure: Exposure, path: &Path, dir: bool) -> Error {
    let shown = text::visible(&path.to_string_lossy()).into_owned();
    match &exposure {
        Exposure::Other(what) => {
            let error = Error::usage(format!("the context store expects {shown} to be {what}"));
            match exposure.moved_aside(path).filter(|_| dir) {
                Some(moved) => error.hint(format!(
                    "{moved}; ob makes the directory again when it stores context"
                )),
                None => error,
            }
        }
        Exposure::Owner => Error::usage(format!("{shown} belongs to another user"))
            .hint("set OB_CONFIG_DIR to a private directory you own"),
        Exposure::Open(_) => Error::usage(format!(
            "{shown} is open to other users; the context store must allow only its owner"
        ))
        .hint(exposure.repair(path).unwrap_or_default()),
    }
}
/// What makes a part of ob's per-user state, stored context or delegate
/// registrations, one ob refuses to use: another user could have written it.
pub(crate) enum Exposure {
    /// It is not `a directory` or `a regular file`, as it should be, but
    /// something else, such as a symbolic link.
    Other(&'static str),
    Owner,
    /// Other users may use it, by its mode or its access list. These
    /// arguments repair it: `chmod`'s before its name, a mode, or `-N`, which
    /// removes a macOS access list; on Windows `icacls`'s after its name,
    /// where they can be told.
    Open(Option<String>),
}
impl Exposure {
    /// What is wrong with the part, after its name.
    pub(crate) fn is(&self) -> String {
        match self {
            Self::Other(what) => format!("is not {what}"),
            Self::Owner => "belongs to another user".to_owned(),
            Self::Open(_) => "is open to other users".to_owned(),
        }
    }
    /// For a part that is not what it should be, such as a file where a
    /// directory belongs, the command that moves it aside, so ob can make
    /// the part again; nothing of it is lost.
    pub(crate) fn moved_aside(&self, path: &Path) -> Option<String> {
        let Self::Other(_) = self else {
            return None;
        };
        let from = path.to_string_lossy();
        let to = format!("{from}.old");
        Some(format!(
            "mv {} {} moves it aside",
            text::shell(&from),
            text::shell(&to)
        ))
    }
    /// The command that repairs the part at `path`, when one does.
    pub(crate) fn repair(&self, path: &Path) -> Option<String> {
        let Self::Open(Some(arguments)) = self else {
            return None;
        };
        let path = path.to_string_lossy();
        let path = text::shell(&path);
        if cfg!(windows) {
            Some(format!("icacls {path} {arguments}"))
        } else {
            Some(format!("chmod {arguments} {path}"))
        }
    }
}
/// Whether a part of ob's per-user state, a directory or a regular file, is
/// the user's alone, from its own metadata and access list, not those of
/// what a symbolic link there names. `part` is the one `meta` describes. On
/// Windows that is its owner and access list alone, judged as
/// [crate::storage::windows] says.
/// The directories above it are not checked: one others may write lets them
/// remove a part, not put one of theirs in its place, which its owner shows.
pub(crate) fn exposure(
    meta: &fs::Metadata,
    part: Part<'_>,
    dir: bool,
) -> std::result::Result<(), Exposure> {
    let other = || Exposure::Other(if dir { "a directory" } else { "a regular file" });
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return Err(other());
        }
    }
    if (dir && !meta.is_dir()) || (!dir && !meta.is_file()) {
        return Err(other());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != rustix::process::geteuid().as_raw() {
            return Err(Exposure::Owner);
        }
        if meta.mode() & 0o077 != 0 {
            let mode = if dir { "700" } else { "600" };
            return Err(Exposure::Open(Some(mode.into())));
        }
        if crate::storage::access::shared(part, meta.uid()) {
            return Err(Exposure::Open(Some("-N".into())));
        }
    }
    #[cfg(windows)]
    match crate::storage::windows::exposed(part, dir) {
        Some(crate::storage::windows::Exposed::Owner) => return Err(Exposure::Owner),
        Some(crate::storage::windows::Exposed::Open(repair)) => {
            return Err(Exposure::Open(repair));
        }
        None => {}
    }
    Ok(())
}
/// Open a file of ob's per-user state without following a symbolic link
/// there, or waiting on one that is a pipe.
pub(crate) fn unfollowed(options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
        );
    }
    #[cfg(windows)]
    no_reparse(options);
}

#[cfg(test)]
#[path = "../../tests/support/sealed_records.rs"]
mod sealed_records;
#[cfg(test)]
mod records {
    use super::*;
    use openbindings::{Document, JsonValue};

    /// A login of several long tokens can be larger than what a system's store
    /// holds in one record. It is stored whole or refused, and a refusal leaves
    /// what was there, or nothing.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    #[ignore = "requires a disposable account with an unlocked native credential store"]
    fn native_credential_store_keeps_a_whole_record_or_refuses_it() {
        struct Cleanup<'a>(&'a Store, String);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = self.0.remove(&self.1, "s");
            }
        }
        let root = tempfile::tempdir().unwrap();
        let store = Store {
            forced_files: false,
            ..store(root.path())
        };
        let backend = store.default_backend();
        assert!(backend != Backend::Files, "no native credential store");
        let document = format!("https://{:016x}.test/doc", getrandom::u64().unwrap());
        let _cleanup = Cleanup(&store, document.clone());
        let key = Key::new(&document, "s", "k", None).ok().unwrap();
        let id = record_id(&key.document, "s");
        let of = |letters: usize| {
            context(&serde_json::json!({"token": "t".repeat(letters)}).to_string())
        };
        let set = |letters: usize, dry: bool| match store.set(&key, &of(letters), dry) {
            Ok(_) => String::new(),
            Err(error) => error.message,
        };
        let held = || (backend.read(&id)).unwrap_or_else(|error| panic!("{}", error.message));
        assert_eq!(set(1, false), "");
        // Only the macOS Keychain has no limit that ob knows of.
        let limit = backend.record_limit().unwrap_or(20_000) as usize;
        let room = limit + 1 - held().unwrap().len();
        assert_eq!((set(room, true), set(room, false)), Default::default());
        let full = held().unwrap();
        assert_eq!(full.len(), limit);
        assert!(
            String::from_utf8(full.clone())
                .unwrap()
                .contains(&"t".repeat(room))
        );
        if backend.record_limit().is_some() {
            let says = format!("holds at most {limit} in one");
            for dry in [true, false] {
                assert!(set(room + 1, dry).contains(&says));
                assert!(held().unwrap() == full);
            }
            assert!(store.remove(&document, "s").ok().unwrap());
            assert!(set(room + 1, false).contains(&says));
            assert!(!store.dir.join(&id).exists());
        }
    }
    fn store(root: &Path) -> Store {
        Store {
            dir: root.join("contexts"),
            profile: None,
            seen: None,
            forced_files: true,
        }
    }
    fn value(text: &str) -> JsonValue {
        JsonValue::parse(text).unwrap()
    }
    fn context(text: &str) -> Context {
        Context::try_from(value(text)).unwrap()
    }

    #[test]
    fn refresh_reads_one_record_for_the_two_source_entries() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let file = root.path().join("a.obi.json");
        let path = file.to_str().unwrap();
        let source = |data: &str| {
            Document::parse(format!(
                r#"{{"openbindings":"0.2.0","operations":{{}},"sources":{{"s":{{"kind":"test@1","data":{data}}}}}}}"#
            ))
            .unwrap()
            .validate()
            .unwrap()
            .conformant()
            .unwrap()
            .source("s")
            .unwrap()
        };
        let prior = source(r#"{"a":1,"b":2}"#);
        let respelled = source(r#"{"b":2,"a":1.0}"#);
        let later = source(r#"{"a":3,"b":2}"#);
        let matches = |before, after| {
            let (before, after) = store.lookup_for_refresh(path, before, after).unwrap();
            (before.is_some(), after.is_some())
        };
        assert_eq!(matches(Some(&prior), &respelled), (false, false));
        let key = Key::from_source(path, &prior).ok().unwrap();
        store
            .set(&key, &context(r#"{"token":"t"}"#), false)
            .ok()
            .unwrap();
        assert_eq!(matches(Some(&prior), &respelled), (true, true));
        assert_eq!(matches(Some(&prior), &later), (true, false));
        assert_eq!(matches(Some(&later), &prior), (false, true));
        assert_eq!(matches(None, &prior), (true, true));
        assert_eq!(matches(Some(&later), &later), (false, false));
    }

    /// A record names the entry it was stored for by a digest, never by its
    /// data, so a description a source embeds stays out of the system's
    /// credential store, which is for small records.
    #[test]
    fn a_record_names_its_entry_by_a_digest_not_by_its_data() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let embedded = format!(
            r#"{{"document":{{"info":{{"title":"marker {}"}}}}}}"#,
            "x".repeat(100_000)
        );
        let data = value(&embedded);
        let key = Key::new("/a.obi.json", "s", "k", Some(data.view()))
            .ok()
            .unwrap();
        store
            .set(&key, &context(r#"{"token":"t"}"#), false)
            .ok()
            .unwrap();
        let record = fs::read(store.dir.join(record_id(&key.document, &key.source))).unwrap();
        assert!(record.len() < 512, "a record of {} bytes", record.len());
        assert!(!String::from_utf8_lossy(&record).contains("marker"));
        // The same entry, spelled otherwise, finds it.
        let respelled = value(&embedded.replace("marker", "\\u006darker"));
        let again = Key::new("/a.obi.json", "s", "k", Some(respelled.view()))
            .ok()
            .unwrap();
        assert!(matches!(
            store.lookup(&again).ok().unwrap(),
            Lookup::Found(_)
        ));
    }

    #[test]
    fn store_question_uses_the_size_of_the_whole_merged_record() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let key = Key::new("https://document.example/doc", "api", "k", None)
            .ok()
            .unwrap();
        let path = store.dir.join(record_id(&key.document, &key.source));
        let access = context(r#"{"access":"fixture-access"}"#);
        let choice = context(r#"{"choice":"other"}"#);
        let acquired_renewals =
            AcquiredRenewals::from([("/access".into(), Some(Renewal::fixture()))]);
        store
            .set_choice(&key, "other", &choice, false)
            .ok()
            .unwrap();
        let before = fs::read(&path).unwrap();
        store
            .merge(&key, None, &access, &[], None, &acquired_renewals)
            .ok()
            .unwrap();
        let size = fs::metadata(&path).unwrap().len();
        fs::write(&path, &before).unwrap();

        for (limit, expected) in [(size, true), (size - 1, false)] {
            let mut offered = acquired_renewals.clone();
            let room = store.room_within(Some(limit), &key, &access, &[], None, &mut offered);
            match room.ok().unwrap() {
                Renewable::Yes => assert!(expected),
                Renewable::Not(warning) => {
                    assert!(!expected);
                    let says = format!("would take {size} bytes");
                    assert!(warning.message().contains(&says), "{}", warning.message());
                }
                Renewable::No => panic!(),
            }
            assert!(fs::read(&path).unwrap() == before);
            assert_eq!(offered["/access"].is_some(), expected);
            if !expected {
                store
                    .merge(&key, None, &access, &[], None, &offered)
                    .ok()
                    .unwrap();
                let Lookup::Found(found) = store.lookup(&key).ok().unwrap() else {
                    panic!()
                };
                assert!(found.renewal_places.is_empty());
                assert!(
                    found
                        .context
                        .value()
                        .value()
                        .semantic_eq(access.value().value())
                        == Some(true)
                );
                assert!(found.choices.contains_key("other"));
                assert!(fs::metadata(&path).unwrap().len() <= limit);
            }
        }
    }

    /// An observed sign-in can be replaced in place. Even if the issuer
    /// repeats its access value, the old grant's predecessor no longer
    /// authorizes a retry. An answer from a call that never read this
    /// sign-in cannot replace it.
    #[test]
    fn an_observed_new_grant_for_the_same_access_clears_the_previous_renewal() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let key = Key::new("https://document.example/doc", "api", "k", None)
            .ok()
            .unwrap();
        let access = context(r#"{"access":"fixture-access"}"#);
        store.set(&key, &access, false).ok().unwrap();
        let path = store.dir.join(record_id(&key.document, &key.source));
        {
            let _lock = store.lock(true).ok().unwrap();
            store
                .set_locked(&key, &access, None, |record| {
                    record
                        .renewed_from
                        .insert("/access".into(), credential_digest("earlier"));
                })
                .ok()
                .unwrap();
        }
        let before = fs::read(&path).unwrap();
        let acquired = AcquiredRenewals::from([("/access".into(), Some(Renewal::fixture()))]);
        let merge = |found| {
            store
                .merge(&key, found, &access, &[], None, &acquired)
                .ok()
                .unwrap()
        };
        assert!(merge(None).is_none());
        assert!(fs::read(&path).unwrap() == before);
        let Lookup::Found(found) = store.lookup(&key).ok().unwrap() else {
            panic!()
        };
        assert!(merge(Some(&found)).unwrap().changed);
        let (after, _) = store
            .read_for(&key.document, &key.source)
            .ok()
            .flatten()
            .unwrap();
        assert!(after.renewed_from.is_empty());
        assert!(after.renewals["/access"] == Renewal::fixture());
    }

    #[tokio::test]
    async fn expiry_before_a_renewal_claim_preserves_the_original_record() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let key = Key::new("https://document.example/doc", "api", "k", None)
            .ok()
            .unwrap();
        let sent = context(r#"{"access":"first"}"#);
        let acquired = AcquiredRenewals::from([("/access".into(), Some(Renewal::fixture()))]);
        store
            .merge(&key, None, &sent, &[], None, &acquired)
            .ok()
            .flatten()
            .unwrap();
        let file = store.dir.join(record_id(&key.document, &key.source));
        let before = fs::read(&file).unwrap();
        invoke::poll_expired(store.renew(
            &key,
            &["/access".into()],
            &sent,
            &sent,
            &Warnings::default(),
            async |_, _| None,
        ))
        .await;
        assert!(fs::read(file).unwrap() == before);
    }

    /// A failed publication restores only the entry being removed.
    #[test]
    fn only_a_matching_removal_takes_the_record_and_failure_restores_it() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let key = |kind: &str| {
            let key = Key::new("https://a.test/doc", "api", kind, None);
            key.ok().unwrap()
        };
        let (first, later) = (key("first"), key("later"));
        let set = store.set(&first, &context(r#"{"a":"1"}"#), false);
        set.ok().unwrap();
        let there = || matches!(store.lookup_locked(&first), Ok(Lookup::Found(_)));
        // The entry alone takes only its own record along.
        let published = store.publish(&[(later.clone(), Next::Removed)], || Ok(()));
        assert!(published.is_ok() && there());
        let changes = [(first.clone(), Next::Removed)];
        let failed = store.publish(&changes, || {
            assert!(!there());
            Err(io::Error::other("fixture publication failure").into())
        });
        assert!(failed.is_err() && there());
        assert!(store.publish(&changes, || Ok(())).is_ok() && !there());
        // There is nothing to delete now, and that is no failure.
        assert!(store.publish(&changes, || Ok(())).is_ok());
    }

    /// The record of a file is for a later version of the source as far as the
    /// rule allows it, and is as it was for the one before. Its renewal token goes
    /// to no other place to sign in.
    #[tokio::test]
    async fn a_record_is_checked_against_the_source_as_a_file_has_it_now() {
        const LOGIN: &str = "/credentials/https:~1~1a.test/login";
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let path = root.path().join("a.obi.json");
        let doc = path.to_str().unwrap();
        // The key of the source, once the file has it.
        let saved = |title: &str, sign_in: &str| {
            let flow = serde_json::json!({"tokenUrl": sign_in, "scopes": {}});
            let data = serde_json::json!({"document": {
                "openapi": "3.1.0",
                "info": {"title": title, "version": "1"},
                "servers": [{"url": "https://a.test"}],
                "security": [{"login": []}],
                "components": {"securitySchemes": {"login": {
                    "type": "oauth2", "flows": {"clientCredentials": flow}}}},
                "paths": {"/a": {"get": {"responses": {"200": {"description": "ok"}}}}}
            }});
            let source = serde_json::json!({"kind": openbindings_openapi::KIND_31, "data": data});
            let whole = serde_json::json!({
                "openbindings": "0.2.0", "operations": {}, "sources": {"api": source}});
            fs::write(&path, whole.to_string()).unwrap();
            let data = value(&data.to_string());
            Key::new(doc, "api", openbindings_openapi::KIND_31, Some(data.view()))
                .ok()
                .unwrap()
        };
        let first = saved("a", "https://login.test/t");
        let given = context(r#"{"credentials":{"https://a.test":{"login":"s-1"}}}"#);
        let acquired = AcquiredRenewals::from([(LOGIN.into(), Some(Renewal::fixture()))]);
        let merged = store.merge(&first, None, &given, &[], None, &acquired);
        merged.ok().flatten().unwrap();
        let file = store.dir.join(record_id(&first.document, "api"));
        let before = fs::read(&file).unwrap();

        let titled = saved("b", "https://login.test/t");
        let Ok(Lookup::Found(found)) = store.lookup(&titled) else {
            panic!("a title keeps it back");
        };
        assert_eq!(
            (&*found.renewal_places, &*found.left),
            (&[LOGIN.into()][..], &[][..])
        );

        let moved = saved("a", "https://other.test/t");
        let Ok(Lookup::OtherEntry(left)) = store.lookup(&moved) else {
            panic!("it goes to another provider");
        };
        let why = "people sign in for it at another place now";
        assert_eq!(left, [(None, why.to_owned())]);
        let none = store
            .renew(
                &moved,
                &[LOGIN.into()],
                &given,
                &given,
                &Warnings::default(),
                async |_, _| panic!("it was renewed"),
            )
            .await;
        assert!(none.ok().unwrap().is_none());
        // Nothing was written, so the version before has all it had.
        assert!(fs::read(&file).unwrap() == before);
        let back = saved("a", "https://login.test/t");
        assert!(matches!(store.lookup(&back), Ok(Lookup::Found(_))));
    }

    /// Only what the rule names goes on, and an operation's choice can have
    /// another key.
    #[test]
    fn a_record_goes_on_in_part() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let key = |kind: &str| {
            Key::new("https://a.test/doc", "api", kind, None)
                .ok()
                .unwrap()
        };
        let (was, is) = (key("was"), key("is"));
        let whole = r#"{"a":{"x":"1","y":"2"},"b":"3","c":["d"]}"#;
        let renewal = |at: &str| (at.to_owned(), Some(Renewal::fixture()));
        let acquired = AcquiredRenewals::from([renewal("/a/x"), renewal("/a/y"), renewal("/b")]);
        let merged = store.merge(&was, None, &context(whole), &[], None, &acquired);
        merged.ok().flatten().unwrap();
        for (operation, choice) in [("list", r#"{"c":["l"]}"#), ("gone", r#"{"c":["g"]}"#)] {
            let set = store.set_choice(&was, operation, &context(choice), false);
            set.ok().unwrap();
        }
        let keep = |renewals| {
            move |_: &Found| {
                Some(Keep {
                    places: vec!["/a/y".into(), "/c".into()],
                    choices: BTreeMap::from([("list".into(), "items".into())]),
                    renewals,
                })
            }
        };
        let publish = |from: &Key, renewals| {
            let changes = [(
                is.clone(),
                Next::Checked(from.clone(), Box::new(keep(renewals))),
            )];
            store.publish(&changes, || Ok(())).ok().unwrap();
            let read = store.read_for("https://a.test/doc", "api");
            read.ok().flatten().unwrap().0
        };
        // Nothing goes on where the rule says so, and what was there stays.
        let changes = [(is.clone(), Next::Checked(was.clone(), Box::new(|_| None)))];
        store.publish(&changes, || Ok(())).ok().unwrap();
        let read = store.read_for("https://a.test/doc", "api");
        let record = read.ok().flatten().unwrap().0;
        assert!(was.matches(&record) && record.renewals.len() == 3);

        let record = publish(&was, true);
        assert_eq!(record.context, r#"{"a":{"y":"2"},"c":["d"]}"#);
        let choices: Vec<_> = record.choices.iter().collect();
        assert_eq!(
            choices,
            [(&"items".to_owned(), &r#"{"c":["l"]}"#.to_owned())]
        );
        assert_eq!(record.renewals.keys().collect::<Vec<_>>(), ["/a/y"]);
        assert!(publish(&is, false).renewals.is_empty());
    }

    /// What is stored for a source is there for its next version before that
    /// is saved, with its renewal, and is for the earlier one again if it is
    /// not saved.
    #[test]
    fn a_moved_record_keeps_its_renewal_and_goes_before_the_document() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let key = |kind: &str| {
            Key::new("https://a.test/doc", "api", kind, None)
                .ok()
                .unwrap()
        };
        let (was, is) = (key("was"), key("is"));
        let renewal = Renewal::fixture();
        let acquired = AcquiredRenewals::from([("/access".into(), Some(renewal.clone()))]);
        let first = context(r#"{"access":"first"}"#);
        let merged = store.merge(&was, None, &first, &[], None, &acquired);
        merged.ok().flatten().unwrap();
        let all = |_: &Found| {
            Some(Keep {
                places: vec!["/access".into()],
                renewals: true,
                ..Keep::default()
            })
        };
        let changes = [(is.clone(), Next::Checked(was.clone(), Box::new(all)))];
        let file = store.dir.join(record_id(&was.document, &was.source));
        let before = fs::read(&file).unwrap();
        let moved = || {
            let (record, _) = store.read_for("https://a.test/doc", "api").ok()??;
            assert!(is.matches(&record) && !was.matches(&record));
            assert!(record.renewals.get("/access") == Some(&renewal));
            Some(())
        };
        let failed = store.publish(&changes, || {
            moved().unwrap();
            Err(io::Error::other("fixture publication failure").into())
        });
        assert!(failed.is_err());
        assert!(fs::read(&file).unwrap() == before);
        assert!(store.publish(&changes, || Ok(())).is_ok());
        moved().unwrap();
        // Nothing is stored for the version it came from any more.
        let after = fs::read(&file).unwrap();
        assert!(store.publish(&changes, || Ok(())).is_ok());
        assert!(fs::read(&file).unwrap() == after);
    }

    /// A document that cannot be written leaves the sign-in that was there, with what
    /// that was given for. Each new one is another act, also with a value that was
    /// there before.
    #[test]
    fn a_failed_publication_keeps_the_note_of_the_sign_in_that_stays() {
        let root = tempfile::tempdir().unwrap();
        let text = r#"{"openbindings":"0.2.0","operations":{"op":{}},"sources":{"s":{"kind":"k"}},
            "bindings":{"b":{"operation":"op","source":"s","data":1}}}"#;
        let path = root.path().join("doc.obi.json");
        fs::write(&path, text).unwrap();
        let store = store(root.path()).seen(value(text).view());
        let key = Key::new(path.to_str().unwrap(), "s", "k", None);
        let key = key.ok().unwrap();
        let (first, second) = (context(r#"{"token":"a"}"#), context(r#"{"token":"b"}"#));
        store.set(&key, &first, false).ok().unwrap();
        let given = || match store.lookup(&key).ok().unwrap() {
            Lookup::Found(found) => found.given.unwrap(),
            _ => panic!(),
        };
        let note = store.notes().dir.join(record_id(&key.document, "s"));
        let (act, before) = (given(), fs::read(&note).unwrap());
        assert!(store.covered(&key, Some(&act)).is_some());

        let changes = [(key.clone(), Next::Acquired(second.clone()))];
        let failed = store.publish(&changes, || {
            assert!(fs::read(&note).unwrap() != before);
            Err(io::Error::other("fixture publication failure").into())
        });
        assert!(failed.is_err());
        assert!(given() == act && fs::read(&note).unwrap() == before);

        store.set(&key, &first, false).ok().unwrap();
        assert_eq!(given(), act, "nothing is given that was not there");
        for next in [&second, &first] {
            store.set(&key, next, false).ok().unwrap();
            assert!(store.covered(&key, Some(&act)).is_none());
            assert!(store.covered(&key, Some(&given())).is_some());
        }
        assert!(store.remove(&key.document, "s").ok().unwrap());
        assert!(!note.exists());
    }

    #[test]
    fn a_renewal_is_restored_on_failed_publication_and_removed_with_the_source() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let key = Key::new("https://document.example/doc", "api", "k", None)
            .ok()
            .unwrap();
        let renewal = Renewal::fixture();
        let acquired_renewals = AcquiredRenewals::from([("/access".into(), Some(renewal))]);
        store
            .merge(
                &key,
                None,
                &context(r#"{"access":"first"}"#),
                &[],
                None,
                &acquired_renewals,
            )
            .ok()
            .flatten()
            .unwrap();

        let file = store.dir.join(record_id(&key.document, &key.source));
        let before = fs::read(&file).unwrap();
        let changes = [(key, Next::Removed)];
        let failed = store.publish(&changes, || {
            assert!(!file.exists());
            Err(io::Error::other("fixture publication failure").into())
        });
        assert!(failed.is_err());
        assert!(fs::read(&file).unwrap() == before);
        assert!(store.publish(&changes, || Ok(())).ok().unwrap());
        assert!(!file.exists());

        store
            .persist(
                &record_id(&changes[0].0.document, &changes[0].0.source),
                &before,
            )
            .ok()
            .unwrap();
        let failure = store
            .publish(&changes, || {
                fs::create_dir(&file).unwrap();
                Err(io::Error::other("fixture publication failure").into())
            })
            .err()
            .unwrap();
        assert!(
            failure
                .message
                .contains("could not be restored for https://document.example/doc api"),
            "{}",
            failure.message
        );
        assert!(
            failure.message.contains("ob context list")
                && failure.message.contains("ob context set")
        );
    }

    /// A newer ob's record may hold what this one does not know, or lack what
    /// it needs, and may be kept in a store it does not know. No write but an
    /// explicit removal changes it, whatever command asks.
    #[tokio::test]
    async fn no_write_changes_a_record_a_newer_ob_wrote() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let entry = |data: &str| {
            let data = value(data);
            Key::new("https://document.example/doc", "s", "k", Some(data.view()))
                .ok()
                .unwrap()
        };
        let (key, later) = (entry("1"), entry("2"));
        let other = Key::new("https://document.example/copy", "s", "k", None)
            .ok()
            .unwrap();
        let elsewhere = Key {
            document: other.document.clone(),
            ..key.clone()
        };
        let held = context(r#"{"access":"first"}"#);
        let given = context(r#"{"access":"second"}"#);
        let acquired = AcquiredRenewals::from([("/access".into(), Some(Renewal::fixture()))]);
        store
            .merge(&key, None, &held, &[], Some(("op", &held)), &acquired)
            .ok()
            .flatten()
            .unwrap();
        let file = store.dir.join(record_id(&key.document, &key.source));
        let mut newer: serde_json::Value =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        newer["version"] = 2.into();
        newer["owner"] = "added later".into();
        let lacking = r#"{"version":2,"document":"https://document.example/doc","source":"s"}"#;
        for bytes in [
            newer.to_string(),
            lacking.into(),
            r#"{"version":"later"}"#.into(),
            "ob:another-store:1\n".into(),
        ] {
            let mut checked = 0;
            let mut left = |what: &str, message: Option<String>| {
                checked += 1;
                let message = message.unwrap_or_else(|| panic!("{what} was done over {bytes}"));
                let cause = if bytes.starts_with("ob:") {
                    "marks a record in a credential store this ob does not know"
                } else {
                    "was written by a newer ob"
                };
                assert!(message.contains(cause), "{what}: {message}");
                assert!(fs::read_to_string(&file).unwrap() == bytes, "{what}");
            };
            fs::write(&file, &bytes).unwrap();
            let none = AcquiredRenewals::new();
            let set = |dry| store.set(&key, &given, dry).err().map(|e| e.message);
            left("set", set(false));
            left("set --dry-run", set(true));
            let choice = store.set_choice(&key, "op", &given, false);
            left("set --operation", choice.err().map(|e| e.message));
            let choice = store.remove_choice(&key.document, "s", "op");
            left("remove --operation", choice.err().map(|e| e.message));
            let merged = store.merge(&key, None, &given, &[], None, &none);
            left("a stored answer", merged.err().map(|e| e.message));
            let renewed = store
                .renew(
                    &key,
                    &["/access".into()],
                    &held,
                    &held,
                    &Warnings::default(),
                    async |_, _| None,
                )
                .await;
            left("a renewal", renewed.err().map(|e| e.message));
            for (next, what) in [
                (
                    Next::Checked(key.clone(), Box::new(|_| Some(Keep::default()))),
                    "a kept source",
                ),
                (Next::Acquired(given.clone()), "a replaced source"),
                (Next::Removed, "a removed source"),
            ] {
                let published = store.publish(&[(later.clone(), next)], || panic!("{what}"));
                left(what, published.err().map(|e| e.message));
            }
            store.set(&elsewhere, &given, false).ok().unwrap();
            let moved = store.relocate(&elsewhere, &key);
            left("a move onto it", moved.err().map(|e| e.message));
            store.remove(&elsewhere.document, "s").ok().unwrap();
            let moved = store.relocate(&key, &elsewhere);
            left("a move of it", moved.err().map(|e| e.message));
            assert_eq!(checked, 11);
        }
    }

    /// A newer ob's record whose file other users can read, as one a backup
    /// restored may be, is not replaced either: closing the file is all it
    /// needs. Removing it by name still does.
    #[cfg(unix)]
    #[test]
    fn a_newer_record_open_to_others_is_not_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let key = Key::new("https://document.example/doc", "s", "k", None)
            .ok()
            .unwrap();
        let given = context(r#"{"access":"second"}"#);
        store.set(&key, &given, false).ok().unwrap();
        let file = store.dir.join(record_id(&key.document, &key.source));
        let mut newer: serde_json::Value =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        newer["version"] = 2.into();
        for bytes in [newer.to_string(), "ob:another-store:1\n".into()] {
            fs::write(&file, &bytes).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
            let none = AcquiredRenewals::new();
            for refused in [
                store.set(&key, &given, true).err(),
                store.set(&key, &given, false).err(),
                store.set_choice(&key, "op", &given, false).err(),
                store.merge(&key, None, &given, &[], None, &none).err(),
            ] {
                let error = refused.unwrap_or_else(|| panic!("replaced {bytes}"));
                assert!(
                    error.message.contains("is open to other users"),
                    "{}",
                    error.message
                );
                assert_eq!(
                    error.hints,
                    [format!(
                        "chmod 600 {}",
                        text::shell(&file.to_string_lossy())
                    )]
                );
                assert_eq!(fs::read_to_string(&file).unwrap(), bytes);
            }
        }
        // Its secret is in a store this ob cannot empty.
        assert!(store.remove(&key.document, "s").is_err());
        fs::write(&file, newer.to_string()).unwrap();
        assert!(store.remove(&key.document, "s").ok().unwrap());
        assert!(!file.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_parent_after_a_link_never_selects_the_other_files_sign_in() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path();
        let store = store(base);
        fs::create_dir_all(base.join("home")).unwrap();
        fs::create_dir_all(base.join("other/deep")).unwrap();
        std::os::unix::fs::symlink(base.join("other/deep"), base.join("home/link")).unwrap();
        for folder in ["home", "other"] {
            fs::write(base.join(folder).join("orders.json"), "{}").unwrap();
        }
        let key = |name: &str| {
            Key::new(base.join(name).to_str().unwrap(), "s", "kind", None)
                .ok()
                .unwrap()
        };
        let direct = key("home/orders.json");
        let linked = key("home/link/../orders.json");
        assert_ne!(linked.document, direct.document);
        assert_ne!(linked.document, key("other/orders.json").document);
        assert_eq!(
            direct.document,
            key("other/deep/../../home/orders.json").document
        );
        store
            .set(&direct, &context(r#"{"test":"home"}"#), false)
            .ok()
            .unwrap();
        assert!(matches!(store.lookup(&linked), Ok(Lookup::Absent)));
        store
            .set(&linked, &context(r#"{"test":"other"}"#), false)
            .ok()
            .unwrap();
        assert!(store.remove(&linked.document, "s").ok().unwrap());
        assert!(matches!(store.lookup(&direct), Ok(Lookup::Found(_))));
    }

    #[test]
    fn preview_credentials_are_neither_files_nor_candidates_for_a_move() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let id = "interface:id:previous";
        let old = Key::at(id.into(), "api", "kind", None);
        let path = root.path().join(id);
        #[cfg(unix)]
        fs::write(&path, "{}").unwrap();
        let file = Key::new(path.to_str().unwrap(), "api", "kind", None)
            .ok()
            .unwrap();
        let save = |key| {
            store
                .set(key, &context(r#"{"test":"fixture"}"#), false)
                .ok()
                .unwrap()
        };
        save(&old);
        let stored = store.dir.join(record_id(id, "api"));
        let original = fs::read(&stored).unwrap();
        let visible = || {
            let (keys, errors) = store.list(None, |key, _, _, _| key.document).ok().unwrap();
            assert!(errors.is_empty());
            keys
        };
        assert!(visible().is_empty());
        assert!(matches!(store.lookup(&file), Ok(Lookup::Absent)));
        assert!(store.elsewhere(&file).ok().unwrap().is_empty());
        save(&file);
        assert_eq!(visible().as_slice(), std::slice::from_ref(&file.document));
        assert!(store.remove(&file.document, "api").ok().unwrap());
        assert!(visible().is_empty());
        assert_eq!(fs::read(&stored).unwrap(), original);
    }

    /// A record in the form ob wrote before records named their entry by a
    /// digest holds the entry's kind and data themselves. It matches no
    /// entry: no call uses it, a listing finds it stale, and storing context
    /// for the source replaces it.
    #[test]
    fn a_record_in_the_earlier_form_matches_no_entry() {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let data = value(r#"{"origin":"https://api.example.com"}"#);
        let document = root.path().join("a.obi.json");
        let path = document.to_str().unwrap();
        fs::write(
            path,
            format!(
                r#"{{"openbindings":"0.2.0","sources":{{"s":{{"kind":"k","data":{data}}}}}}}"#,
                data = data.text()
            ),
        )
        .unwrap();
        let key = Key::new(path, "s", "k", Some(data.view())).ok().unwrap();
        let read = |data| store.get(path, "s", "k", data).ok().unwrap();
        assert!(read(Some(data.view())).is_none());
        drop(store.lock(true).ok().unwrap());
        let earlier = serde_json::json!({
            "document": key.document,
            "source": "s",
            "kind": "k",
            "data": data.view().text(),
            "context": r#"{"token":"t"}"#,
        });
        let id = record_id(&key.document, &key.source);
        store
            .persist(&id, earlier.to_string().as_bytes())
            .ok()
            .unwrap();
        assert!(matches!(
            store.lookup(&key).ok().unwrap(),
            Lookup::OtherEntry(_)
        ));
        assert!(read(Some(data.view())).is_none());
        let (listed, unlisted) = store
            .list(None, |k, _, _, _| k.same_entry(&key))
            .ok()
            .unwrap();
        assert_eq!((listed, unlisted.len()), (vec![false], 0));
        let stored = store
            .merge(
                &key,
                None,
                &context(r#"{"token":"u"}"#),
                &[],
                None,
                &AcquiredRenewals::new(),
            )
            .ok()
            .flatten()
            .unwrap();
        assert!(stored.changed && stored.earlier);
        assert!(stored.kept.is_empty());
        assert!(matches!(store.lookup(&key).ok().unwrap(), Lookup::Found(_)));

        let next = r#"{"openbindings":"0.2.0","sources":{"s":{"kind":"k","data":null}}}"#;
        fs::write(path, next).unwrap();
        let new_key = Key::new(path, "s", "k", Some(value("null").view()))
            .ok()
            .unwrap();
        store
            .merge(
                &new_key,
                None,
                &context(r#"{"token":"new"}"#),
                &[],
                None,
                &AcquiredRenewals::new(),
            )
            .ok()
            .flatten()
            .unwrap();
        assert!(
            store
                .merge(
                    &key,
                    None,
                    &context(r#"{"token":"late"}"#),
                    &[],
                    None,
                    &AcquiredRenewals::new()
                )
                .ok()
                .unwrap()
                .is_none()
        );
        assert!(read(Some(data.view())).is_none());
        let null = value("null");
        assert_eq!(
            read(Some(null.view())).unwrap().value().value().text(),
            r#"{"token":"new"}"#
        );
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// Where a question says storing keeps a record: the directory of plain
    /// files, or the OS keychain for one already there (choice 77).
    #[test]
    fn a_question_names_where_a_record_is_kept() {
        let root = tempfile::tempdir().unwrap();
        let store = Store {
            dir: root.path().join("contexts"),
            profile: None,
            seen: None,
            forced_files: true,
        };
        let key = Key::new("/a.obi.json", "s", "k", None).ok().unwrap();
        let destination = || store.destination(&key).ok().unwrap();
        assert_eq!(destination(), store.dir.to_string_lossy());
        assert!(!store.dir.exists());
        drop(store.lock(true).ok().unwrap());
        let native = Store {
            dir: store.dir.clone(),
            profile: None,
            seen: None,
            forced_files: false,
        };
        let id = record_id(&key.document, &key.source);
        let marker = Backend::Keychain.marker().unwrap();
        native.persist(&id, marker).ok().unwrap();
        assert_eq!(native.destination(&key).ok().unwrap(), "the OS keychain");
        fs::write(native.dir.join(&id), "{}").unwrap();
        assert_eq!(
            native.destination(&key).ok().unwrap(),
            store.dir.to_string_lossy()
        );
    }
}

#[cfg(all(test, unix))]
#[test]
fn non_unicode_document_keys_request_a_utf8_path() {
    use std::os::unix::ffi::OsStringExt;
    let path = PathBuf::from(std::ffi::OsString::from_vec(vec![b'/', 255]));
    let error = unicode_document_path(path).expect_err("unrepresentable path");
    assert!(
        error
            .message
            .contains("absolute document path is not UTF-8")
    );
    assert!(
        error
            .hints
            .iter()
            .any(|hint| hint.contains("move the document to a UTF-8 path"))
    );
}

#[cfg(test)]
#[test]
fn a_foreign_owner_names_the_path_and_a_private_directory() {
    let error = privacy_error(Exposure::Owner, Path::new("private-store"), true);
    assert_eq!(error.message, "private-store belongs to another user");
}

#[cfg(test)]
#[test]
fn oversized_context_identifies_the_record_and_what_to_remove() {
    let record: Record = serde_json::from_str(
        r#"{"source":"src","document":"https://fixture.example/doc?secret=omit","context":"{}"}"#,
    )
    .unwrap();
    let size = record.bytes().ok().unwrap().len();
    let limit = Backend::Files.record_limit();
    assert!(check_record_size(&record, size, limit, Backend::Files).is_ok());
    let error = over_limit(&record, size, 7, Backend::Files);
    assert!(error.message.contains(&format!(
        "the context for https://fixture.example/doc src is not stored: with it the record would take {size} bytes, and the context store holds at most 7 in one"
    )));
    assert!(!error.message.contains("secret"));
    assert!(
        error
            .hints
            .iter()
            .any(|hint| hint.contains("remove unused members or per-operation choices"))
    );
}
