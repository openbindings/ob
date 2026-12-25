//! The commands as an interface document of their own, for callers that have only that.
use crate::usage::{quoted, untakeable};
use crate::{EXACT, EXACT_HELP, Entry, Exposure, Input, Read};
use openbindings::{
    ConformantDocument, JsonValue, Reference, ReferenceReport, ReferenceResolution,
    validate_document_with_limits,
};
use std::collections::{BTreeMap, BTreeSet};

/// The kind of the described source: a program with a Usage file.
const KIND: &str = "local.usage-7.7.r1";
const SOURCE: &str = "program";
/// What an operation tells its callers. Anything else can be the supplier's own.
const TOLD: [&str; 7] = [
    "description",
    "deprecated",
    "tags",
    "aliases",
    "input",
    "output",
    "examples",
];
/// What a described call gives after the command's name. It takes any JSON value as it is.
const OPTION: &str = "flag \"--input <json>\" help=\"The whole input, as JSON\"\n";
/// One line of JSON for each output, as [`compact`](crate::compact) writes it.
const FRAMING: &str = r#""stdinFraming":"json","stdoutFraming":"jsonl""#;
/// The caller's whole value is `$$`. Below a group the call also has [`EXACT`].
const GIVEN: &str = r#"$exists($$) ? {"flags":{"input":"-"},"stdin":$$} : "#;
const GIVEN_EXACT: &str = r#"$exists($$) ? {"flags":{"exact":true,"input":"-"},"stdin":$$} : "#;
/// Without words the command calls with no input too, so this says what was asked.
const NOTHING: &str = "{}";
const NOTHING_EXACT: &str = r#"{"flags":{"exact":true}}"#;
/// Without words the command would refuse, or make an empty object of it. So the call is
/// refused before the program starts.
const REFUSED: &str = r#"$error("this command needs an input")"#;

/// Where the host has put commands of the document.
#[derive(Clone, Copy, Debug)]
pub struct Mount<'a> {
    /// The words after the program's name. None at all where they are the program's own commands.
    pub words: &'a [String],
    /// The exact key or an alias of the one operation that these words call. Without it, every
    /// operation has a command below them.
    pub operation: Option<&'a str>,
}

/// What callers are given.
#[derive(Clone, Debug)]
pub struct Description {
    /// An interface document with the operations as callers may see them, bound to the commands.
    pub document: ConformantDocument,
    /// Each command that it names, as the words after the program's name, and the exact key of
    /// the operation that it calls. Below a group, a call has [`EXACT`] before the last word.
    pub commands: BTreeMap<Vec<String>, String>,
    /// What callers are not told, a line for each, with text of the document in it.
    pub left_out: Vec<String>,
}

impl Exposure {
    /// Describe the commands at these places to callers that have nothing but the result.
    /// `program` is the name that callers start, not a path.
    ///
    /// A command of a group is named by the operation's exact key, and called with [`EXACT`]. So it
    /// never becomes the spelling of an operation that comes later. What cannot be told is left
    /// out and named. The error says why callers can be told nothing at all, such as two operations
    /// that have one command.
    pub fn describe(&self, program: &str, mounts: &[Mount<'_>]) -> Result<Description, String> {
        if program.is_empty() || program.contains(['/', '\\']) {
            return Err(format!("{program:?} is not the name of a program"));
        }
        let uses = Uses::read(&self.document)?;
        let mut commands = BTreeMap::new();
        let (mut left_out, mut exact) = (vec![], BTreeSet::new());
        let groups = mounts.iter().filter(|mount| mount.operation.is_none());
        let groups: BTreeSet<_> = groups.map(|mount| mount.words).collect();
        for (above, group) in groups.iter().zip(groups.iter().skip(1)) {
            // A binding could not say which of the two its option is for.
            if group.starts_with(above) {
                return Err(format!("the group {group:?} is below the group {above:?}"));
            }
        }
        for mount in mounts {
            if let Some(word) = mount.words.iter().find(|word| untakeable(word)) {
                return Err(format!("a binding cannot name the word {word:?}"));
            }
            let entries = match mount.operation {
                None => self.entries(),
                Some(key) => {
                    let now = self.document.operation_identified_by(key);
                    let is = |entry: &Entry| now.as_ref().is_some_and(|now| now.key() == entry.key);
                    let Some(at) = self.entries.iter().position(is) else {
                        // A later document can lack it. The other places still work.
                        let words = mount.words.iter().map(String::as_str);
                        let place: Vec<_> = std::iter::once(program).chain(words).collect();
                        let place = place.join(" ");
                        left_out.push(format!("{place}: there is no operation {key:?}"));
                        continue;
                    };
                    &self.entries[at..=at]
                }
            };
            for entry in entries {
                let below = mount.operation.is_none().then(|| entry.key.clone());
                if let Some(why) = self.untold(entry, below.is_some(), &uses) {
                    left_out.push(format!("{}: {why}", entry.key));
                    continue;
                }
                let group = below.is_some();
                let words: Vec<_> = mount.words.iter().cloned().chain(below).collect();
                if group {
                    exact.insert(words.clone());
                }
                if commands.insert(words.clone(), entry.key.clone()).is_some() {
                    return Err(format!("two operations have the command {words:?}"));
                }
            }
        }
        // In this order, whatever starts with a command's words comes right after it.
        for (words, next) in commands.keys().zip(commands.keys().skip(1)) {
            if next.starts_with(words) {
                return Err(format!(
                    "the command {next:?} is below the command {words:?}"
                ));
            }
        }
        let told: BTreeSet<&str> = commands.values().map(String::as_str).collect();
        left_out.extend(self.extensions(&told));
        let text = self.text(program, &commands, &exact, &told, &uses);
        let limits = self.document.document().limits();
        let checked = validate_document_with_limits(text, limits).map_err(|why| why.to_string())?;
        let document = checked
            .conformant()
            .ok_or("the description is not a conformant document, or is too large")?;
        Ok(Description {
            document,
            commands,
            left_out,
        })
    }

    /// Why callers cannot be told of this operation. `named` is whether its key is a command.
    fn untold(&self, entry: &Entry, named: bool, uses: &Uses) -> Option<String> {
        if let Some(why) = &entry.unavailable {
            return Some(format!("cannot be called: {why}"));
        }
        if named && untakeable(&entry.key) {
            return Some("a binding could not name this command".into());
        }
        let at = format!("/operations/{}", token(&entry.key));
        let own = self.document.value().at(&at).map(|own| own.text());
        let operation = self.document.operation(&entry.key)?;
        if own != Some(operation.value().text()) {
            return Some("it is in the document by reference only".into());
        }
        uses.outside(&at)
            .map(|target| format!("its schemas use {target}, which a copy would lack"))
    }

    /// Members that callers are not told, and how often each was there.
    fn extensions(&self, told: &BTreeSet<&str>) -> Vec<String> {
        let mut found: BTreeMap<String, usize> = BTreeMap::new();
        for operation in told.iter().filter_map(|key| self.document.operation(key)) {
            for member in operation.value().members().into_iter().flatten() {
                let name = member.name.as_str().unwrap_or_default().into_owned();
                if !TOLD.contains(&&*name) {
                    *found.entry(name).or_default() += 1;
                }
            }
        }
        found
            .into_iter()
            .map(|(name, count)| format!("the member {name}, in {count} of the operations"))
            .collect()
    }

    fn text(
        &self,
        program: &str,
        commands: &BTreeMap<Vec<String>, String>,
        exact: &BTreeSet<Vec<String>>,
        told: &BTreeSet<&str>,
        uses: &Uses,
    ) -> String {
        let value = self.document.value();
        let copy = |above: &str, name: &str| {
            let text = value.at(&format!("{above}/{}", token(name)))?.text();
            Some((name.to_owned(), text.into_owned()))
        };
        let top = ["openbindings", "name", "version", "description"];
        let mut parts: Vec<_> = top.iter().filter_map(|name| copy("", name)).collect();

        let operations = told.iter().map(|key| {
            let above = format!("/operations/{}", token(key));
            let members = TOLD.iter().filter_map(|name| copy(&above, name));
            ((*key).to_owned(), object(members))
        });
        parts.push(("operations".into(), object(operations)));
        let used = uses.of(told.iter().map(|key| format!("/operations/{}", token(key))));
        if !used.is_empty() {
            let schemas = used.iter().filter_map(|name| copy("/schemas", name));
            parts.push(("schemas".into(), object(schemas)));
        }

        let groups = exact.iter().filter_map(|words| words.split_last());
        let groups = groups.map(|(_, above)| above).collect();
        let file = json(&file(program, commands.keys(), &groups));
        let source = format!(r#"{{"kind":{},"data":{{"document":{file}}}}}"#, json(KIND));
        parts.push(("sources".into(), object([(SOURCE.to_owned(), source)])));
        let silent: BTreeMap<_, _> = told.iter().map(|key| (*key, self.silent(key))).collect();
        let bindings = commands.iter().map(|(words, key)| {
            // Only a list can name a command whose own name holds a space.
            let command = match words.iter().any(|word| word.contains(' ')) {
                true => format!(
                    "[{}]",
                    words.iter().map(|w| json(w)).collect::<Vec<_>>().join(",")
                ),
                false => json(&words.join(" ")),
            };
            let named = match words.is_empty() {
                true => String::new(),
                false => format!(r#""command":{command},"#),
            };
            let (given, nothing) = match exact.contains(words) {
                true => (GIVEN_EXACT, NOTHING_EXACT),
                false => (GIVEN, NOTHING),
            };
            let absent = if silent[&**key] { nothing } else { REFUSED };
            let input = json(&format!("{given}{absent}"));
            let data = format!(r#"{{{named}{FRAMING},"input":{input}}}"#);
            let operation = json(key);
            let binding =
                format!(r#"{{"operation":{operation},"source":"{SOURCE}","data":{data}}}"#);
            let name = words.iter().fold(program.to_owned(), |name, word| {
                // So that no two commands have one name.
                match word.contains(' ') || word.starts_with('"') {
                    true => format!("{name} {}", quoted(word)),
                    false => format!("{name} {word}"),
                }
            });
            (name, binding)
        });
        parts.push(("bindings".into(), object(bindings)));
        object(parts)
    }

    /// Whether the command can be called without an input. It says itself what its words mean
    /// without one, so the two cannot disagree.
    fn silent(&self, key: &str) -> bool {
        let read = self.exact(key).map(|command| command.read(&[]));
        matches!(read, Some(Ok(Read::Call(_, Input::None))))
    }
}

/// Of the commands that callers were told of, those that now lead to something else. `now` says
/// where the host's own routing takes a command, and gives None where nothing is. Such a command
/// is not among them, since its callers are told that there is none.
///
/// A target must tell apart whatever callers must not mix up: the operation's exact key, and
/// which application has it. What to do about a command found here is for the host to decide.
pub fn reused<T: PartialEq>(
    before: &BTreeMap<Vec<String>, T>,
    now: impl Fn(&[String]) -> Option<T>,
) -> Vec<&[String]> {
    let other = |(words, was): &(&Vec<String>, &T)| now(words).is_some_and(|is| is != **was);
    let found = before.iter().filter(other);
    found.map(|(words, _)| &words[..]).collect()
}

/// The Usage file. The commands are in order, and none is below another.
fn file<'a>(
    program: &str,
    commands: impl Iterator<Item = &'a Vec<String>>,
    groups: &BTreeSet<&[String]>,
) -> String {
    let option = |above: &[String]| match groups.contains(above) {
        true => format!("flag {} help={}\n", quoted(EXACT), quoted(EXACT_HELP)),
        false => String::new(),
    };
    let mut text = format!("min_usage_version \"7.7.0\"\nbin {}\n", quoted(program));
    text += &option(&[]);
    let mut open: &[String] = &[];
    for words in commands {
        let Some((last, above)) = words.split_last() else {
            text += OPTION;
            continue;
        };
        let shared = open.iter().zip(above).take_while(|(a, b)| a == b).count();
        text += &"}\n".repeat(open.len() - shared);
        for at in shared..above.len() {
            let word = quoted(&above[at]);
            text += &format!("cmd {word} subcommand_required=#true {{\n");
            text += &option(&above[..=at]);
        }
        text += &format!("cmd {} {{\n{OPTION}}}\n", quoted(last));
        open = above;
    }
    text + &"}\n".repeat(open.len())
}

fn json(text: &str) -> String {
    let value = JsonValue::string(text).expect("text that a document held or this crate wrote");
    value.text().into_owned()
}
/// An object of values that are JSON text already.
fn object(members: impl IntoIterator<Item = (String, String)>) -> String {
    let members = members.into_iter();
    let members: Vec<_> = members.map(|(k, v)| format!("{}:{v}", json(&k))).collect();
    format!("{{{}}}", members.join(","))
}
/// A name as one part of a JSON Pointer.
fn token(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

/// What the document's references lead to, as the SDK reads them.
struct Uses(BTreeMap<String, Result<String, String>>);
impl Uses {
    /// The place of each reference, with the shared schema that it is in, or its own words where
    /// a copy of the shared schemas would not have its target.
    fn read(document: &ConformantDocument) -> Result<Self, String> {
        let ReferenceReport::Complete { references } = document.document().references() else {
            return Err("the document's references cannot all be read".into());
        };
        let found = references.into_iter().map(|reference| {
            let Reference {
                location,
                spelling,
                resolution,
                ..
            } = reference;
            let target = match &resolution {
                ReferenceResolution::Located {
                    target,
                    dynamic_lookup: false,
                } if target.retrieval_uri.is_none() => target.pointer.as_str(),
                _ => None,
            };
            let shared = target.and_then(|target| target.strip_prefix("/schemas/"));
            let shared = shared.and_then(|rest| rest.split('/').next());
            let name = shared.map(|name| name.replace("~1", "/").replace("~0", "~"));
            let other = || spelling.unwrap_or_else(|| "another document".into());
            (location.pointer.to_string(), name.ok_or_else(other))
        });
        Ok(Self(found.collect()))
    }
    fn below<'a>(
        &'a self,
        place: &str,
    ) -> impl Iterator<Item = &'a Result<String, String>> + use<'a> {
        let prefix = format!("{place}/");
        let found = self.0.range(prefix.clone()..);
        found
            .take_while(move |(at, _)| at.starts_with(&prefix))
            .map(|(_, leads)| leads)
    }
    /// The shared schemas that these places need, with those that they need in turn.
    fn of(&self, places: impl Iterator<Item = String>) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        let mut ahead: Vec<_> = places.collect();
        while let Some(place) = ahead.pop() {
            for name in self.below(&place).flatten() {
                if found.insert(name.clone()) {
                    ahead.push(format!("/schemas/{}", token(name)));
                }
            }
        }
        found
    }
    /// Something that this place needs and a copy would not have.
    fn outside(&self, place: &str) -> Option<&String> {
        let used = self.of([place.to_owned()].into_iter());
        let places = used.iter().map(|name| format!("/schemas/{}", token(name)));
        let mut leads = places
            .chain([place.to_owned()])
            .flat_map(|place| self.below(&place));
        leads.find_map(|leads| leads.as_ref().err())
    }
}
