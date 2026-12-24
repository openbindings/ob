//! What an update of a registered interface would change, before anything
//! is saved. Values alone, as in [super::registration]: the runtime says what
//! its commands lead to and what each kind can tell of a source, and it words
//! and saves the answer.
use crate::{
    kinds::{Destination, Held, Reach},
    service::carry::{Credential, Fate, Passage, Side, Stored, same},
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
}
/// A name that a person calls, and the key of the operation it leads to. The
/// runtime derives those of a group from the document, and a single one is the
/// person's own choice of an operation.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Command {
    pub name: String,
    pub operation: String,
}
#[derive(Debug, Default)]
pub(crate) struct Review {
    /// Names that lead to another operation than before.
    pub moved: Vec<Moved>,
    /// Operations that stay, and are reached in another way.
    pub changed: Vec<Changed>,
    pub destinations: Vec<Destinations>,
    pub sign_ins: Vec<SignIn>,
    /// How what is stored for each source of the earlier version goes on.
    pub passages: BTreeMap<String, Passage>,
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
    pub is: Named,
    pub bindings: Vec<Binding>,
    /// Its other bindings whose source is not what it was, by that source.
    pub sources: BTreeMap<String, Vec<String>>,
}
/// A binding's own source and data, before and now. None where there is no
/// such binding.
#[derive(Debug)]
pub(crate) struct Binding {
    pub key: String,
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
            credentials: vec![],
            stored: None,
        };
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

    /// Whether calls can use what goes on.
    fn is_of_use(&self, is: &Reach) -> bool {
        let known = |stored: &Stored| stored.held.is_some() || self.fate != Fate::Checked;
        self.fate.goes_on()
            && self.stored.as_ref().is_none_or(known)
            && match self.credentials.is_empty() {
                true => {
                    (self.fate == Fate::Same)
                        || !is.credentials.as_ref().is_some_and(BTreeMap::is_empty)
                }
                false => self.credentials.iter().any(|one| one.not.is_none()),
            }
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
    fn bindings(&self, operation: &str) -> BTreeMap<String, openbindings::Binding> {
        let bindings = (self.document.operation(operation)).map(|it| it.bindings());
        (bindings.into_iter().flatten())
            .map(|binding| (binding.key().to_owned(), binding))
            .collect()
    }
    /// Whether a call of this operation uses this source.
    fn calls(&self, operation: &str, source: &str) -> bool {
        (self.bindings(operation).values()).any(|binding| binding.source_key() == source)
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
/// either, as far as the runtime can tell.
pub(crate) fn review(
    old: &Version,
    new: &Version,
    stored: impl Fn(&Source) -> Option<Option<Stored>>,
) -> Review {
    let (mut passages, mut sign_ins) = (BTreeMap::new(), vec![]);
    let reach = |version: &Version, key: &str| version.reach.get(key).cloned().unwrap_or_default();
    for source in old.document.sources().into_iter().flatten() {
        let key = source.key();
        let sides = (&reach(old, key), &reach(new, key));
        let mut passage = passage(old, new, &source, sides);
        let mut found = stored(&source);
        if found == Some(None)
            && passage.fate != Fate::Same
            && let Some(is) = new.document.source(key)
        {
            found = stored(&is);
            passage.fate = match found {
                Some(None) => passage.fate,
                _ => Fate::Again,
            };
        }
        if let Some(stored) = found.map_or(Some(None), |found| found.map(Some)) {
            sign_ins.push(SignIn::new(key, sides, &passage, stored));
        }
        passages.insert(key.to_owned(), passage);
    }
    for source in new.document.sources().into_iter().flatten() {
        let key = source.key();
        if passages.contains_key(key) {
            continue;
        }
        let Some(stored) = stored(&source).map_or(Some(None), |found| found.map(Some)) else {
            continue;
        };
        let sides = (&Reach::default(), &reach(new, key));
        let mut passage = passage(new, new, &source, sides);
        passage.fate = Fate::Again;
        sign_ins.push(SignIn::new(key, sides, &passage, stored));
    }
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
    let mut stays = BTreeMap::new();
    for operation in old.document.operations() {
        match new.identified(operation.key()) {
            Some(is) => drop(stays.insert(is, operation)),
            None => review.gone.push(old.named(operation.key(), &signs_in)),
        }
    }
    for operation in new.document.operations() {
        let key = operation.key();
        let was = stays.get(key);
        if let Some(why) = new.unavailable.get(key) {
            review.unavailable.push(Unavailable {
                is: new.named(key, &signs_in),
                why: why.clone(),
                before: was.is_some_and(|was| !old.unavailable.contains_key(was.key())),
            });
        }
        let Some(was) = was else {
            review.added.push(new.named(key, &signs_in));
            continue;
        };
        if !same(Some(was.value()), Some(operation.value())) {
            review.described.push(new.named(key, &signs_in));
        }
        let (bindings, sources) =
            rebound(&old.bindings(was.key()), &new.bindings(key), same_source);
        if !bindings.is_empty() || !sources.is_empty() {
            review.changed.push(Changed {
                is: new.named(key, &signs_in),
                bindings,
                sources,
            });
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

/// The bindings of one operation that are new, gone or changed, and the
/// changed sources of those that are not.
fn rebound(
    before: &BTreeMap<String, openbindings::Binding>,
    now: &BTreeMap<String, openbindings::Binding>,
    same_source: impl Fn(&str) -> bool,
) -> (Vec<Binding>, BTreeMap<String, Vec<String>>) {
    let (mut bindings, mut sources) = (vec![], BTreeMap::<_, Vec<_>>::new());
    for key in before.keys().chain(now.keys()).collect::<BTreeSet<_>>() {
        let (was, is) = (before.get(key), now.get(key));
        if let (Some(was), Some(is)) = (was, is) {
            // The operation it is for may only have another key.
            let of_no_call = |part: &String| matches!(&**part, "operation" | "description");
            if (differing(was.value(), is.value()).iter()).all(of_no_call) {
                let source = is.source_key();
                if !same_source(&source) {
                    let using = sources.entry(source.into_owned()).or_default();
                    using.push(key.clone());
                }
                continue;
            }
        }
        let value = |it: Option<&openbindings::Binding>| it.map(|it| it.value().to_owned());
        bindings.push(Binding {
            key: key.clone(),
            was: value(was),
            is: value(is),
        });
    }
    (bindings, sources)
}

/// Where calls can go, or a person signs in, that was not so before.
fn destinations(
    old: &Version,
    new: &Version,
    same_source: impl Fn(&str) -> bool,
) -> Vec<Destinations> {
    let all = |reach: &Reach| {
        let sent = reach.credentials.iter().flat_map(BTreeMap::values);
        let sign_in = sent.flat_map(|sent| sent.signs_in_at.iter().cloned());
        let calls = reach.to.iter().flatten().cloned();
        (calls.chain(sign_in.map(Destination::SignIn))).collect::<BTreeSet<_>>()
    };
    let known: BTreeSet<_> = old.reach.values().flat_map(all).collect();
    (new.reach.iter())
        .map(|(source, reach)| Destinations {
            source: source.clone(),
            new: all(reach).difference(&known).cloned().collect(),
            untold: reach.to.is_none() && !same_source(source),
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
    fn address(to: &str) -> Destination {
        let (exact, shown) = (to.to_owned(), to.to_owned());
        Destination::Address(Address { exact, shown })
    }
    fn reach(to: &[&str], credentials: &[(&str, bool)]) -> Reach {
        let named = |(name, in_address): &(&str, bool)| {
            let sent = Sent {
                how: if *in_address { "address" } else { "header" }.to_owned(),
                form: "an API key",
                in_address: *in_address,
                to: Some(set(to)),
                signs_in_at: BTreeSet::new(),
            };
            ((*name).to_owned(), sent)
        };
        Reach {
            to: Some(to.iter().map(|to| address(to)).collect()),
            bound: true,
            credentials: Some(credentials.iter().map(named).collect()),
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
        let sources = document.sources().into_iter().flatten();
        let reach = sources.map(|source| {
            let reach = reach(&["https://a.test"], &[("key", false)]);
            (source.key().to_owned(), reach)
        });
        Version {
            groups,
            single,
            unavailable: BTreeMap::new(),
            reach: reach.collect(),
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
        review(&version(&first()), &version(&value), stored)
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
                &BTreeMap::from([("api".into(), vec!["list".into()])])
            )
        );
        assert!(list.is.signs_in.is_some() && list.bindings.is_empty());
        assert_eq!((&*add.is.operation, &add.is.signs_in), ("addTask", &None));
        assert_eq!(add.bindings.len(), 1);
        // One of two is gone, and one is new.
        let review = of(|new| {
            let bindings = new["bindings"].as_object_mut().unwrap();
            let list = bindings.remove("list").unwrap();
            bindings.insert("again".into(), list);
        });
        let [changed] = &review.changed[..] else {
            panic!("{:?}", review.changed);
        };
        let ends = |binding: &Binding| (binding.was.is_some(), binding.is.is_some());
        let ends: Vec<_> = changed.bindings.iter().map(ends).collect();
        assert_eq!(ends, [(false, true), (true, false)]);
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
        let mut new = first();
        let sources = new["sources"].as_object_mut().unwrap();
        sources.insert("api".into(), value);
        let mut new = version(&new);
        new.reach.insert("api".into(), reach);
        let mut review = review(&version(&first()), &new, |_| Some(Some(stored.clone())));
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
        assert_eq!(change(other(), unbound(&["https://a.test"])), Fate::Checked);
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
        let none = super::review(&version(&first()), &version(&first()), |_| Some(None));
        assert!(none.sign_ins.is_empty());
        let untold = super::review(&version(&first()), &version(&first()), |_| None);
        assert!(untold.sign_ins[0].stored.is_none());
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
        let place = |sent: &mut Sent| sent.signs_in_at = ["https://login.test".into()].into();
        assert_eq!(not(now(place)), Some(Why::OtherSignIn));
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
        assert_eq!(not(untold), Some(Why::Untold));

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
        let review = review(&version(&first()), &version(&new), |source| {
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
        assert_eq!(keep.places, ["/key", "/login"]);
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
        // The version before did not have the source at all.
        let mut before = first();
        before["sources"].as_object_mut().unwrap().remove("api");
        before["bindings"] = json!({});
        let found = review(&version(&before), &later, stored);
        assert_eq!(found.sign_ins[0].fate, Fate::Again);
        assert!(!found.passages.contains_key("api"));
    }

    /// Where the kind cannot tell all that is stored, none of it goes on.
    #[test]
    fn what_a_kind_does_not_know_stays_behind() {
        let mut new = first();
        new["sources"]["api"]["data"]["v"] = 2.into();
        let unknown = Stored::default();
        let review = review(&version(&first()), &version(&new), |source| {
            Some((source.key() == "api").then(|| unknown.clone()))
        });
        let sign_in = &review.sign_ins[0];
        assert_eq!(sign_in.fate, Fate::Checked);
        assert_eq!(review.passages["api"].keep(&unknown), None);
        let left = carry::left(sign_in.fate, Some(&unknown), &sign_in.credentials);
        assert_eq!(left, [(None, "ob cannot tell what it is".to_owned())]);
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
            key.signs_in_at.insert(place.into());
            found.reach.insert("api".into(), reach);
            found
        };
        let (old, new) = (at("https://login.test/t"), at("https://other.test/t"));
        let found = review(&old, &new, |_| Some(None)).destinations;
        let place = Destination::SignIn("https://other.test/t".into());
        assert_eq!(found[0].new, [place]);
        assert!(review(&old, &old, |_| Some(None)).destinations.is_empty());
    }
}
