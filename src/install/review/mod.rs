//! What another version of a document would change for the person who calls it,
//! before anything is saved. It compares values alone: `facts` says what ob and
//! each kind can tell of a version, and `words` tells the answer.
mod differences;
mod facts;
mod words;
pub(crate) use words::{Lines, binding_told};

use crate::{
    install::interfaces,
    kinds::{Destination, Held, Reach, Then},
    service::carry::{Credential, Fate, Passage, Scopes, Side, Stored, same, scopes},
};
use openbindings::{ConformantDocument, JsonRef, JsonValue, Source};
use std::collections::{BTreeMap, BTreeSet};

/// One version of an interface, as this runtime sees it.
pub(crate) struct Version {
    pub document: ConformantDocument,
    pub groups: Vec<Command>,
    pub single: Vec<Command>,
    /// Why the runtime cannot call an operation, by its key.
    pub unavailable: BTreeMap<String, String>,
    /// What the kind can tell of each source that a binding uses.
    pub reach: BTreeMap<String, Reach>,
    /// The binding that a call of each operation uses. None is there where the
    /// runtime has a choice of several, or has none that it can call.
    pub used: BTreeMap<String, String>,
}
/// A name that a person calls, and the key of the operation it leads to. The
/// runtime derives those of a group from the document, and a single one is the
/// person's own choice of an operation.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Command {
    pub name: String,
    pub operation: String,
}
/// A review, and the words that tell it.
pub(crate) struct Shown {
    pub lines: Vec<Lines>,
}
/// Compares two versions of the document that the context store knows by `key`.
/// The rest is as for [words::lines].
pub(crate) fn shown(
    (before, after): (&Version, &Version),
    key: &str,
    shows: &str,
    of_document: Vec<String>,
    kind_data: Option<String>,
) -> Shown {
    let documents = (&before.document, &after.document);
    let mut review = review(
        before,
        after,
        |source| facts::stored(key, source),
        |source| facts::left(key, source),
        |source, uses, left| facts::not_offered(key, documents, source, uses, left),
    );
    for sign_in in &mut review.sign_ins {
        sign_in.is_of_file = true;
    }
    let lines = words::lines(&review, (before, after), shows, of_document, kind_data);
    Shown { lines }
}
/// The same for a document in the file `path`, which nobody has given commands.
pub(crate) fn of_file(
    path: &str,
    (before, after): (&ConformantDocument, &ConformantDocument),
    shows: &str,
    of_document: Vec<String>,
) -> Vec<String> {
    let supported = interfaces::operations::Supported::new(path.to_owned());
    let version = |document| facts::version(&supported, document, |_| (vec![], vec![]));
    let versions = (&version(before), &version(after));
    let shown = shown(versions, path, shows, of_document, None);
    shown.lines.iter().flat_map(Lines::shown).collect()
}
#[derive(Debug, Default)]
pub(crate) struct Review {
    /// Names that lead to another operation than before.
    pub moved: Vec<Moved>,
    /// Aliases that lead to nothing, each with the operation that it was of.
    pub nameless: Vec<(String, String)>,
    /// The keys now of operations that have lost an alias, also to another one.
    pub fewer: BTreeSet<String>,
    /// Operations that stay, and are reached in another way.
    pub changed: Vec<Changed>,
    pub destinations: Vec<Destinations>,
    pub sign_ins: Vec<SignIn>,
    /// How what is stored for each source of the earlier version goes on.
    pub passages: BTreeMap<String, Passage>,
    /// The sources that start with nothing, by their keys: those that are gone,
    /// new or of another kind. What is left there from any version goes too.
    #[cfg(test)]
    pub empty: Vec<String>,
    /// The person's own commands for one operation, whose key is another now.
    pub followed: Vec<Followed>,
    /// The person's own commands for an operation that is gone.
    pub without: Vec<Command>,
    /// Operations that are new or gone, each with the names it has.
    pub added: Vec<Named>,
    pub gone: Vec<Named>,
    /// Those that could be called before come first.
    pub unavailable: Vec<Unavailable>,
    /// Operations that stay and are described in another way.
    pub described: Vec<Named>,
    /// Other parts of the document that differ, by their member names.
    pub parts: Vec<String>,
    /// What differs in its sources and bindings and is of no call.
    pub aside: Vec<Aside>,
}
/// A source or a binding, or one member of it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Aside {
    pub of: &'static str,
    pub key: String,
    pub member: Option<String>,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Named {
    pub operation: String,
    pub commands: Vec<String>,
    /// Set where its calls can use a sign-in that goes on, to what a person
    /// chose for them, in the kind's words.
    pub signs_in: Option<Vec<String>>,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Moved {
    pub was: String,
    pub is: Named,
}
#[derive(Debug)]
pub(crate) struct Changed {
    /// Its key before. Two can be one now, and then each is here.
    pub was: String,
    pub is: Named,
    pub bindings: Vec<Binding>,
    /// The sources that are not what they were, each with the bindings that use
    /// it and are not among those, by their keys before and now.
    pub sources: BTreeMap<String, Vec<Keys>>,
}
/// The key of a binding before, and now.
pub(crate) type Keys = (String, String);
/// A binding, before and now. None where there is no such binding.
#[derive(Debug)]
pub(crate) struct Binding {
    pub key: String,
    /// The key of the one that a call used before, where this is another that
    /// a call uses now.
    pub before: Option<String>,
    pub was: Option<JsonValue>,
    pub is: Option<JsonValue>,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Destinations {
    pub source: String,
    pub new: Vec<Destination>,
    /// Set where the source is new or changed and its kind cannot tell where
    /// its calls go.
    pub untold: bool,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SignIn {
    pub source: String,
    pub fate: Fate,
    /// What is stored. None where the runtime cannot tell whether one is.
    pub stored: Option<Stored>,
    /// Its credentials, each with why it does not go on, if so.
    pub credentials: Vec<Credential>,
    /// Origins that calls go to now and did not before, and for which none of
    /// those that go on is.
    pub asks: BTreeSet<String>,
    /// Whether the kind cannot tell all the origins that calls go to.
    pub open: bool,
    pub chosen: Vec<Chosen>,
    /// Those of its credentials that go on and are now sent in another way.
    pub resent: Vec<Resent>,
    /// Those that go on and whose calls need other scopes.
    pub scopes: Vec<Scopes>,
    /// What a person chose and the later version does not offer.
    pub unoffered: Vec<Unoffered>,
    /// Set where no call of the source uses the sign-in for that reason.
    pub idle: bool,
    /// What is not used stays stored, for the file as it was.
    pub is_of_file: bool,
}
/// One stored choice that calls of these operations do not have any more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unoffered {
    /// The choice, and what there is, in the kind's words.
    pub said: String,
    pub then: Then,
    /// Whether they did something else before, so that this is a change.
    pub before: bool,
    pub calls: Vec<Through>,
}
/// The calls of an operation: all of them, or those through one binding, where
/// a call has a choice of several and they differ.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Through {
    pub operation: String,
    pub binding: Option<String>,
}
/// An operation whose calls use a source now.
pub(crate) struct Use {
    /// Its key before, where a call of it used the source then.
    pub was: Option<String>,
    /// The one that a choice for it is stored with, if one is.
    pub stored: Option<String>,
    pub is: String,
    /// The binding that a call uses, where that is known: before, and now.
    pub through: [Option<String>; 2],
}
/// What a person chose for one operation.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Chosen {
    /// Its key now, or its last one.
    pub operation: String,
    pub held: Held,
    /// Whether it goes on, since calls of the operation still use the source.
    pub goes_on: bool,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Resent {
    pub credential: String,
    /// None where the earlier version did not send it.
    pub was: Option<String>,
    pub is: String,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Followed {
    pub command: String,
    pub was: String,
    pub is: String,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unavailable {
    pub is: Named,
    pub why: String,
    pub before: bool,
}

impl SignIn {
    fn new(
        source: &str,
        (was, is): (&Reach, &Reach),
        passage: &Passage,
        stored: Option<Stored>,
    ) -> Self {
        let credentials = stored
            .as_ref()
            .map(|stored| passage.credentials(stored))
            .unwrap_or_default();
        let going: Vec<_> = credentials.iter().filter(|one| one.not.is_none()).collect();
        let chosen = (stored.iter().flat_map(|stored| &stored.chosen))
            .filter_map(|(operation, held)| {
                let now = match passage.fate {
                    Fate::Again => Some(&**operation),
                    _ => passage.now(operation),
                };
                Some(Chosen {
                    operation: now.unwrap_or(operation).to_owned(),
                    held: held.clone()?,
                    goes_on: now.is_some(),
                })
            })
            .collect();
        let mut sign_in = Self {
            source: source.to_owned(),
            fate: passage.fate,
            asks: BTreeSet::new(),
            open: false,
            chosen,
            resent: vec![],
            scopes: vec![],
            unoffered: vec![],
            idle: false,
            is_of_file: false,
            credentials: vec![],
            stored: None,
        };
        if passage.fate.goes_on() {
            // Where it is not known what is stored, any of them can be.
            let all = (is.credentials.iter()).flat_map(BTreeMap::keys);
            let all: Vec<_> = match &stored {
                Some(_) => going.iter().map(|one| &*one.name).collect(),
                None => all.map(String::as_str).collect(),
            };
            sign_in.scopes = scopes((was, is), all);
        }
        if passage.fate != Fate::Same {
            let elsewhere = (stored.as_ref().and_then(|stored| stored.held.as_ref()))
                .is_some_and(|held| held.server.is_some());
            if !elsewhere {
                (sign_in.asks, sign_in.open) = asks(was, is, &going);
            }
            sign_in.resent = resent(was, is, stored.is_some().then_some(&going));
        }
        sign_in.credentials = credentials;
        sign_in.stored = stored;
        sign_in
    }

    /// Whether what a person chose goes on. Where the kind can tell what is
    /// stored, it does also to a version whose use of a credential it cannot.
    pub fn choices_go_on(&self) -> bool {
        match self.fate {
            Fate::Checked => self.stored.as_ref().is_none_or(Stored::is_known),
            Fate::Untold => self.stored.as_ref().is_some_and(Stored::is_known),
            fate => fate.goes_on(),
        }
    }
    /// Whether the kind knows something of what is stored for the source.
    pub fn is_any(&self) -> bool {
        self.stored.as_ref().is_none_or(Stored::is_any)
    }
    /// Whether a login or a server is chosen, and no credential is left for it.
    pub fn only_chooses(&self) -> bool {
        self.stored.as_ref().is_some_and(Stored::only_chooses)
    }

    /// Whether calls can use what goes on.
    fn is_of_use(&self, is: &Reach) -> bool {
        self.fate.goes_on()
            && self.choices_go_on()
            && (self.fate != Fate::Checked || self.is_any())
            && !self.only_chooses()
            && match self.credentials.is_empty() {
                true => {
                    (self.fate == Fate::Same)
                        || !is.credentials.as_ref().is_some_and(BTreeMap::is_empty)
                }
                false => self.credentials.iter().any(|one| one.not.is_none()),
            }
    }

    /// Whether a call of this operation uses nothing of it, since it stops for
    /// another choice or goes on without a login.
    pub fn sends_none(&self, operation: &str) -> bool {
        let all = |it: &Through| it.binding.is_none() && it.operation == operation;
        (self.unoffered.iter())
            .filter(|one| matches!(one.then, Then::Stops | Then::NoLogin))
            .any(|one| one.calls.iter().any(all))
    }

    /// The same for its calls through one of several bindings that differ.
    pub fn sends_none_through(&self, operation: &str, binding: &str) -> bool {
        let one =
            |it: &Through| it.binding.as_deref() == Some(binding) && it.operation == operation;
        (self.unoffered.iter())
            .filter(|one| matches!(one.then, Then::Stops | Then::NoLogin))
            .any(|not| not.calls.iter().any(one))
    }

    /// Whether calls with this choice stop for a credential, since one that its
    /// login takes stays behind.
    pub fn lacks_one(&self, held: &Held) -> bool {
        let of = |login: &String, goes_on: bool| {
            let mut credentials = self.credentials.iter();
            credentials.any(|one| one.name == *login && one.not.is_none() == goes_on)
        };
        (held.login.iter().flatten()).any(|login| of(login, false) && !of(login, true))
    }
    /// The same for the calls of an operation.
    fn call_lacks_one(&self, operation: &str) -> bool {
        let own = (self.chosen.iter())
            .find(|chosen| chosen.operation == operation && chosen.goes_on)
            .map(|chosen| &chosen.held)
            .filter(|held| held.login.is_some());
        let of_source = self.stored.as_ref().and_then(|stored| stored.held.as_ref());
        (own.or(of_source)).is_some_and(|held| self.lacks_one(held))
    }

    /// What a person chose for the calls of an operation: for itself first, and
    /// then for all of the source.
    fn chosen_for(&self, operation: &str) -> Vec<String> {
        let Some(stored) = &self.stored else {
            return vec![];
        };
        let own = (self.chosen.iter())
            .find(|chosen| chosen.operation == operation && chosen.goes_on)
            .map(|chosen| &chosen.held);
        let taken = own.map_or(&[][..], |own| &own.choices);
        let of_source = stored.held.iter().flat_map(|held| {
            (held.choices.iter().zip(&held.chosen)).filter(|(choice, _)| !taken.contains(choice))
        });
        (own.into_iter().flat_map(|own| &own.chosen))
            .chain(of_source.map(|(_, words)| words))
            .cloned()
            .collect()
    }
}

/// The credentials that go on and that the later version sends in another way.
/// Where it is not known what is stored, those that both versions send.
fn resent(was: &Reach, is: &Reach, going: Option<&Vec<&Credential>>) -> Vec<Resent> {
    let (Some(before), Some(now)) = (&was.credentials, &is.credentials) else {
        return vec![];
    };
    (now.iter())
        .filter(|(name, is)| match (going, before.get(*name)) {
            (Some(going), _) if !going.iter().any(|one| one.name == **name) => false,
            (_, Some(was)) => was.how != is.how,
            (going, None) => going.is_some(),
        })
        .map(|(credential, is)| Resent {
            credential: credential.clone(),
            was: before.get(credential).map(|was| was.how.clone()),
            is: is.how.clone(),
        })
        .collect()
}

/// The origins that calls go to now, did not before, and that none of these
/// credentials is for, and whether there can be more that the kind cannot tell.
fn asks(was: &Reach, is: &Reach, going: &[&Credential]) -> (BTreeSet<String>, bool) {
    let (mut asks, mut open) = (BTreeSet::new(), false);
    let to = |reach: &Reach, name: &str| {
        let sent = reach.credentials.as_ref()?.get(name)?;
        sent.to.clone()
    };
    for one in going {
        match to(is, &one.name) {
            Some(to) => asks.extend(to),
            None => open = true,
        }
    }
    for one in going {
        for origin in to(was, &one.name)
            .into_iter()
            .flatten()
            .chain(one.origin.clone())
        {
            asks.remove(&origin);
        }
    }
    (asks, open)
}

/// Whether two documents say the same, in whatever bytes.
pub(crate) fn same_value(was: &ConformantDocument, is: &ConformantDocument) -> bool {
    same(Some(was.value()), Some(is.value()))
}

/// The names of the members of either value that are not the same in both.
pub(crate) fn differing(was: JsonRef<'_>, is: JsonRef<'_>) -> BTreeSet<String> {
    (was.members().into_iter().flatten())
        .chain(is.members().into_iter().flatten())
        .filter_map(|member| Some(member.name.as_str()?.into_owned()))
        .filter(|name| !same(was.get(name), is.get(name)))
        .collect()
}

impl Version {
    /// The key of the operation that a name of another version identifies in
    /// this one, as its key or as an alias.
    fn identified(&self, name: &str) -> Option<String> {
        Some(
            self.document
                .operation_identified_by(name)?
                .key()
                .to_owned(),
        )
    }
    fn bindings(&self, operation: &str) -> Bindings {
        let bindings = (self.document.operation(operation)).map(|it| it.bindings());
        (bindings.into_iter().flatten())
            .map(|binding| (binding.key().to_owned(), binding))
            .collect()
    }
    /// Whether a call of this operation uses this source.
    fn calls(&self, operation: &str, source: &str) -> bool {
        (self.bindings(operation).values()).any(|binding| binding.source_key() == source)
    }
    /// The operations whose calls use a source, each with its key in the
    /// version before.
    fn uses(&self, source: &str, passage: &Passage, used: &BTreeMap<String, String>) -> Vec<Use> {
        let before = |is: &str| {
            let mut follows = passage.follows.iter();
            let found = follows.find(|(_, now)| now.as_deref() == Some(is));
            found.map(|(was, _)| was.clone())
        };
        (self.document.operations().iter())
            .map(openbindings::Operation::key)
            .filter(|operation| self.calls(operation, source))
            .map(|operation| {
                let was = before(operation);
                Use {
                    stored: match passage.fate {
                        Fate::Again => Some(operation.to_owned()),
                        _ => was.clone(),
                    },
                    through: [
                        was.as_ref().and_then(|was| used.get(was)).cloned(),
                        self.used.get(operation).cloned(),
                    ],
                    was,
                    is: operation.to_owned(),
                }
            })
            .collect()
    }
    fn named(&self, operation: &str, signs_in: &SignsIn<'_>) -> Named {
        let commands: BTreeSet<_> = (self.groups.iter().chain(&self.single))
            .filter(|command| command.operation == operation)
            .map(|command| command.name.clone())
            .collect();
        let bindings = self.bindings(operation);
        let sources: BTreeSet<_> = (bindings.values())
            .map(|binding| binding.source_key().into_owned())
            .collect();
        let of_use: Vec<_> = (sources.iter())
            .filter_map(|source| signs_in.get(&**source))
            .filter(|sign_in| !sign_in.sends_none(operation) && !sign_in.call_lacks_one(operation))
            .collect();
        let chosen: BTreeSet<_> = (of_use.iter())
            .flat_map(|sign_in| sign_in.chosen_for(operation))
            .collect();
        Named {
            operation: operation.to_owned(),
            commands: commands.into_iter().collect(),
            signs_in: (!of_use.is_empty()).then(|| chosen.into_iter().collect()),
        }
    }
}

/// The bindings of one operation, by their keys.
type Bindings = BTreeMap<String, openbindings::Binding>;

/// The sign-ins that go on and are of use, by their sources.
type SignsIn<'a> = BTreeMap<&'a str, &'a SignIn>;

/// How what is stored for a source goes on, and what becomes of the choices for
/// the operations that called it.
fn passage(
    old: &Version,
    new: &Version,
    source: &Source,
    (before, now): (&Reach, &Reach),
) -> Passage {
    let key = source.key();
    let mut follows: BTreeMap<_, _> = (old.document.operations().iter())
        .map(openbindings::Operation::key)
        .filter(|operation| old.calls(operation, key))
        .map(|operation| {
            let is = new.identified(operation);
            (operation.to_owned(), is.filter(|is| new.calls(is, key)))
        })
        .collect();
    // Where two are one now, the one with its key goes on, or else the first.
    let mut taken: BTreeSet<_> = (follows.iter())
        .filter(|(was, is)| is.as_ref() == Some(*was))
        .map(|(was, _)| was.clone())
        .collect();
    for (was, is) in &mut follows {
        if is
            .as_ref()
            .is_some_and(|it| it != was && !taken.insert(it.clone()))
        {
            *is = None;
        }
    }
    let kind = source.kind();
    let was = Side {
        kind: &kind,
        data: source.value().get("data"),
        reach: before,
    };
    let is = new.document.source(key);
    let kind = is.as_ref().map(Source::kind);
    let is = is.as_ref().zip(kind.as_ref()).map(|(is, kind)| Side {
        kind,
        data: is.value().get("data"),
        reach: now,
    });
    Passage::new(was, is, follows)
}

/// Compares two versions. `stored` says what is stored for a source of
/// either, as far as the runtime can tell, and `left` whether something can be
/// that is for some earlier version of that source. `unoffered` says which
/// choices stored for a source these uses of it do not have, once the
/// credentials at some places, JSON Pointers, are left behind.
pub(crate) fn review(
    old: &Version,
    new: &Version,
    stored: impl Fn(&Source) -> Option<Option<Stored>>,
    left: impl Fn(&Source) -> bool,
    unoffered: impl Fn(&Source, &[Use], &[String]) -> Vec<Unoffered>,
) -> Review {
    let (mut passages, mut sign_ins, mut empty) = (BTreeMap::new(), vec![], vec![]);
    let reach = |version: &Version, key: &str| version.reach.get(key).cloned().unwrap_or_default();
    for source in old.document.sources().into_iter().flatten() {
        let key = source.key();
        let sides = (&reach(old, key), &reach(new, key));
        let mut passage = passage(old, new, &source, sides);
        let (mut found, mut holds) = (stored(&source), source.clone());
        if found == Some(None)
            && !matches!(passage.fate, Fate::Same | Fate::OtherKind)
            && let Some(is) = new.document.source(key)
        {
            found = stored(&is);
            if found != Some(None) {
                (passage.fate, holds) = (Fate::Again, is);
            }
        }
        let ends = matches!(passage.fate, Fate::OtherKind | Fate::NoSource);
        if ends {
            empty.push(key.to_owned());
        }
        if found == Some(None) && ends && left(&source) {
            found = None;
        }
        if let Some(stored) = found.map_or(Some(None), |found| found.map(Some)) {
            let mut sign_in = SignIn::new(key, sides, &passage, stored);
            if sign_in.choices_go_on() {
                let uses = new.uses(key, &passage, &old.used);
                let left = sign_in.credentials.iter().filter(|one| one.not.is_some());
                let left: Vec<_> = left.map(|one| one.at.clone()).collect();
                sign_in.unoffered = unoffered(&holds, &uses, &left);
                sign_in.idle = !uses.is_empty() && uses.iter().all(|it| sign_in.sends_none(&it.is));
            }
            sign_ins.push(sign_in);
        }
        passages.insert(key.to_owned(), passage);
    }
    let new_ones = (new.document.sources().into_iter().flatten())
        .map(|source| source.key().to_owned())
        .filter(|key| !passages.contains_key(key));
    empty.extend(new_ones);
    let same_source = |key: &str| passages.get(key).is_some_and(|it| it.fate == Fate::Same);
    let signs_in: SignsIn<'_> = (sign_ins.iter())
        .filter(|sign_in| sign_in.is_of_use(&reach(new, &sign_in.source)))
        .map(|sign_in| (&*sign_in.source, sign_in))
        .collect();

    let mut review = Review {
        moved: moved(old, new, &signs_in),
        destinations: destinations(old, new, same_source),
        parts: differing(old.document.value(), new.document.value())
            .into_iter()
            .filter(|part| !matches!(&**part, "operations" | "sources" | "bindings"))
            .collect(),
        aside: aside(old, new),
        #[cfg(test)]
        empty,
        ..Review::default()
    };
    for command in &old.single {
        match new.identified(&command.operation) {
            None => review.without.push(command.clone()),
            Some(is) if is != command.operation => review.followed.push(Followed {
                command: command.name.clone(),
                was: command.operation.clone(),
                is,
            }),
            Some(_) => {}
        }
    }
    let mut stays = BTreeMap::<_, Vec<_>>::new();
    for operation in old.document.operations() {
        let was = operation.key().to_owned();
        let Some(is) = new.identified(&was) else {
            review.gone.push(old.named(&was, &signs_in));
            continue;
        };
        for alias in operation.aliases().into_iter().flatten() {
            let leads = new.identified(&alias);
            if leads.as_ref() != Some(&is) {
                review.fewer.insert(is.clone());
            }
            if leads.is_none() {
                review.nameless.push((alias.into_owned(), was.clone()));
            }
        }
        stays.entry(is).or_default().push(operation);
    }
    for operation in new.document.operations() {
        let key = operation.key();
        let before = stays.remove(key).unwrap_or_default();
        if let Some(why) = new.unavailable.get(key) {
            review.unavailable.push(Unavailable {
                is: new.named(key, &signs_in),
                why: why.clone(),
                before: (before.iter()).any(|was| !old.unavailable.contains_key(was.key())),
            });
        }
        if before.is_empty() {
            review.added.push(new.named(key, &signs_in));
        }
        let described =
            |was: &openbindings::Operation| !same(Some(was.value()), Some(operation.value()));
        if before.iter().any(described) {
            review.described.push(new.named(key, &signs_in));
        }
        for was in before {
            let used = old.used.get(was.key()).zip(new.used.get(key));
            let (bindings, sources) = rebound(
                (&old.bindings(was.key()), &new.bindings(key)),
                used,
                same_source,
            );
            if !bindings.is_empty() || !sources.is_empty() {
                review.changed.push(Changed {
                    was: was.key().to_owned(),
                    is: new.named(key, &signs_in),
                    bindings,
                    sources,
                });
            }
        }
    }
    // What matters most is read first, and the rest stays in order.
    review
        .moved
        .sort_by_key(|moved| moved.is.signs_in.is_none());
    (review.changed).sort_by_key(|changed| changed.is.signs_in.is_none());
    review.unavailable.sort_by_key(|one| !one.before);
    review.passages = passages;
    review.sign_ins = sign_ins;
    review
}

/// The names that led to an operation and lead to one that does not say it
/// is the same.
fn moved(old: &Version, new: &Version, signs_in: &SignsIn<'_>) -> Vec<Moved> {
    let mut found: BTreeMap<_, BTreeSet<String>> = BTreeMap::new();
    let mut leads = |name: Option<&str>, was: &str, is: &str| {
        if new.identified(was).as_deref() != Some(is) {
            let names = found.entry((was.to_owned(), is.to_owned())).or_default();
            names.extend(name.map(str::to_owned));
        }
    };
    for was in &old.groups {
        if let Some(is) = new.groups.iter().find(|is| is.name == was.name) {
            leads(Some(&was.name), &was.operation, &is.operation);
        }
    }
    // A call can give an alias, also where there is no command.
    for operation in old.document.operations() {
        for alias in operation.aliases().into_iter().flatten() {
            if let Some(is) = new.identified(&alias) {
                leads(None, operation.key(), &is);
            }
        }
    }
    (found.into_iter())
        .map(|((was, is), commands)| Moved {
            was,
            is: Named {
                commands: commands.into_iter().collect(),
                ..new.named(&is, signs_in)
            },
        })
        .collect()
}

/// The bindings of one operation that are new, gone or changed, and its changed
/// sources. `used` is what a call used and uses: where that is another binding,
/// the two are compared, whatever else has one of their keys.
fn rebound(
    (before, now): (&Bindings, &Bindings),
    used: Option<(&String, &String)>,
    same_source: impl Fn(&str) -> bool,
) -> (Vec<Binding>, BTreeMap<String, Vec<Keys>>) {
    let (mut bindings, mut sources) = (vec![], BTreeMap::<_, Vec<_>>::new());
    let value = |it: Option<&openbindings::Binding>| it.map(|it| it.value().to_owned());
    let changed = |of: Option<&openbindings::Binding>| {
        let source = of?.source_key().into_owned();
        (!same_source(&source)).then_some(source)
    };
    let other = used.filter(|(was, is)| was != is);
    if let Some((was, is)) = other {
        bindings.push(Binding {
            key: is.clone(),
            before: Some(was.clone()),
            was: value(before.get(was)),
            is: value(now.get(is)),
        });
        sources.extend(changed(now.get(is)).map(|source| (source, vec![])));
    }
    let told = |key: &String| {
        other.is_some_and(|(was, is)| key == is || key == was && !now.contains_key(key))
    };
    let keys: BTreeSet<_> = before.keys().chain(now.keys()).collect();
    for key in keys.into_iter().filter(|key| !told(key)) {
        let (was, is) = (before.get(key), now.get(key));
        // The operation it is for may only have another key.
        let of_no_call = |part: &String| matches!(&**part, "operation" | "description");
        let as_before = was
            .zip(is)
            .is_some_and(|(was, is)| (differing(was.value(), is.value()).iter()).all(of_no_call));
        if let Some(source) = changed(is.filter(|_| was.is_some())) {
            let using = sources.entry(source).or_default();
            using.extend(as_before.then(|| (key.clone(), key.clone())));
        }
        if !as_before {
            bindings.push(Binding {
                key: key.clone(),
                before: None,
                was: value(was),
                is: value(is),
            });
        }
    }
    (bindings, sources)
}

/// What differs in the sources and bindings and is of no call: sources that no
/// binding uses, and members that say something to a reader only.
fn aside(old: &Version, new: &Version) -> Vec<Aside> {
    let member = |of, key: &str, member: Option<String>| Aside {
        of,
        key: key.to_owned(),
        member,
    };
    let keys = |version: &Version| -> BTreeSet<String> {
        (version.document.sources().into_iter().flatten())
            .map(|source| source.key().to_owned())
            .collect()
    };
    let mut found = vec![];
    for key in &keys(old) | &keys(new) {
        let (was, is) = (old.document.source(&key), new.document.source(&key));
        let used = [old, new].iter().any(|it| it.reach.contains_key(&key));
        let members = match (&was, &is) {
            (Some(was), Some(is)) => differing(was.value(), is.value()),
            // One that is used is told with the bindings that use it.
            _ if used => continue,
            _ => ["data".to_owned()].into(),
        };
        let of_call = |name: &String| matches!(&**name, "kind" | "data");
        if !used && members.iter().any(of_call) {
            found.push(member("source", &key, None));
            continue;
        }
        let others = members.into_iter().filter(|name| !of_call(name));
        found.extend(others.map(|name| member("source", &key, Some(name))));
    }
    for is in new.document.bindings().into_iter().flatten() {
        let was = old.document.binding(is.key());
        if was.is_some_and(|was| differing(was.value(), is.value()).contains("description")) {
            found.push(member("binding", is.key(), Some("description".into())));
        }
    }
    found
}

/// Where calls can go, or a person signs in, that was not so before.
fn destinations(
    old: &Version,
    new: &Version,
    same_source: impl Fn(&str) -> bool,
) -> Vec<Destinations> {
    let all = |reach: &Reach| {
        let sent = reach.credentials.iter().flat_map(BTreeMap::values);
        let sign_in = sent.flat_map(|sent| {
            let places = sent.signs_in_at.iter().cloned();
            let unread = sent.unread_sign_ins.iter().cloned();
            (places.map(Destination::SignIn)).chain(unread.map(Destination::UnreadSignIn))
        });
        let calls = reach.to.iter().flatten().cloned();
        calls.chain(sign_in).collect::<BTreeSet<_>>()
    };
    let known: BTreeSet<_> = old.reach.values().flat_map(all).collect();
    (new.reach.iter())
        .map(|(source, reach)| Destinations {
            source: source.clone(),
            new: all(reach).difference(&known).cloned().collect(),
            untold: !reach.is_whole() && !same_source(source),
        })
        .filter(|found| found.untold || !found.new.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        kinds::{Address, Given, Sent, Server},
        service::carry::{self, Why},
    };
    use serde_json::{Value, json};

    fn document(value: &Value) -> ConformantDocument {
        let read = crate::document_limits::validate(value.to_string().as_bytes()).unwrap();
        read.conformant().unwrap_or_else(|| panic!("{value}"))
    }
    /// `api` serves both operations, and `ob acme` has a command for each.
    fn first() -> Value {
        json!({
            "openbindings": "0.2.0",
            "operations": {"listTasks": {}, "addTask": {"aliases": ["newTask"]}},
            "sources": {"api": {"kind": "a.http", "data": {"v": 1}}},
            "bindings": {
                "list": {"operation": "listTasks", "source": "api", "data": {"get": "/tasks"}},
                "add": {"operation": "addTask", "source": "api", "data": {"post": "/tasks"}}
            }
        })
    }
    fn set(origins: &[&str]) -> BTreeSet<String> {
        origins.iter().map(|it| (*it).to_owned()).collect()
    }
    fn place(at: &str) -> Address {
        let [exact, url, shown] = [at; 3].map(str::to_owned);
        Address {
            exact,
            shown,
            url: Some(url),
            template: None,
        }
    }
    fn address(to: &str) -> Destination {
        Destination::Address(place(to))
    }
    fn reach(to: &[&str], credentials: &[(&str, bool)]) -> Reach {
        let named = |(name, in_address): &(&str, bool)| {
            let sent = Sent {
                how: if *in_address { "address" } else { "header" }.to_owned(),
                form: "an API key",
                known: true,
                in_address: *in_address,
                to: Some(set(to)),
                signs_in_at: BTreeSet::new(),
                unread_sign_ins: BTreeSet::new(),
                scopes: BTreeSet::new(),
            };
            ((*name).to_owned(), sent)
        };
        Reach {
            to: Some(to.iter().map(|to| address(to)).collect()),
            bound: true,
            credentials: Some(credentials.iter().map(named).collect()),
            partial: false,
        }
    }
    /// Credentials with these names, each given for `https://a.test`.
    fn given(names: &[&str]) -> Stored {
        let given = (names.iter()).map(|name| Given {
            at: format!("/{name}"),
            name: (*name).to_owned(),
            origin: Some("https://a.test".into()),
        });
        Stored {
            held: Some(Held {
                given: given.collect(),
                ..Held::default()
            }),
            ..Stored::default()
        }
    }
    /// With nothing left from a version before these.
    fn review(
        old: &Version,
        new: &Version,
        stored: impl Fn(&Source) -> Option<Option<Stored>>,
    ) -> Review {
        super::review(old, new, stored, |_| false, |_, _, _| vec![])
    }
    /// As ob derives it, for a group at `ob acme` and one command, `ob tasks`,
    /// for `listTasks`.
    fn version(value: &Value) -> Version {
        let document = document(value);
        let words = |key: &str| {
            let dashed = |c: char| match c {
                'A'..='Z' => format!("-{}", c.to_ascii_lowercase()),
                c => c.into(),
            };
            format!("ob acme {}", key.chars().map(dashed).collect::<String>())
        };
        let groups = (document.operations().iter())
            .map(|operation| Command {
                name: words(operation.key()),
                operation: operation.key().to_owned(),
            })
            .collect();
        let single = vec![Command {
            name: "ob tasks".into(),
            operation: "listTasks".into(),
        }];
        let bindings = || document.bindings().into_iter().flatten();
        let sources = bindings().map(|binding| binding.source_key().into_owned());
        let sources = sources.collect::<BTreeSet<_>>().into_iter();
        let reach = sources.map(|source| {
            let reach = reach(&["https://a.test"], &[("key", false)]);
            (source, reach)
        });
        // A call asks which one where there are two.
        let used = document.operations().into_iter().filter_map(|operation| {
            let [binding] = &operation.bindings()[..] else {
                return None;
            };
            Some((operation.key().to_owned(), binding.key().to_owned()))
        });
        let used = used.collect();
        Version {
            groups,
            single,
            unavailable: BTreeMap::new(),
            reach: reach.collect(),
            used,
            document,
        }
    }
    fn named(operation: &str, commands: &[&str], signed_in: bool) -> Named {
        Named {
            operation: operation.into(),
            commands: commands.iter().map(|it| (*it).to_owned()).collect(),
            signs_in: signed_in.then(Vec::new),
        }
    }
    /// The review of a change to [first], with a sign-in stored for `api`.
    fn of(change: impl Fn(&mut Value)) -> Review {
        let mut value = first();
        change(&mut value);
        let api = document(&first()).source("api").unwrap();
        let stored = |source: &Source| {
            let is = source.key() == "api" && same(Some(source.value()), Some(api.value()));
            Some(is.then(|| given(&["key"])))
        };
        self::review(&version(&first()), &version(&value), stored)
    }

    #[test]
    fn the_same_document_changes_nothing() {
        let review = of(|_| ());
        let [same] = &review.sign_ins[..] else {
            panic!("{:?}", review.sign_ins);
        };
        assert_eq!(
            (same.fate, &same.stored),
            (Fate::Same, &Some(given(&["key"])))
        );
        assert!(same.credentials[0].not.is_none() && same.resent.is_empty());
        assert!(!review.passages["api"].touches(same.stored.as_ref()));
        assert!(!review.passages["api"].touches(None));
        assert!(review.moved.is_empty() && review.changed.is_empty() && review.parts.is_empty());
        assert!(review.added.is_empty() && review.gone.is_empty() && review.described.is_empty());
        assert!(review.destinations.is_empty() && review.unavailable.is_empty());
        assert!(review.without.is_empty() && review.followed.is_empty());
    }

    /// A command that is spelled as before and calls something else.
    #[test]
    fn a_look_alike_name_is_told() {
        let review = of(|new| {
            let operations = new["operations"].as_object_mut().unwrap();
            operations.remove("listTasks");
            operations.insert("list-tasks".into(), json!({}));
            new["bindings"]["list"]["operation"] = "list-tasks".into();
        });
        let moved = Moved {
            was: "listTasks".into(),
            is: named("list-tasks", &["ob acme list-tasks"], true),
        };
        assert_eq!(review.moved, [moved]);
        // The person's own command does not follow a name that nobody gave it.
        let without = Command {
            name: "ob tasks".into(),
            operation: "listTasks".into(),
        };
        assert_eq!(review.without, [without]);
        assert!(review.followed.is_empty());
        let gone = named("listTasks", &["ob acme list-tasks", "ob tasks"], true);
        assert_eq!(review.gone, [gone]);
        assert_eq!(review.added.len(), 1);
        // An alias that another operation has now is one too.
        let review = of(|new| {
            new["operations"]["addTask"] = json!({});
            new["operations"]["listTasks"] = json!({"aliases": ["newTask"]});
        });
        let moved = Moved {
            was: "addTask".into(),
            is: named("listTasks", &[], true),
        };
        assert_eq!(review.moved, [moved]);
    }

    /// One that says it is the same operation, by its alias, is.
    #[test]
    fn a_command_follows_an_operation_that_keeps_its_old_key() {
        let review = of(|new| {
            let operations = new["operations"].as_object_mut().unwrap();
            operations.remove("listTasks");
            operations.insert("tasks".into(), json!({"aliases": ["listTasks"]}));
            new["bindings"]["list"]["operation"] = "tasks".into();
        });
        let followed = Followed {
            command: "ob tasks".into(),
            was: "listTasks".into(),
            is: "tasks".into(),
        };
        assert_eq!(review.followed, [followed]);
        assert!(review.moved.is_empty() && review.without.is_empty());
        assert!(review.added.is_empty() && review.gone.is_empty() && review.changed.is_empty());
        assert_eq!(review.described.len(), 1);
    }

    #[test]
    fn an_operation_that_is_reached_in_another_way_is_told() {
        let review = of(|new| {
            new["bindings"]["list"]["data"] = json!({"delete": "/tasks"});
            new["bindings"]["add"]["description"] = "Says more".into();
        });
        let [changed] = &review.changed[..] else {
            panic!("{:?}", review.changed);
        };
        assert_eq!(changed.is.operation, "listTasks");
        assert!(changed.is.signs_in.is_some() && changed.sources.is_empty());
        let [binding] = &changed.bindings[..] else {
            panic!("{changed:?}");
        };
        let data = |value: &Option<JsonValue>| {
            let value = value.as_ref().unwrap();
            value.get("data").unwrap().text().into_owned()
        };
        assert_eq!(data(&binding.was), r#"{"get":"/tasks"}"#);
        assert_eq!(data(&binding.is), r#"{"delete":"/tasks"}"#);
        // Another source, and the same one with other content. Those that can
        // use the sign-in come first.
        let review = of(|new| {
            new["sources"]["other"] = json!({"kind": "a.http", "data": {"v": 9}});
            new["bindings"]["add"]["source"] = "other".into();
            new["sources"]["api"]["data"]["v"] = 2.into();
        });
        let [list, add] = &review.changed[..] else {
            panic!("{:?}", review.changed);
        };
        assert_eq!(
            (&*list.is.operation, &list.sources),
            (
                "listTasks",
                &BTreeMap::from([("api".into(), vec![("list".into(), "list".into())])])
            )
        );
        assert!(list.is.signs_in.is_some() && list.bindings.is_empty());
        assert_eq!((&*add.is.operation, &add.is.signs_in), ("addTask", &None));
        assert_eq!(add.bindings.len(), 1);
        // A call uses one with another key, and that is compared with the one
        // that it used, also where that key is still there.
        let again = |stays: bool, kept: bool| {
            of(|new| {
                let bindings = new["bindings"].as_object_mut().unwrap();
                let mut list = bindings["list"].clone();
                match stays {
                    true => bindings["list"]["operation"] = "addTask".into(),
                    false => drop(bindings.remove("list")),
                }
                if !kept {
                    list["data"] = json!({"delete": "/tasks"});
                }
                bindings.insert("again".into(), list);
            })
        };
        for (stays, kept) in [(false, true), (false, false), (true, false)] {
            let review = again(stays, kept);
            let is = |changed: &&Changed| changed.is.operation == "listTasks";
            let changed = review.changed.iter().find(is).unwrap();
            let [binding] = &changed.bindings[..] else {
                panic!("{:?}", review.changed);
            };
            assert_eq!(
                (&*binding.key, binding.before.as_deref()),
                ("again", Some("list"))
            );
            assert_eq!(data(&binding.was), r#"{"get":"/tasks"}"#);
            assert_eq!(data(&binding.is) == r#"{"get":"/tasks"}"#, kept);
        }
        // One that a call can use as well is new, and the first is as it was.
        let review = of(|new| {
            new["bindings"]["wipe"] = json!({"operation": "listTasks", "source": "api"});
        });
        let [added] = &review.changed[0].bindings[..] else {
            panic!("{:?}", review.changed);
        };
        assert!(added.key == "wipe" && added.before.is_none() && added.was.is_none());
    }

    #[test]
    fn new_and_missing_operations_are_told_with_their_commands() {
        let review = of(|new| {
            new["operations"].as_object_mut().unwrap().remove("addTask");
            new["bindings"].as_object_mut().unwrap().remove("add");
            new["operations"]["wipe"] = json!({});
            new["bindings"]["wipe"] = json!({"operation": "wipe", "source": "api"});
            new["description"] = "More".into();
        });
        assert_eq!(review.gone, [named("addTask", &["ob acme add-task"], true)]);
        // It can use the sign-in that the person gave for others.
        assert_eq!(review.added, [named("wipe", &["ob acme wipe"], true)]);
        assert_eq!(review.parts, ["description"]);
        assert!(review.moved.is_empty() && review.without.is_empty());
    }

    #[test]
    fn new_destinations_and_untold_ones_are_told() {
        let (old, mut new) = (version(&first()), first());
        new["sources"]["api"]["data"]["v"] = 2.into();
        new["sources"]["tool"] = json!({"kind": "a.tool"});
        let mut new = version(&new);
        let program = Destination::Program {
            name: "rm".into(),
            file: Some("/bin/rm".into()),
            with: vec![],
        };
        let api = reach(&["https://a.test", "https://b.test"], &[]);
        new.reach.insert("api".into(), api);
        let tool = Reach {
            to: Some(BTreeSet::from([program.clone()])),
            ..Reach::default()
        };
        new.reach.insert("tool".into(), tool);
        let told = |new: &Version| review(&old, new, |_| Some(None)).destinations;
        let to = |source: &str, new: Vec<Destination>, untold| Destinations {
            source: source.into(),
            new,
            untold,
        };
        let address = address("https://b.test");
        let expected = [
            to("api", vec![address], false),
            to("tool", vec![program], false),
        ];
        assert_eq!(told(&new), expected);
        new.reach.insert("api".into(), Reach::default());
        new.reach.remove("tool");
        assert_eq!(told(&new), [to("api", vec![], true)]);
        // It was not told before either, and nothing changed.
        let mut same = version(&first());
        same.reach.insert("api".into(), Reach::default());
        assert_eq!(told(&same), []);
    }

    #[test]
    fn what_could_be_called_before_comes_first() {
        let (mut old, mut new) = (version(&first()), version(&first()));
        let why = |key: &str| (key.to_owned(), format!("no {key}"));
        old.unavailable.extend([why("addTask")]);
        new.unavailable.extend([why("addTask"), why("listTasks")]);
        let found = review(&old, &new, |_| None).unavailable;
        let found: Vec<_> = found
            .iter()
            .map(|it| (&*it.is.operation, it.before))
            .collect();
        assert_eq!(found, [("listTasks", true), ("addTask", false)]);
    }

    /// The sign-in for a first version whose `api` is `value` now, with this
    /// reach and these stored.
    fn sign_in(value: Value, reach: Reach, stored: &Stored) -> SignIn {
        sign_in_from(version(&first()), value, reach, stored)
    }
    fn originally_unbound() -> Version {
        let mut was = version(&first());
        was.reach.get_mut("api").unwrap().bound = false;
        was
    }
    fn sign_in_from(was: Version, value: Value, reach: Reach, stored: &Stored) -> SignIn {
        let mut new = first();
        let sources = new["sources"].as_object_mut().unwrap();
        sources.insert("api".into(), value);
        let mut new = version(&new);
        new.reach.insert("api".into(), reach);
        let mut review = self::review(&was, &new, |_| Some(Some(stored.clone())));
        review.sign_ins.remove(0)
    }
    fn other() -> Value {
        json!({"kind": "a.http", "data": {"v": 2}})
    }
    fn sent(address: bool) -> Reach {
        reach(&["https://a.test"], &[("key", address)])
    }

    /// A change of what the kind tells of the credential `key`.
    fn now(change: impl Fn(&mut Sent)) -> Reach {
        let mut reach = sent(false);
        change(reach.credentials.as_mut().unwrap().get_mut("key").unwrap());
        reach
    }

    #[test]
    fn what_is_stored_goes_on_only_where_the_kind_can_tell_its_use() {
        let change = |value, reach| sign_in(value, reach, &given(&["key"])).fate;
        assert_eq!(change(other(), sent(false)), Fate::Checked);
        let untold = Reach {
            credentials: None,
            ..sent(false)
        };
        assert_eq!(change(other(), untold), Fate::Untold);
        // A kind that does not keep it to one place says that it leads there.
        let unbound = |to: &[&str]| Reach {
            bound: false,
            ..reach(to, &[])
        };
        // A bound grant did not record an exhaustive set of destinations.
        // Dropping the origin restriction requires fresh authority.
        let same = unbound(&["https://a.test"]);
        assert_eq!(change(other(), same.clone()), Fate::Unbound);
        let unbound_change =
            |reach| sign_in_from(originally_unbound(), other(), reach, &given(&["key"])).fate;
        assert_eq!(unbound_change(same), Fate::Checked);
        assert_eq!(unbound_change(unbound(&["https://b.test"])), Fate::Unbound);
        assert_eq!(change(other(), unbound(&["https://b.test"])), Fate::Unbound);
        let untold = Reach {
            to: None,
            ..unbound(&[])
        };
        assert_eq!(change(other(), untold), Fate::Unbound);
        let kind = json!({"kind": "a.tool", "data": {"v": 1}});
        assert_eq!(change(kind, sent(false)), Fate::OtherKind);
        // The same data in other words is the same source, whatever its kind.
        let again = json!({"data": {"v": 1.0}, "kind": "a.http", "description": "x"});
        assert_eq!(change(again, Reach::default()), Fate::Same);
        // A source with another name can be another service.
        let review = of(|new| {
            let sources = new["sources"].as_object_mut().unwrap();
            let api = sources.remove("api").unwrap();
            sources.insert("api2".into(), api);
            for binding in ["list", "add"] {
                new["bindings"][binding]["source"] = "api2".into();
            }
        });
        assert_eq!(review.sign_ins[0].fate, Fate::NoSource);
        assert!((review.changed.iter()).all(|changed| changed.is.signs_in.is_none()));
        // Nothing is said of a source for which nothing is stored.
        let none = self::review(&version(&first()), &version(&first()), |_| Some(None));
        assert!(none.sign_ins.is_empty());
        let untold = self::review(&version(&first()), &version(&first()), |_| None);
        assert!(untold.sign_ins[0].stored.is_none());
    }

    /// Where the kind cannot tell how a credential would be sent, none goes on,
    /// and what a person chose does: without it a call would use a default.
    #[test]
    fn a_choice_goes_on_where_no_credential_can() {
        let mut stored = given(&["key"]);
        let held = stored.held.as_mut().unwrap();
        (held.choices, held.chosen) = (vec!["/login".into()], vec!["a login".into()]);
        stored
            .chosen
            .insert("listTasks".into(), Some(Held::default()));
        let mut old = first();
        old["sources"]["api"]["data"]["v"] = 0.into();
        let (old, mut new) = (version(&old), version(&first()));
        new.reach.get_mut("api").unwrap().credentials = None;
        let found = review(&old, &new, |_| Some(Some(stored.clone())));
        let sign_in = &found.sign_ins[0];
        assert_eq!(sign_in.fate, Fate::Untold);
        assert_eq!(sign_in.credentials[0].not, Some(Why::Unread));
        let keep = found.passages["api"].keep(&stored).unwrap();
        assert_eq!(
            (&keep.places[..], keep.choices.len()),
            (&["/login".to_owned()][..], 1)
        );
    }

    /// Each credential is checked by itself.
    #[test]
    fn a_credential_goes_on_only_to_the_use_it_had() {
        let not = |reach: Reach| {
            let sign_in = sign_in(other(), reach, &given(&["key"]));
            assert_eq!(sign_in.fate, Fate::Checked);
            sign_in.credentials[0].not.clone()
        };
        assert_eq!(not(sent(false)), None);
        assert_eq!(not(sent(true)), Some(Why::InAddress));
        let place = |sent: &mut Sent| sent.signs_in_at = [place("https://login.test")].into();
        assert_eq!(not(now(place)), Some(Why::OtherSignIn));
        let unread = |sent: &mut Sent| sent.unread_sign_ins = [self::place("/login")].into();
        assert_eq!(not(now(unread)), Some(Why::UntoldSignIn));
        let form = |sent: &mut Sent| sent.form = "a token";
        assert_eq!(not(now(form)), Some(Why::OtherForm("a token")));
        // It is sent to the same place in another way.
        let how = |sent: &mut Sent| sent.how = "other header".into();
        assert_eq!(not(now(how)), None);
        let (a, b) = ("https://a.test", "https://b.test");
        assert_eq!(not(reach(&[a, b], &[("key", false)])), None);
        assert_eq!(not(reach(&[b], &[("key", false)])), Some(Why::Uncalled));
        assert_eq!(not(reach(&[a], &[("token", false)])), Some(Why::Unasked));
        assert_eq!(not(reach(&[a], &[])), Some(Why::Unasked));
        // Only a kind that binds it to its origin can leave the servers untold.
        let mut untold = now(|sent| sent.to = None);
        assert_eq!(not(untold.clone()), None);
        untold.bound = false;
        let rechecked = sign_in_from(originally_unbound(), other(), untold, &given(&["key"]));
        assert_eq!(rechecked.fate, Fate::Checked);
        assert_eq!(rechecked.credentials[0].not, Some(Why::Untold));

        // Of two, one goes on. The version before did not use the second.
        let more = reach(&[a], &[("key", false), ("more", false)]);
        let both = sign_in(other(), more, &given(&["key", "more"]));
        let why: Vec<_> = both.credentials.iter().map(|one| one.not.clone()).collect();
        assert_eq!(why, [None, Some(Why::Unknown)]);
        // A person's own server is called, whatever the source says.
        let mut chosen = given(&["key"]);
        let held = chosen.held.as_mut().unwrap();
        held.server = Some(Server::At(a.into()));
        let elsewhere = sign_in(other(), reach(&[b], &[("key", false)]), &chosen);
        assert!(elsewhere.credentials[0].not.is_none() && elsewhere.asks.is_empty());
    }

    /// The same source can be bound in another way.
    #[test]
    fn a_binding_cannot_put_a_key_in_an_address_either() {
        let (old, mut new) = (version(&first()), version(&first()));
        let more = reach(&["https://a.test"], &[("key", false), ("more", true)]);
        new.reach.insert("api".into(), more);
        let both = given(&["key", "more"]);
        let found = review(&old, &new, |_| Some(Some(both.clone())));
        let [sign_in] = &found.sign_ins[..] else {
            panic!("{:?}", found.sign_ins);
        };
        assert_eq!(sign_in.fate, Fate::Same);
        let why: Vec<_> = (sign_in.credentials.iter())
            .map(|one| one.not.clone())
            .collect();
        assert_eq!(why, [None, Some(Why::InAddress)]);
        let keep = found.passages["api"].keep(&both).unwrap();
        assert_eq!(keep.places, ["/key"]);
        assert!(found.passages["api"].touches(None));
    }

    /// One that leaves the address goes on, and the review says so.
    #[test]
    fn a_credential_that_is_sent_in_another_way_is_told() {
        let mut old = first();
        old["sources"]["api"]["data"]["v"] = 0.into();
        let (mut old, new) = (version(&old), version(&first()));
        old.reach.insert("api".into(), sent(true));
        let sign_in = &review(&old, &new, |_| Some(Some(given(&["key"])))).sign_ins[0];
        assert!(sign_in.credentials[0].not.is_none());
        let resent = Resent {
            credential: "key".into(),
            was: Some("address".into()),
            is: "header".into(),
        };
        assert_eq!(sign_in.resent, [resent]);
    }

    /// A choice for one operation stays with it, under its key now, and with no
    /// other.
    #[test]
    fn a_choice_for_one_operation_stays_with_it() {
        let login = |name: &str| Held {
            choices: vec!["/login".into()],
            chosen: vec![format!("the login {name}")],
            ..Held::default()
        };
        let mut stored = given(&["key"]);
        let held = stored.held.as_mut().unwrap();
        (held.choices, held.chosen) = (login("admin").choices, login("admin").chosen);
        for operation in ["listTasks", "addTask", "never"] {
            let own = Some(login(operation));
            stored.chosen.insert(operation.into(), own);
        }
        // `listTasks` is `tasks` now, and `addTask` is another operation that
        // calls another source.
        let mut new = first();
        let operations = new["operations"].as_object_mut().unwrap();
        operations.remove("listTasks");
        operations.insert("tasks".into(), json!({"aliases": ["listTasks"]}));
        new["bindings"]["list"]["operation"] = "tasks".into();
        new["sources"]["other"] = json!({"kind": "a.http", "data": {"v": 9}});
        new["bindings"]["add"]["source"] = "other".into();
        let review = self::review(&version(&first()), &version(&new), |source| {
            Some((source.key() == "api").then(|| stored.clone()))
        });
        let sign_in = &review.sign_ins[0];
        let chosen: Vec<_> = (sign_in.chosen.iter())
            .map(|it| (&*it.operation, it.goes_on))
            .collect();
        assert_eq!(
            chosen,
            [("addTask", false), ("tasks", true), ("never", false)]
        );
        let keep = review.passages["api"].keep(&stored).unwrap();
        // The source is the same, so all that it holds stays.
        assert_eq!(keep.places, [""]);
        let choices = BTreeMap::from([("listTasks".into(), "tasks".into())]);
        assert_eq!(keep.choices, choices);
        // Its own login is the one that it uses, and others use the source's.
        assert_eq!(sign_in.chosen_for("tasks"), ["the login listTasks"]);
        assert_eq!(sign_in.chosen_for("addTask"), ["the login admin"]);
    }

    /// One stored for what the source becomes stays with it, and how it is
    /// sent is told as for any other.
    #[test]
    fn a_sign_in_can_be_there_for_the_new_version() {
        let (old, mut later) = (version(&first()), first());
        later["sources"]["api"]["data"]["v"] = 2.into();
        let mut later = version(&later);
        let other_header = now(|sent| sent.how = "other header".into());
        later.reach.insert("api".into(), other_header);
        let is = later.document.source("api").unwrap();
        let stored = |source: &Source| {
            let is = same(Some(source.value()), Some(is.value()));
            Some(is.then(|| given(&["key"])))
        };
        let found = review(&old, &later, stored);
        assert_eq!(found.sign_ins[0].fate, Fate::Again);
        assert_eq!(found.sign_ins[0].resent[0].is, "other header");
        assert!((found.changed.iter()).all(|changed| changed.is.signs_in.is_some()));
        assert!(!found.passages["api"].touches(found.sign_ins[0].stored.as_ref()));
    }

    /// A source that is gone, new or of another kind starts with nothing, and
    /// what an earlier version left there is told and deleted.
    #[test]
    fn nothing_waits_for_a_source_to_come_back() {
        let mut other = first();
        other["sources"]["api"]["kind"] = "a.tool".into();
        let mut without = first();
        without["sources"] = json!({"api2": {"kind": "a.http"}});
        without["bindings"] = json!({});
        for (is, empty) in [(&other, &["api"][..]), (&without, &["api", "api2"])] {
            // For what the source is now nothing is stored, or something is for
            // what it becomes, and either way something can be left.
            for there in [false, true] {
                let stored = |source: &Source| {
                    Some((there && source.kind() == "a.tool").then(|| given(&["key"])))
                };
                let (old, new) = (version(&first()), version(is));
                let found = super::review(&old, &new, stored, |_| true, |_, _, _| vec![]);
                assert_eq!(found.empty, empty);
                let [left] = &found.sign_ins[..] else {
                    panic!("{:?}", found.sign_ins);
                };
                assert!(!left.fate.goes_on() && left.stored.is_none());
            }
            let none = self::review(&version(&first()), &version(is), |_| Some(None));
            assert!(none.sign_ins.is_empty() && none.empty == empty);
        }
        // It is the same one, and all stays.
        assert!(of(|_| ()).empty.is_empty());
    }

    /// A call that stops for a choice uses no sign-in, nor does one that goes on
    /// without a login, and where that is each of them, it is of no use.
    #[test]
    fn a_choice_that_is_not_offered_stops_its_calls() {
        let mut new = first();
        new["operations"]["wipe"] = json!({});
        new["bindings"]["wipe"] = json!({"operation": "wipe", "source": "api"});
        new["sources"]["api"]["data"]["v"] = 2.into();
        let (old, new) = (version(&first()), version(&new));
        let found = |then: Then, of: &[&str]| {
            let unoffered = |source: &Source, uses: &[Use], left: &[String]| {
                assert!(left.is_empty());
                assert_eq!(source.key(), "api");
                let uses = uses.iter().map(|it| (it.was.as_deref(), &*it.is));
                let was = [
                    (Some("addTask"), "addTask"),
                    (Some("listTasks"), "listTasks"),
                    (None, "wipe"),
                ];
                assert_eq!(uses.collect::<BTreeSet<_>>(), was.into());
                vec![Unoffered {
                    said: String::new(),
                    then,
                    before: true,
                    calls: (of.iter())
                        .map(|it| Through {
                            operation: (*it).to_owned(),
                            binding: None,
                        })
                        .collect(),
                }]
            };
            let stored = |_: &Source| Some(Some(given(&["key"])));
            let found = super::review(&old, &new, stored, |_| false, unoffered);
            let all = (found.changed.iter().map(|it| &it.is)).chain(&found.added);
            let signs_in: BTreeSet<_> = all
                .filter(|named| named.signs_in.is_some())
                .map(|named| named.operation.clone())
                .collect();
            (
                found.sign_ins[0].idle,
                signs_in.into_iter().collect::<Vec<_>>(),
            )
        };
        let all = ["addTask", "listTasks", "wipe"];
        assert_eq!(found(Then::Stops, &all), (true, vec![]));
        let rest = vec!["addTask".to_owned()];
        assert_eq!(found(Then::Stops, &all[1..]), (false, rest));
        assert_eq!(found(Then::NoLogin, &all), (true, vec![]));
        assert!(!found(Then::Stays, &all).0 && found(Then::Stays, &all).1.len() == 3);
    }

    /// Other scopes keep no credential back, and are told.
    #[test]
    fn other_scopes_are_told() {
        let with = |scopes: &[&str]| {
            now(|sent| sent.scopes = scopes.iter().map(|it| (*it).to_owned()).collect())
        };
        let change = |stored: Option<Stored>, value: Value| {
            let mut old = version(&first());
            old.reach.insert("api".into(), with(&["read", "write"]));
            let mut new = first();
            new["sources"]["api"] = value;
            let mut new = version(&new);
            new.reach.insert("api".into(), with(&["admin", "read"]));
            review(&old, &new, |_| Some(stored.clone()))
                .sign_ins
                .remove(0)
        };
        let scopes = Scopes {
            credential: "key".into(),
            more: vec!["admin".into()],
            fewer: vec!["write".into()],
        };
        for value in [other(), first()["sources"]["api"].clone()] {
            let found = change(Some(given(&["key"])), value.clone());
            assert!(found.credentials[0].not.is_none());
            assert_eq!(found.scopes, std::slice::from_ref(&scopes));
            assert!(change(Some(given(&["more"])), value).scopes.is_empty());
        }
        let said = "calls with \"key\" of the source \"api\" need the scope \"admin\" now, and no longer the scope \"write\"";
        assert_eq!(scopes.said("api", &crate::text::Alike::logins([])), said);
    }

    /// What no call uses is told apart from what one does.
    #[test]
    fn what_differs_beside_the_calls_is_told() {
        let aside = |of, key: &str, member: Option<&str>| Aside {
            of,
            key: key.into(),
            member: member.map(str::to_owned),
        };
        let found = of(|new| {
            new["sources"]["api"]["x-note"] = 1.into();
            new["sources"]["b"] = json!({"kind": "a.http"});
            new["bindings"]["add"]["description"] = "Says more".into();
        });
        assert!(found.changed.is_empty() && found.parts.is_empty());
        let expected = [
            aside("source", "api", Some("x-note")),
            aside("source", "b", None),
            aside("binding", "add", Some("description")),
        ];
        assert_eq!(found.aside, expected);
        // A changed source that is used is told where it is used.
        let found = of(|new| new["sources"]["api"]["data"]["v"] = 2.into());
        assert!(found.aside.is_empty() && !found.changed.is_empty());
    }

    /// Where the kind cannot tell all that is stored, none of it goes on.
    #[test]
    fn what_a_kind_does_not_know_stays_behind() {
        let mut new = first();
        new["sources"]["api"]["data"]["v"] = 2.into();
        let unknown = Stored::default();
        let review = self::review(&version(&first()), &version(&new), |source| {
            Some((source.key() == "api").then(|| unknown.clone()))
        });
        let sign_in = &review.sign_ins[0];
        assert_eq!(sign_in.fate, Fate::Checked);
        assert_eq!(review.passages["api"].keep(&unknown), None);
        let left = carry::left(sign_in.fate, Some(&unknown), &sign_in.credentials);
        assert_eq!(left, [(None, "ob cannot tell what it is".to_owned())]);
        // Nor does the rest go on without a choice that ob cannot read.
        let mut own = given(&["key"]);
        let passage = &review.passages["api"];
        assert!(passage.keep(&own).is_some());
        own.chosen.insert("listTasks".into(), None);
        assert!(passage.keep(&own).is_none() && passage.credentials(&own).is_empty());
        assert_eq!(carry::left(passage.fate, Some(&own), &[]), left);
        assert!((review.changed.iter()).all(|changed| changed.is.signs_in.is_none()));
    }

    #[test]
    fn where_a_person_must_sign_in_again_is_told() {
        let (a, b) = ("https://a.test", "https://b.test");
        let both = sign_in(other(), reach(&[a, b], &[("key", false)]), &given(&["key"]));
        assert_eq!((both.asks, both.open), (set(&[b]), false));
        let untold = sign_in(other(), now(|sent| sent.to = None), &given(&["key"]));
        assert_eq!((untold.asks, untold.open), (set(&[]), true));
    }

    #[test]
    fn a_new_place_to_sign_in_is_a_destination() {
        let at = |place: &str| {
            let mut found = version(&first());
            let mut reach = sent(false);
            let key = reach.credentials.as_mut().unwrap().get_mut("key").unwrap();
            key.signs_in_at.insert(self::place(place));
            found.reach.insert("api".into(), reach);
            found
        };
        let (old, new) = (at("https://login.test/t"), at("https://other.test/t"));
        let found = review(&old, &new, |_| Some(None)).destinations;
        let place = Destination::SignIn(place("https://other.test/t"));
        assert_eq!(found[0].new, [place]);
        assert!(review(&old, &old, |_| Some(None)).destinations.is_empty());
    }
}
