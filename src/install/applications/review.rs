//! What an update of a registered application would change, before anything
//! is saved. Values alone, as in [super::registration]: the runtime says what
//! its commands lead to and what each kind can tell of a source, and it words
//! and saves the answer.
use crate::kinds::{Destination, Held, Reach};
use openbindings::{ConformantDocument, JsonRef, JsonValue, Source};
use std::collections::{BTreeMap, BTreeSet};

/// One version of an application, as this runtime sees it.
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
    /// Whether its calls can use a sign-in that is kept.
    pub signed_in: bool,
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
    /// Sources of its other bindings that are not what they were.
    pub sources: Vec<String>,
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
    /// What it is good for in the new version, where it is kept.
    pub usable: Usable,
    /// Those of its credentials that are now sent in another way.
    pub resent: Vec<Resent>,
}
/// What is stored for one source, without any credential.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stored {
    /// None where the kind cannot tell.
    pub held: Option<Held>,
    /// What a person chose for one operation, in the kind's words, by its key.
    pub chosen: BTreeMap<String, Vec<String>>,
    /// Whether it can renew a credential.
    pub renews: bool,
}
/// Which calls of the new version a stored sign-in serves.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Usable {
    /// Those that need one, apart from calls to these origins, which no call
    /// went to before.
    Used {
        but: BTreeSet<String>,
    },
    /// None: calls go to other origins than it was given for.
    Elsewhere {
        held: BTreeSet<String>,
        asked: BTreeSet<String>,
    },
    /// None: calls need a credential with another name.
    Named {
        held: BTreeSet<String>,
        asked: BTreeSet<String>,
    },
    /// None needs a credential.
    Unneeded,
    Untold,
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

/// What becomes of a stored sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fate {
    /// The source is what it was.
    Same,
    /// The source changed, and the sign-in goes on with it.
    Kept,
    /// It would now be sent in an address.
    InAddress,
    /// The kind cannot tell whether it would.
    Untold,
    /// The kind does not say that a changed source cannot misdirect it.
    Unbound,
    OtherKind,
    NoSource,
    /// Nothing is stored for the source as it was, and something is for what
    /// it becomes: this was a version before, or an update to it was stopped.
    Again,
}
impl Fate {
    pub fn kept(self) -> bool {
        matches!(self, Self::Same | Self::Kept | Self::Again)
    }
}

/// The rule for a sign-in when an application is updated. It is provisional,
/// and it is only here.
pub(crate) fn fate(
    was: (&Source, &Reach),
    is: Option<(&Source, &Reach)>,
    stored: Option<&Stored>,
) -> Fate {
    let Some((source, reach)) = is else {
        return Fate::NoSource;
    };
    if source.kind() != was.0.kind() {
        return Fate::OtherKind;
    }
    if same(was.0.value().get("data"), source.value().get("data")) {
        return Fate::Same;
    }
    if !reach.bound {
        return Fate::Unbound;
    }
    let (Some(before), Some(now)) = (&was.1.credentials, &reach.credentials) else {
        return Fate::Untold;
    };
    // It can be one that the version before did not use, and one before that
    // did.
    let mut moves = (now.iter())
        .filter(|(name, is)| is.in_address && !before.get(*name).is_some_and(|was| was.in_address))
        .peekable();
    match stored.and_then(|stored| stored.held.as_ref()) {
        // Where the names are not known, it can be any.
        None if moves.peek().is_some() => Fate::Untold,
        Some(held) if moves.any(|(name, _)| held.given.contains_key(name)) => Fate::InAddress,
        _ => Fate::Kept,
    }
}

/// The stored credentials that the later version sends in another way. Where
/// the stored names are not known, those that both versions send.
fn resent(was: &Reach, is: &Reach, stored: Option<&Stored>) -> Vec<Resent> {
    let (Some(before), Some(now)) = (&was.credentials, &is.credentials) else {
        return vec![];
    };
    let held = stored.and_then(|stored| stored.held.as_ref());
    (now.iter())
        .filter(|(name, is)| match (held, before.get(*name)) {
            (Some(held), _) if !held.given.contains_key(*name) => false,
            (_, Some(was)) => was.how != is.how,
            (held, None) => held.is_some(),
        })
        .map(|(credential, is)| Resent {
            credential: credential.clone(),
            was: before.get(credential).map(|was| was.how.clone()),
            is: is.how.clone(),
        })
        .collect()
}

/// Which calls of the later version a stored sign-in serves.
fn usable(was: &Reach, is: &Reach, stored: Option<&Stored>) -> Usable {
    let held = stored.and_then(|stored| stored.held.as_ref());
    let (Some(held), Some(now)) = (held, &is.credentials) else {
        return Usable::Untold;
    };
    if now.is_empty() {
        return Usable::Unneeded;
    }
    if held.given.is_empty() {
        return Usable::Untold;
    }
    let shared: Vec<_> = (held.given.iter())
        .filter_map(|(name, origins)| Some((name, origins, now.get(name)?)))
        .collect();
    if shared.is_empty() {
        return Usable::Named {
            held: held.given.keys().cloned().collect(),
            asked: now.keys().cloned().collect(),
        };
    }
    let but = BTreeSet::new();
    if held.server {
        return Usable::Used { but };
    }
    let (mut given, mut to, mut used, mut known) = (but.clone(), but.clone(), but.clone(), but);
    for (name, origins, sent) in shared {
        let Some(sent_to) = &sent.to else {
            return Usable::Untold;
        };
        given.extend(origins.iter().cloned());
        to.extend(sent_to.iter().cloned());
        used.extend(origins.intersection(sent_to).cloned());
        let before = was.credentials.as_ref().and_then(|before| before.get(name));
        known.extend(
            before
                .and_then(|before| before.to.clone())
                .into_iter()
                .flatten(),
        );
    }
    if given.is_empty() {
        return Usable::Untold;
    }
    if used.is_empty() {
        return Usable::Elsewhere {
            held: given,
            asked: to,
        };
    }
    to.retain(|origin| !used.contains(origin) && !known.contains(origin));
    Usable::Used { but: to }
}

/// Whether two values are the same one, however each is written.
fn same(one: Option<JsonRef<'_>>, other: Option<JsonRef<'_>>) -> bool {
    match (one, other) {
        (Some(one), Some(other)) => {
            one.text() == other.text()
                || one.to_owned().semantic_eq(&other.to_owned()) == Some(true)
        }
        (None, None) => true,
        _ => false,
    }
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
    fn named(&self, operation: &str, signs_in: &BTreeSet<String>) -> Named {
        let commands: BTreeSet<_> = (self.groups.iter().chain(&self.single))
            .filter(|command| command.operation == operation)
            .map(|command| command.name.clone())
            .collect();
        let bindings = self.bindings(operation);
        let mut sources = bindings.values().map(openbindings::Binding::source_key);
        Named {
            operation: operation.to_owned(),
            commands: commands.into_iter().collect(),
            signed_in: sources.any(|source| signs_in.contains(&*source)),
        }
    }
}

/// Compares two versions. `stored` says what is stored for a source of
/// either, as far as the runtime can tell.
pub(crate) fn review(
    old: &Version,
    new: &Version,
    stored: impl Fn(&Source) -> Option<Option<Stored>>,
) -> Review {
    let (mut fates, mut sign_ins) = (BTreeMap::new(), vec![]);
    let stored = |source: &Source| {
        let mut found = stored(source);
        if let Some(Some(stored)) = &mut found {
            // A choice for another operation is followed by no call.
            let is = |key: &String| new.document.operations().iter().any(|it| it.key() == *key);
            stored.chosen.retain(|key, _| is(key));
        }
        found
    };
    let reach = |version: &Version, key: &str| version.reach.get(key).cloned().unwrap_or_default();
    for source in old.document.sources().into_iter().flatten() {
        let key = source.key();
        let (before, now) = (reach(old, key), reach(new, key));
        let is = new.document.source(key);
        let found = stored(&source);
        let held = found.as_ref().and_then(Option::as_ref);
        let fate = fate((&source, &before), is.as_ref().map(|is| (is, &now)), held);
        fates.insert(key.to_owned(), fate);
        if found != Some(None) {
            sign_ins.push(SignIn {
                source: key.to_owned(),
                fate,
                usable: usable(&before, &now, held),
                resent: resent(&before, &now, held),
                stored: found.flatten(),
            });
        }
    }
    for source in new.document.sources().into_iter().flatten() {
        let key = source.key();
        if sign_ins.iter().any(|sign_in| sign_in.source == key) {
            continue;
        }
        let found = stored(&source);
        let held = found.as_ref().and_then(Option::as_ref);
        if found != Some(None) {
            let (before, now) = (reach(old, key), reach(new, key));
            sign_ins.push(SignIn {
                source: key.to_owned(),
                fate: Fate::Again,
                usable: usable(&before, &now, held),
                resent: resent(&before, &now, held),
                stored: found.flatten(),
            });
        }
    }
    let same_source = |key: &str| fates.get(key) == Some(&Fate::Same);
    let signs_in: BTreeSet<_> = (sign_ins.iter())
        .filter(|sign_in| match sign_in.usable {
            Usable::Used { .. } | Usable::Untold => sign_in.fate.kept(),
            _ => sign_in.fate == Fate::Same,
        })
        .map(|sign_in| sign_in.source.clone())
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
    review.moved.sort_by_key(|moved| !moved.is.signed_in);
    review.changed.sort_by_key(|changed| !changed.is.signed_in);
    review.unavailable.sort_by_key(|one| !one.before);
    review.sign_ins = sign_ins;
    review
}

/// The names that led to an operation and lead to one that does not say it
/// is the same.
fn moved(old: &Version, new: &Version, signs_in: &BTreeSet<String>) -> Vec<Moved> {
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
) -> (Vec<Binding>, Vec<String>) {
    let (mut bindings, mut sources) = (vec![], BTreeSet::new());
    for key in before.keys().chain(now.keys()).collect::<BTreeSet<_>>() {
        let (was, is) = (before.get(key), now.get(key));
        if let (Some(was), Some(is)) = (was, is) {
            // The operation it is for may only have another key.
            let of_no_call = |part: &String| matches!(&**part, "operation" | "description");
            if (differing(was.value(), is.value()).iter()).all(of_no_call) {
                let source = is.source_key();
                if !same_source(&source) {
                    sources.insert(source.into_owned());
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
    (bindings, sources.into_iter().collect())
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
    use crate::kinds::{Address, Sent};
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
        let given = names
            .iter()
            .map(|name| ((*name).to_owned(), set(&["https://a.test"])));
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
            signed_in,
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
        let same = SignIn {
            source: "api".into(),
            fate: Fate::Same,
            stored: Some(given(&["key"])),
            usable: Usable::Used { but: set(&[]) },
            resent: vec![],
        };
        assert_eq!(review.sign_ins, [same]);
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
        assert!(changed.is.signed_in && changed.sources.is_empty());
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
            (&*list.is.operation, &*list.sources),
            ("listTasks", &["api".to_owned()][..])
        );
        assert!(list.is.signed_in && list.bindings.is_empty());
        assert_eq!((&*add.is.operation, add.is.signed_in), ("addTask", false));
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

    #[test]
    fn a_sign_in_goes_on_only_where_it_cannot_go_elsewhere() {
        let change = |value, reach| sign_in(value, reach, &given(&["key"])).fate;
        assert_eq!(change(other(), sent(false)), Fate::Kept);
        assert_eq!(change(other(), sent(true)), Fate::InAddress);
        // One that the version before did not send counts where it is stored,
        // which it can be since a version before that.
        let more = || reach(&["https://a.test"], &[("key", false), ("more", true)]);
        assert_eq!(change(other(), more()), Fate::Kept);
        let fate = |stored: &Stored| sign_in(other(), more(), stored).fate;
        assert_eq!(fate(&given(&["more"])), Fate::InAddress);
        assert_eq!(fate(&Stored::default()), Fate::Untold);
        let untold = Reach {
            credentials: None,
            ..sent(false)
        };
        assert_eq!(change(other(), untold), Fate::Untold);
        let unbound = Reach {
            bound: false,
            ..sent(false)
        };
        assert_eq!(change(other(), unbound), Fate::Unbound);
        let kind = json!({"kind": "a.tool", "data": {"v": 1}});
        assert_eq!(change(kind, sent(false)), Fate::OtherKind);
        // The same data in other words is the same source, whatever its kind.
        let again = json!({"data": {"v": 1.0}, "kind": "a.http", "description": "x"});
        assert_eq!(change(again, Reach::default()), Fate::Same);
        // One that leaves the address goes on, and the review says so.
        let mut old = first();
        old["sources"]["api"]["data"]["v"] = 0.into();
        let (mut old, new) = (version(&old), version(&first()));
        old.reach.insert("api".into(), sent(true));
        let sign_in = &review(&old, &new, |_| Some(Some(given(&["key"])))).sign_ins[0];
        assert_eq!(sign_in.fate, Fate::Kept);
        let resent = Resent {
            credential: "key".into(),
            was: Some("address".into()),
            is: "header".into(),
        };
        assert_eq!(sign_in.resent, [resent]);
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
        assert!(review.changed.iter().all(|changed| !changed.is.signed_in));
        // Nothing is said of a source for which nothing is stored.
        let none = super::review(&version(&first()), &version(&first()), |_| Some(None));
        assert!(none.sign_ins.is_empty());
        let untold = super::review(&version(&first()), &version(&first()), |_| None);
        assert!(untold.sign_ins[0].stored.is_none());
    }

    /// One stored for what the source becomes stays with it, and how it is
    /// sent is told as for any other.
    #[test]
    fn a_sign_in_can_be_there_for_the_new_version() {
        let (old, mut later) = (version(&first()), first());
        later["sources"]["api"]["data"]["v"] = 2.into();
        let mut later = version(&later);
        let mut now = sent(false);
        let credentials = now.credentials.as_mut().unwrap();
        credentials.get_mut("key").unwrap().how = "other header".into();
        later.reach.insert("api".into(), now);
        let is = later.document.source("api").unwrap();
        let stored = |source: &Source| {
            let is = same(Some(source.value()), Some(is.value()));
            Some(is.then(|| given(&["key"])))
        };
        let found = review(&old, &later, stored);
        assert_eq!(found.sign_ins[0].fate, Fate::Again);
        assert_eq!(found.sign_ins[0].resent[0].is, "other header");
        assert!(found.changed.iter().all(|changed| changed.is.signed_in));
    }

    #[test]
    fn what_a_kept_sign_in_is_good_for_is_told() {
        let usable = |to: &[&str], credentials: &[(&str, bool)], stored: &[&str]| {
            let sign_in = sign_in(other(), reach(to, credentials), &given(stored));
            assert_eq!(sign_in.fate, Fate::Kept);
            sign_in.usable
        };
        let (a, b) = ("https://a.test", "https://b.test");
        let key = &[("key", false)];
        let used = |but: &[&str]| Usable::Used { but: set(but) };
        assert_eq!(usable(&[a], key, &["key"]), used(&[]));
        assert_eq!(usable(&[a, b], key, &["key"]), used(&[b]));
        let elsewhere = Usable::Elsewhere {
            held: set(&[a]),
            asked: set(&[b]),
        };
        assert_eq!(usable(&[b], key, &["key"]), elsewhere);
        let named = Usable::Named {
            held: set(&["key"]),
            asked: set(&["token"]),
        };
        assert_eq!(usable(&[a], &[("token", false)], &["key"]), named);
        assert_eq!(usable(&[a], &[], &["key"]), Usable::Unneeded);
        let mut unknown = sent(false);
        unknown
            .credentials
            .as_mut()
            .unwrap()
            .get_mut("key")
            .unwrap()
            .to = None;
        let untold = sign_in(other(), unknown, &given(&["key"]));
        assert_eq!(untold.usable, Usable::Untold);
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
