use crate::names::{folded, inert, members, nameable};
use crate::shape::{Node, Reader, Shape, Types};
use crate::value::{Fault, Word, like_an_option};
use crate::{Candidate, Entry, Input, Members, Opt, Read, Refusal, Takes, spellings};
use openbindings::{
    ConformantDocument, ExternalSchemas, JsonValue, NeverCancelled, Operation, PreparationLimits,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::iter::once;

/// Members in one option's path. A schema that contains itself has no longest path.
const DEPTH: usize = 32;
/// Schemas looked at for one help page or one press of the Tab key, over all its options.
pub(crate) const LISTING: usize = 100_000;

/// One operation as a command.
pub struct Command {
    /// Its line in the listing.
    pub entry: Entry,
    /// Why the input schema could not be read. Only `--input` can then give an input.
    pub unread: Option<String>,
    input: Option<Reader>,
    pub(crate) bare: bool,
}

/// One place in the input.
#[derive(Clone)]
pub(crate) struct Place {
    node: Node,
    /// The members on the way to it, as options spell them and as the document does.
    name: Vec<String>,
    exact: Vec<String>,
}
impl fmt::Debug for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.exact)
    }
}
impl Place {
    fn below(&self, name: &str, exact: &str, node: Node) -> Self {
        let add = |path: &[String], last: &str| {
            let last = once(last.to_owned());
            path.iter().cloned().chain(last).collect()
        };
        Self {
            node,
            name: add(&self.name, name),
            exact: add(&self.exact, exact),
        }
    }
}

impl Command {
    /// The operation with this exact key, at whatever path the host gives it. None if the
    /// document has no such operation. `callable` is as for [`Exposure`](crate::Exposure::new),
    /// and is asked about this operation only.
    pub fn new(
        document: &ConformantDocument,
        key: &str,
        limits: &PreparationLimits,
        callable: impl Fn(&Operation) -> Result<(), String>,
    ) -> Option<Self> {
        let operations = document.operations();
        let at = operations.iter().position(|o| o.key() == key)?;
        let operation = document.operation(key)?;
        let name = spellings(document).swap_remove(at);
        let entry = Entry::new(&operation, name, &callable);
        Some(Self::prepare(&operation, entry, limits))
    }
    pub(crate) fn prepare(operation: &Operation, entry: Entry, limits: &PreparationLimits) -> Self {
        let environment = operation
            .input()
            .map(|input| input.environment(&ExternalSchemas::default(), limits, &NeverCancelled));
        let (input, unread) = match environment.transpose() {
            Ok(environment) => (environment.map(Reader), None),
            Err(error) => (None, Some(error.to_string())),
        };
        let beyond = input.as_ref().is_some_and(|input| {
            let shape = input.shape(&input.root(), &mut { usize::MAX });
            shape.is_some_and(|shape| shape.beyond)
        });
        Self {
            entry,
            unread: unread.or(beyond.then(|| "it is too large".into())),
            input: input.filter(|_| !beyond),
            bare: false,
        }
    }
    /// As [`Exposure::bare_is_no_input`](crate::Exposure::bare_is_no_input), for this command.
    #[must_use]
    pub fn bare_is_no_input(mut self) -> Self {
        self.bare = true;
        self
    }

    /// What the command takes: at the top of its input, or below the option with this name.
    /// Each call looks the name up from the top and has a limit of its own. For the options below
    /// each option as well, use [`two_levels`](Self::two_levels).
    pub fn members(&self, below: Option<&str>) -> Members {
        self.listing(below, &mut { LISTING })
    }
    /// The same, and what each of those options has below it, in the same order. All of it
    /// together has one limit, and each part says for itself whether it was cut.
    pub fn two_levels(&self, below: Option<&str>) -> (Members, Vec<Members>) {
        let left = &mut { LISTING };
        let members = self.listing(below, left);
        let options = members.options.iter();
        let inner = options.map(|option| match option.members {
            true => self.below(option, left),
            false => Members::default(),
        });
        let inner = inner.collect();
        (members, inner)
    }
    pub(crate) fn listing(&self, below: Option<&str>, left: &mut usize) -> Members {
        let place = match below {
            None => self.top(),
            Some(name) => self.find(name),
        };
        place.map_or_else(Members::default, |place| self.list(&place, left))
    }
    /// What is below an option that was listed. Unlike a name, it need not be looked up.
    pub(crate) fn below(&self, option: &Opt, left: &mut usize) -> Members {
        self.list(&option.place, left)
    }
    fn list(&self, place: &Place, left: &mut usize) -> Members {
        let input = self.input.as_ref();
        input.map_or_else(Members::default, |input| list(input, place, left))
    }
    fn top(&self) -> Option<Place> {
        Some(Place {
            node: self.input.as_ref()?.root(),
            name: vec![],
            exact: vec![],
        })
    }
    /// The member that an option names. Each part can be spelled in either way.
    fn find(&self, name: &str) -> Option<Place> {
        let input = self.input.as_ref()?;
        let path: Vec<_> = name.split('.').collect();
        if path.len() > DEPTH {
            return None;
        }
        let mut place = self.top()?;
        for part in path {
            let top = place.name.is_empty();
            let shape = input.shape(&place.node, &mut { usize::MAX })?;
            if !shape.types.has(Types::OBJECT) {
                return None;
            }
            let names = members(&shape.members, top);
            let exact = shape.members.iter().position(|(exact, _)| exact == part);
            let at = exact.or_else(|| names.iter().position(|name| name == part))?;
            let (exact, node) = &shape.members[at];
            if !nameable(exact, top) {
                return None;
            }
            place = place.below(&names[at], exact, node.clone());
        }
        Some(place)
    }
    fn option(&self, name: &str) -> Option<(Place, Opt)> {
        let place = self.find(name)?;
        let option = option(self.input.as_ref()?, &place, false, &mut { usize::MAX })?;
        Some((place, option))
    }

    /// Read the words after the command's name or path. There may be none.
    pub fn read(&self, words: &[String]) -> Result<Read, Refusal> {
        let key = || self.entry.key.clone();
        match (self.input(words), &self.entry.unavailable) {
            (Ok(None), _) => Ok(Read::Help(key())),
            (_, Some(reason)) => Err(Refusal::Unavailable(reason.clone())),
            (Ok(Some(input)), None) => Ok(Read::Call(key(), input)),
            (Err(refusal), None) => Err(refusal),
        }
    }
    /// None when the words ask for help.
    fn input(&self, words: &[String]) -> Result<Option<Input>, Refusal> {
        let mut structured = vec![];
        let mut known: BTreeMap<&str, (Place, Opt)> = BTreeMap::new();
        let mut names = Names::default();
        let mut given = vec![];
        let mut after_switch = false;
        let mut at = 0;
        while let Some(word) = words.get(at) {
            at += 1;
            if word == "--help" || word == "-h" {
                return Ok(None);
            }
            let Some(rest) = word.strip_prefix("--").filter(|rest| !rest.is_empty()) else {
                let fits = (!after_switch).then(|| self.fitting(word, words));
                return Err(Refusal::Stray {
                    at,
                    after_switch,
                    fits: fits.flatten(),
                });
            };
            after_switch = false;
            let (name, attached) = match rest.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (rest, None),
            };
            let mut value = || {
                let word = attached.or_else(|| {
                    let word = words.get(at).map(String::as_str);
                    let word = word.filter(|word| !like_an_option(word))?;
                    at += 1;
                    Some(word)
                });
                word.ok_or_else(|| Refusal::NoValue(name.into()))
            };
            if name == "input" {
                structured.push(value()?.to_owned());
            } else {
                if !known.contains_key(name) {
                    let found = self.option(name).ok_or_else(|| self.no_option(name))?;
                    known.insert(name, found);
                }
                let (place, option) = &known[name];
                let word = match option.takes {
                    Takes::Boolean if !option.many => {
                        after_switch = attached.is_none();
                        attached.unwrap_or("true")
                    }
                    _ => value()?,
                };
                names.add(option)?;
                put(&mut given, &place.exact, option.value(word)?, option.many);
            }
            if let (Some(first), false) = (&names.first, structured.is_empty()) {
                return Err(Refusal::InputAlone(first.clone()));
            }
        }
        if !structured.is_empty() {
            return Ok(Some(Input::Structured(structured)));
        }
        if let Some(reason) = &self.unread {
            return Err(Refusal::Unread(reason.clone()));
        }
        let Some((input, top)) = self.input.as_ref().zip(self.top()) else {
            return Ok(Some(Input::None));
        };
        let mut missing = vec![];
        absent(input, &top, &given, &mut { LISTING }, &mut missing)?;
        if !missing.is_empty() {
            return Err(Refusal::Missing(missing));
        }
        let shape = input.shape(&top.node, &mut { usize::MAX });
        let object = shape.is_some_and(|shape| shape.types.only(Types::OBJECT));
        if given.is_empty() && (self.bare || !object) {
            return Ok(Some(Input::None));
        }
        let mut text = String::new();
        Given::Object(given).write(&mut text);
        let value = JsonValue::parse(text).map_err(|_| Refusal::Limit)?;
        Ok(Some(Input::Value(value)))
    }
    /// The one option that takes this word, of those that no other word names: a required one,
    /// or any where none of those is left.
    fn fitting(&self, word: &str, words: &[String]) -> Option<String> {
        let named = |option: &&Opt| {
            words.iter().any(|word| {
                let given = word.strip_prefix("--").unwrap_or_default();
                let given = given.split(['=', '.']).next();
                given == Some(&option.name) || given == Some(&option.exact)
            })
        };
        let members = self.members(None);
        if members.cut || words.iter().any(|word| word.starts_with("--input")) {
            return None;
        }
        let left: Vec<_> = members.options.iter().filter(|o| !named(o)).collect();
        let required = left.iter().any(|option| option.required);
        let listed = |option: &Opt| {
            option.choices.is_empty() || option.choices.iter().any(|choice| choice == word)
        };
        let mut fits = (left.iter()).filter(|option| {
            option.required == required && listed(option) && option.value(word).is_ok()
        });
        let one = fits.next()?;
        fits.next().is_none().then(|| one.name.clone())
    }
    fn no_option(&self, name: &str) -> Refusal {
        if let Some(reason) = &self.unread {
            return Refusal::Unread(reason.clone());
        }
        let mut near = vec![];
        if let Some((input, top)) = self.input.as_ref().zip(self.top()) {
            let wanted = folded(name);
            nearby(input, &top, &wanted, &mut { LISTING }, &mut near);
        }
        Refusal::Option(name.into(), near)
    }

    /// What can stand in place of the last word after the command's name or path. That word
    /// may be empty.
    pub fn complete(&self, words: &[String]) -> Vec<Candidate> {
        let mut found = self.candidates(words);
        found.retain(|candidate| match candidate.word.split_once('=') {
            Some((name, value)) if name.starts_with("--") => inert(name) && inert(value),
            _ => inert(&candidate.word),
        });
        found
    }
    fn candidates(&self, words: &[String]) -> Vec<Candidate> {
        let Some((partial, given)) = words.split_last() else {
            return vec![];
        };
        // The options given so far, and the one that waits for its value.
        let mut names = Names::default();
        let mut structured = false;
        let mut waiting = None;
        for word in given {
            if waiting.take().is_some() && !like_an_option(word) {
                continue;
            }
            let Some(rest) = word.strip_prefix("--") else {
                continue;
            };
            let name = rest.split('=').next().unwrap_or(rest);
            let option = self.option(name).map(|(_, option)| option);
            structured |= name == "input";
            let detached = option
                .as_ref()
                .map_or(name == "input", |o| o.many || o.takes != Takes::Boolean);
            if detached && !rest.contains('=') {
                waiting = Some(name);
            }
            if let Some(option) = option {
                // A repeated or overlapping option is for `read` to refuse.
                _ = names.add(&option);
            }
        }
        if let Some(name) = waiting
            && !partial.starts_with("--")
        {
            // Such a word is taken only when it is attached.
            let mut values = self.values(name, "", partial);
            values.retain(|value| !value.word.is_empty() && !like_an_option(&value.word));
            return values;
        }
        let rest = partial.strip_prefix("--");
        if let Some((name, value)) = rest.and_then(|rest| rest.split_once('=')) {
            return self.values(name, &format!("--{name}="), value);
        }
        let mut words = vec![];
        if !structured {
            // What is typed before the last dot stays as it is typed.
            let below = rest.and_then(|rest| Some(rest.rsplit_once('.')?.0));
            let (members, inner) = self.two_levels(below);
            let both = members.options.into_iter().zip(inner);
            for option in both.flat_map(|(option, inner)| once(option).chain(inner.options)) {
                if names.allow(&option) {
                    let word = |path: &str| {
                        let parts = below.map_or(0, |below| below.split('.').count());
                        let new = path.split('.').skip(parts);
                        let path: Vec<_> = below.into_iter().chain(new).collect();
                        format!("--{}", path.join("."))
                    };
                    let mut both = [word(&option.name), word(&option.exact)].into_iter();
                    let word = both.find(|word| word.starts_with(partial.as_str()));
                    words.extend(word.map(|word| Candidate {
                        word,
                        description: option.description,
                    }));
                }
            }
        }
        let host = ["--input", "--help"].into_iter();
        let host = host.filter(|word| *word == "--help" || names.first.is_none());
        words.extend(
            host.filter(|word| word.starts_with(partial.as_str()))
                .map(|word| Candidate {
                    word: word.into(),
                    description: None,
                }),
        );
        words
    }
    fn values(&self, name: &str, before: &str, partial: &str) -> Vec<Candidate> {
        let choices = self.option(name).map(|(_, option)| option.choices);
        let choices = choices.into_iter().flatten();
        choices
            .filter(|choice| choice.starts_with(partial))
            .map(|choice| Candidate {
                word: format!("{before}{choice}"),
                description: None,
            })
            .collect()
    }
}

/// The options given so far, which may not give one member twice.
#[derive(Default)]
struct Names {
    first: Option<String>,
    all: BTreeSet<String>,
}
impl Names {
    /// An option that gives the same as this one: itself, one above it or one below it.
    fn clash(&self, option: &Opt) -> Option<Refusal> {
        let name = &option.name;
        if self.all.contains(name) && !option.many {
            return Some(Refusal::Again(name.clone()));
        }
        let mut above = name.match_indices('.').map(|(at, _)| &name[..at]);
        if let Some(above) = above.find(|above| self.all.contains(*above)) {
            return Some(Refusal::Overlap(above.into(), name.clone()));
        }
        let start = format!("{name}.");
        let below = self.all.range(start.clone()..).next();
        let below = below.filter(|below| below.starts_with(&start))?;
        Some(Refusal::Overlap(name.clone(), below.clone()))
    }
    fn allow(&self, option: &Opt) -> bool {
        self.clash(option).is_none()
    }
    fn add(&mut self, option: &Opt) -> Result<(), Refusal> {
        self.clash(option).map_or(Ok(()), Err)?;
        self.first.get_or_insert_with(|| option.name.clone());
        self.all.insert(option.name.clone());
        Ok(())
    }
}

fn list(input: &Reader, place: &Place, left: &mut usize) -> Members {
    let mut listed = Members::default();
    let top = place.name.is_empty();
    let Some(shape) = input.shape(&place.node, left) else {
        listed.cut = true;
        return listed;
    };
    if !shape.types.has(Types::OBJECT) {
        return listed;
    }
    for name in &shape.required {
        if !shape.members.iter().any(|(n, _)| n == name) {
            listed.others.push((name.clone(), true));
        }
    }
    let names = members(&shape.members, top);
    for ((exact, node), name) in shape.members.iter().zip(names) {
        let required = shape.required.contains(exact);
        if !nameable(exact, top) {
            listed.others.push((exact.clone(), required));
            continue;
        }
        let option = match place.name.len() < DEPTH {
            true => option(
                input,
                &place.below(&name, exact, node.clone()),
                required,
                left,
            ),
            false => None,
        };
        match option {
            Some(option) => listed.options.push(option),
            None => listed.cut = true,
        }
    }
    listed
}

fn option(input: &Reader, place: &Place, required: bool, left: &mut usize) -> Option<Opt> {
    let shape = input.shape(&place.node, left)?;
    let many = shape.types.only(Types::ARRAY) && !shape.tuple;
    // What one word gives.
    let one = match &shape.items {
        _ if !many => shape.clone(),
        Some(items) => input.shape(items, left)?,
        None => Shape::unknown(),
    };
    let word = Word::of(&one);
    let mut choices: Vec<_> = match (one.choices, one.texts) {
        (Some(all), _) => all.iter().filter_map(|value| word.word(value)).collect(),
        (None, texts) => texts
            .into_iter()
            .flatten()
            .filter_map(|text| word.word(&JsonValue::string(&text).ok()?))
            .collect(),
    };
    if word.takes == Takes::Boolean && choices.is_empty() {
        choices = vec!["true".into(), "false".into()];
    }
    let below = place.name.len() < DEPTH && shape.types.has(Types::OBJECT);
    Some(Opt {
        name: place.name.join("."),
        exact: place.exact.join("."),
        takes: word.takes,
        many,
        required,
        members: below && !shape.members.is_empty(),
        kinds: word.kinds.clone(),
        choices,
        description: shape.description,
        format: shape.format,
        default: shape.default,
        deprecated: shape.deprecated,
        word,
        place: place.clone(),
    })
}
impl Opt {
    fn value(&self, word: &str) -> Result<JsonValue, Refusal> {
        let name = || self.name.clone();
        self.word.read(word).map_err(|fault| match fault {
            Fault::Not => Refusal::Value(name(), self.takes, self.kinds.clone()),
            Fault::Quotes => Refusal::Quotes(name()),
            Fault::Two => Refusal::Two {
                option: name(),
                member: self.exact.rsplit('.').next().unwrap_or_default().into(),
                kinds: self.kinds.clone(),
                many: self.many,
            },
        })
    }
}

/// The required members that `given`, the object at a place, does not have.
fn absent(
    input: &Reader,
    place: &Place,
    given: &[(String, Given)],
    left: &mut usize,
    missing: &mut Vec<String>,
) -> Result<(), Refusal> {
    let shape = input.shape(&place.node, &mut { usize::MAX });
    let Some(shape) = shape.filter(|shape| shape.types.has(Types::OBJECT)) else {
        return Ok(());
    };
    let top = place.name.is_empty();
    let names = members(&shape.members, top);
    let below = |exact: &str| {
        let at = shape.members.iter().position(|(n, _)| n == exact)?;
        let node = shape.members[at].1.clone();
        nameable(exact, top).then(|| place.below(&names[at], exact, node))
    };
    for name in &shape.required {
        if given.iter().any(|(n, _)| n == name) {
            continue;
        }
        let member = below(name).ok_or_else(|| Refusal::NoOption(name.clone()))?;
        // The required members inside it say more than it does.
        let inner = input.shape(&member.node, left);
        let inner = inner.filter(|inner| inner.types.only(Types::OBJECT));
        let inner = inner.and_then(|inner| {
            let names = members(&inner.members, false);
            let name = |exact: &String| {
                let at = inner.members.iter().position(|(n, _)| n == exact)?;
                nameable(exact, false).then(|| format!("{}.{}", member.name.join("."), names[at]))
            };
            inner.required.iter().map(name).collect::<Option<Vec<_>>>()
        });
        match inner.filter(|inner| !inner.is_empty()) {
            Some(inner) => missing.extend(inner),
            None => missing.push(member.name.join(".")),
        }
    }
    for (name, value) in given {
        if let (Given::Object(inner), Some(member)) = (value, below(name)) {
            absent(input, &member, inner, left, missing)?;
        }
    }
    Ok(())
}

/// The options whose path, without what is easy to get wrong, is `rest`.
fn nearby(input: &Reader, place: &Place, rest: &str, left: &mut usize, near: &mut Vec<String>) {
    let shape = input.shape(&place.node, left);
    let Some(shape) = shape.filter(|shape| shape.types.has(Types::OBJECT)) else {
        return;
    };
    let top = place.name.is_empty();
    let names = members(&shape.members, top);
    for ((exact, node), name) in shape.members.iter().zip(names) {
        let own = folded(exact);
        let after = rest.strip_prefix(&own).filter(|_| !own.is_empty());
        let Some(after) = after.filter(|_| nameable(exact, top) && near.len() < 3) else {
            continue;
        };
        let member = place.below(&name, exact, node.clone());
        if after.is_empty() {
            near.push(member.name.join("."));
        } else if member.name.len() < DEPTH {
            nearby(input, &member, after, left, near);
        }
    }
}

/// The part of an input given so far.
enum Given {
    Value(JsonValue),
    Items(Vec<JsonValue>),
    Object(Vec<(String, Given)>),
}
impl Given {
    fn write(&self, out: &mut String) {
        match self {
            Self::Value(value) => out.push_str(&value.text()),
            Self::Items(items) => {
                out.push('[');
                for (at, item) in items.iter().enumerate() {
                    out.push_str(if at > 0 { "," } else { "" });
                    out.push_str(&item.text());
                }
                out.push(']');
            }
            Self::Object(members) => {
                out.push('{');
                for (at, (name, given)) in members.iter().enumerate() {
                    let name = JsonValue::string(name).expect("a name from the document");
                    out.push_str(if at > 0 { "," } else { "" });
                    out.push_str(&name.text());
                    out.push(':');
                    given.write(out);
                }
                out.push('}');
            }
        }
    }
}
/// Put a value at a member. [`Names`] has made sure that nothing is there but earlier items.
fn put(members: &mut Vec<(String, Given)>, path: &[String], value: JsonValue, many: bool) {
    let Some((member, rest)) = path.split_first() else {
        return;
    };
    let at = members.iter().position(|(name, _)| name == member);
    let at = at.unwrap_or_else(|| {
        let empty = match (rest.is_empty(), many) {
            (true, true) => Given::Items(vec![]),
            (true, false) => Given::Value(value.clone()),
            (false, _) => Given::Object(vec![]),
        };
        members.push((member.clone(), empty));
        members.len() - 1
    });
    match &mut members[at].1 {
        Given::Value(_) => {}
        Given::Items(items) => items.push(value),
        Given::Object(inner) => put(inner, rest, value, many),
    }
}

#[cfg(test)]
mod tests {
    use crate::{Command, shape::STEPS};
    use openbindings::{PreparationLimits, validate_document};

    fn wide(members: usize) -> Command {
        let all: Vec<_> = (0..members)
            .map(|n| format!(r##""m{n}":{{"$ref":"#/schemas/S"}}"##))
            .collect();
        let text = format!(
            r##"{{"openbindings":"0.2.0","operations":{{"op":{{"input":{{"type":"object","properties":{{{}}}}}}}}},
                "schemas":{{"S":{{"type":"object","properties":{{"a":{{}}}}}}}},
                "sources":{{"s":{{"kind":"x@1"}}}},"bindings":{{"b":{{"operation":"op","source":"s"}}}}}}"##,
            all.join(",")
        );
        let document = validate_document(text.as_bytes()).unwrap();
        let document = document.conformant().unwrap();
        Command::new(&document, "op", &PreparationLimits::default(), |_| Ok(())).unwrap()
    }

    #[test]
    fn a_wide_object_is_read_once_and_not_once_for_each_member() {
        for members in [1_000, 2_000, 4_000] {
            let command = wide(members);
            STEPS.set(0);
            // Each member, and the one below it, with --input and --help.
            assert_eq!(command.complete(&[String::new()]).len(), 2 * members + 2);
            assert!(
                STEPS.get() <= 10 * members,
                "Tab took {} steps",
                STEPS.get()
            );
            STEPS.set(0);
            let (top, inner) = command.two_levels(None);
            assert_eq!((top.options.len(), inner.len()), (members, members));
            assert!(!top.cut && inner.iter().all(|m| m.options.len() == 1 && !m.cut));
            assert!(
                STEPS.get() <= 10 * members,
                "help took {} steps",
                STEPS.get()
            );
        }
    }
}
