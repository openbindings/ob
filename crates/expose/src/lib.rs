//! The operations of an OpenBindings interface document as commands of a command line.
//!
//! [`Exposure`] lists the commands. [`Command`] gives what a help page and completion need, and
//! [`Exposure::read`] turns words into an operation key and an input. All of it comes from the
//! document, so help, completion and calls cannot disagree.
//!
//! - A command's name is the operation's key, exactly, or one of its aliases.
//! - An option's name is the path to a member of the input, joined by dots: `--payload.title`.
//!   It depends on nothing else in the document. There are no positional arguments, since a
//!   schema gives its members no order.
//! - The schema decides how a word becomes a value, never the word. Where it leaves more than
//!   one reading, the word is JSON.
//! - `--input` gives the whole input as structured values, and stands alone. A value that no
//!   option can express can be given there.
//! - After a command's name, only `--help`, `-h` and `--input` belong to the host. It takes its
//!   own options before that name, so it can add some without changing any command.
//!
//! Words are read as Usage 7.7.0 describes, with `unknown_flags "error"`,
//! `args_override_self #false` and `bool_value` on switches.
//!
//! This crate reads no file, calls nothing, prints nothing and checks no value against a schema.
//!
//! Private to the ob workspace (`publish = false`), not an API commitment.
#![warn(missing_docs)]
mod shape;
mod usage;

pub use usage::Usage;

use openbindings::{
    Binding, ConformantDocument, ExternalSchemas, JsonKind, JsonValue, NeverCancelled, Operation,
    PreparationLimits,
};
use shape::{Node, Reader, Shape, Types};
use std::fmt;

/// Names a member at the top of an input cannot have as an option.
const HOST: [&str; 2] = ["help", "input"];
/// Members in one option's path. A schema that contains itself has no longest path.
const DEPTH: usize = 32;

/// The commands of one document.
pub struct Exposure {
    document: ConformantDocument,
    limits: PreparationLimits,
    entries: Vec<Entry>,
}

/// One line of a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The operation's key.
    pub name: String,
    /// Other names that select it.
    pub aliases: Vec<String>,
    /// The operation's description, whole.
    pub description: Option<String>,
    /// The operation's tags, which are labels for grouping a listing.
    pub tags: Vec<String>,
    /// Whether the author recommends moving away from it.
    pub deprecated: bool,
    /// Why it cannot be called here, if it cannot.
    pub unavailable: Option<String>,
}

/// One command.
pub struct Command {
    /// Its line in the listing.
    pub entry: Entry,
    /// Why the input schema could not be read. Only `--input` can then give an input.
    pub unread: Option<String>,
    input: Option<Reader>,
}

/// What a command takes at one place in its input.
#[derive(Clone, Debug, Default)]
pub struct Members {
    /// The members that have an option.
    pub options: Vec<Opt>,
    /// The members that have none, because of their names, and whether they are required.
    /// The option above, or `--input`, can give them.
    pub others: Vec<(String, bool)>,
}

/// An option.
#[derive(Clone, Debug)]
pub struct Opt {
    /// Its name, without the leading `--`.
    pub name: String,
    /// How a word becomes its value.
    pub takes: Takes,
    /// Whether it takes one item for each time it is given.
    pub many: bool,
    /// Whether an input that has the object around it must have this too.
    pub required: bool,
    /// Whether [`Command::members`] lists options below it, which are used in its place.
    pub members: bool,
    /// The JSON types that the schema admits for what one word gives: the member, or one item
    /// of it. Only an option that takes JSON can give null.
    pub kinds: Vec<JsonKind>,
    /// Every value the schema lists, as words. A suggestion: other words are not refused.
    pub choices: Vec<String>,
    /// The schema's description.
    pub description: Option<String>,
    /// The schema's `format`, such as `date-time` or `password`.
    pub format: Option<String>,
    /// The schema's `default`, which is never sent.
    pub default: Option<JsonValue>,
    /// Whether the schema marks it deprecated.
    pub deprecated: bool,
}

/// How a word becomes a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Takes {
    /// The word is the text.
    Text,
    /// The word is a JSON number, kept digit for digit.
    Number,
    /// `true` or `false`. Unless it is given once per item, the option alone means true, and
    /// a value is attached: `--draft=false`.
    Boolean,
    /// The word is one JSON value.
    Json,
}

/// What the words ask for.
#[derive(Clone, Debug)]
pub enum Read {
    /// The help of the operation with this key.
    Help(String),
    /// A call of the operation with this key.
    Call(String, Input),
}

/// The input of a call.
#[derive(Clone, Debug)]
pub enum Input {
    /// No input value.
    None,
    /// One value, built from options.
    Value(JsonValue),
    /// The words given to `--input`, in order, for the host to read.
    Structured(Vec<String>),
}

/// Why the words are no call. It never holds a value that was given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No word, or one that names no operation.
    Command(Option<String>),
    /// The operation cannot be called here.
    Unavailable(String),
    /// The input schema could not be read, so only `--input` can give an input.
    Unread(String),
    /// The command has no such option.
    Option(String),
    /// A word that is neither an option nor the value of one, counted from the command's name.
    Stray(usize),
    /// The option has no value.
    NoValue(String),
    /// The option's value is not what it takes, or is JSON of a type the schema excludes.
    Value(String, Takes, Vec<JsonKind>),
    /// The option is given again.
    Again(String),
    /// Two options give one member.
    Overlap(String, String),
    /// `--input` is given with another option.
    InputAlone(String),
    /// Required members are not given.
    Missing(Vec<String>),
    /// This required member has no option.
    NoOption(String),
    /// The options give more, or values nested deeper, than one input can hold.
    Limit,
}

/// Something that can come next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// The whole word.
    pub word: String,
    /// What the document says of it.
    pub description: Option<String>,
}

impl Exposure {
    /// `callable` says why a binding cannot be used here, if it cannot. It is asked once about
    /// each binding, and an operation is available when one of its bindings is.
    pub fn new(
        document: &ConformantDocument,
        limits: PreparationLimits,
        callable: impl Fn(&Binding) -> Result<(), String>,
    ) -> Self {
        let entries = document
            .operations()
            .iter()
            .map(|operation| Entry {
                name: operation.key().to_owned(),
                aliases: operation
                    .aliases()
                    .into_iter()
                    .flatten()
                    .filter(|alias| alias != operation.key())
                    .map(|alias| alias.into_owned())
                    .collect(),
                description: operation.description().map(|text| text.into_owned()),
                tags: operation
                    .tags()
                    .into_iter()
                    .flatten()
                    .map(|tag| tag.into_owned())
                    .collect(),
                deprecated: operation.deprecated() == Some(true),
                unavailable: unavailable(operation, &callable),
            })
            .collect();
        Self {
            document: document.clone(),
            limits,
            entries,
        }
    }
    /// Every operation, in the order of their keys. This reads no schema.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
    /// The command with this name, which is an operation's key or alias.
    pub fn command(&self, name: &str) -> Option<Command> {
        let operation = self.document.operation_identified_by(name)?;
        let entry = self.entries.iter().find(|e| e.name == operation.key())?;
        let environment = operation.input().map(|input| {
            input.environment(&ExternalSchemas::default(), &self.limits, &NeverCancelled)
        });
        let (input, unread) = match environment.transpose() {
            Ok(environment) => (environment.map(Reader), None),
            Err(error) => (None, Some(error.to_string())),
        };
        Some(Command {
            entry: entry.clone(),
            unread,
            input,
        })
    }
    /// Read the words after the host's own. The first is the command's name.
    pub fn read(&self, words: &[String]) -> Result<Read, Refusal> {
        let name = words.first().ok_or(Refusal::Command(None))?;
        let command = self
            .command(name)
            .ok_or_else(|| Refusal::Command(Some(name.clone())))?;
        let input = command.input(&words[1..]);
        let key = command.entry.name;
        match (input, command.entry.unavailable) {
            (Ok(None), _) => Ok(Read::Help(key)),
            (_, Some(reason)) => Err(Refusal::Unavailable(reason)),
            (Ok(Some(input)), None) => Ok(Read::Call(key, input)),
            (Err(refusal), None) => Err(refusal),
        }
    }
    /// What can stand in place of the last word, which may be empty.
    pub fn complete(&self, words: &[String]) -> Vec<Candidate> {
        match words {
            [] => vec![],
            [partial] => self
                .entries
                .iter()
                .flat_map(|entry| {
                    std::iter::once(&entry.name)
                        .chain(&entry.aliases)
                        .map(|name| candidate(name.clone(), &entry.description))
                })
                .filter(|c| c.word.starts_with(partial.as_str()))
                .collect(),
            [name, given @ .., partial] => self
                .command(name)
                .map(|command| command.complete(given, partial))
                .unwrap_or_default(),
        }
    }
}

fn unavailable(
    operation: &Operation,
    callable: &impl Fn(&Binding) -> Result<(), String>,
) -> Option<String> {
    let mut reasons: Vec<String> = vec![];
    for binding in operation.bindings() {
        match callable(&binding) {
            Ok(()) => return None,
            Err(reason) if reasons.contains(&reason) => {}
            Err(reason) => reasons.push(reason),
        }
    }
    Some(if reasons.is_empty() {
        "the document has no binding for it".into()
    } else {
        reasons.join("; ")
    })
}

fn candidate(word: String, description: &Option<String>) -> Candidate {
    Candidate {
        word,
        description: description.clone(),
    }
}

impl Command {
    /// What the command takes: at the top of its input, or below the option with this name.
    pub fn members(&self, below: Option<&str>) -> Members {
        let Some(input) = &self.input else {
            return Members::default();
        };
        let node = match below {
            None => Some(input.root()),
            Some(name) => self.node(name),
        };
        let Some(shape) = node.map(|node| input.shape(&node)) else {
            return Members::default();
        };
        if !shape.types.has(Types::OBJECT) {
            return Members::default();
        }
        let mut members = Members::default();
        for name in &shape.required {
            if !shape.members.iter().any(|(n, _)| n == name) {
                members.others.push((name.clone(), true));
            }
        }
        for (name, node) in &shape.members {
            let required = shape.required.contains(name);
            if nameable(name, below.is_none()) {
                let full = below.map_or(name.clone(), |below| format!("{below}.{name}"));
                members.options.push(option(input, full, node, required));
            } else {
                members.others.push((name.clone(), required));
            }
        }
        members
    }
    /// Whether no options mean an empty object, and not the lack of an input.
    fn object(&self) -> bool {
        self.input
            .as_ref()
            .is_some_and(|input| input.shape(&input.root()).types.only(Types::OBJECT))
    }
    /// The schemas at the member an option names.
    fn node(&self, name: &str) -> Option<Node> {
        let input = self.input.as_ref()?;
        let path: Vec<_> = name.split('.').collect();
        if path.len() > DEPTH {
            return None;
        }
        let mut node = input.root();
        for (depth, name) in path.into_iter().enumerate() {
            let shape = input.shape(&node);
            if !shape.types.has(Types::OBJECT) || !nameable(name, depth == 0) {
                return None;
            }
            node = shape.members.into_iter().find(|(n, _)| n == name)?.1;
        }
        Some(node)
    }
    fn option(&self, name: &str) -> Option<Opt> {
        let node = self.node(name)?;
        Some(option(self.input.as_ref()?, name.into(), &node, false))
    }
    /// None when the words ask for help.
    fn input(&self, words: &[String]) -> Result<Option<Input>, Refusal> {
        let mut structured = vec![];
        let mut first = None;
        let mut given = vec![];
        let mut at = 0;
        while let Some(word) = words.get(at) {
            at += 1;
            if word == "--help" || word == "-h" {
                return Ok(None);
            }
            let Some(rest) = word.strip_prefix("--").filter(|rest| !rest.is_empty()) else {
                return Err(Refusal::Stray(at));
            };
            let (name, attached) = match rest.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (rest, None),
            };
            let mut value = || {
                attached.map(str::to_owned).or_else(|| {
                    let word = words.get(at).filter(|word| !like_an_option(word))?;
                    at += 1;
                    Some(word.clone())
                })
            };
            if name == "input" {
                structured.push(value().ok_or_else(|| Refusal::NoValue(name.into()))?);
            } else {
                let Some(option) = self.option(name) else {
                    return Err(match &self.unread {
                        Some(reason) => Refusal::Unread(reason.clone()),
                        None => Refusal::Option(name.into()),
                    });
                };
                let word = if option.takes == Takes::Boolean && !option.many {
                    attached.unwrap_or("true").to_owned()
                } else {
                    value().ok_or_else(|| Refusal::NoValue(name.into()))?
                };
                let value = option
                    .takes
                    .read(&word)
                    .filter(|value| {
                        option.takes != Takes::Json || option.kinds.contains(&value.kind())
                    })
                    .ok_or_else(|| Refusal::Value(name.into(), option.takes, option.kinds))?;
                place(&mut given, name, value, option.many)?;
                first.get_or_insert_with(|| name.to_owned());
            }
            if let (Some(first), false) = (&first, structured.is_empty()) {
                return Err(Refusal::InputAlone(first.clone()));
            }
        }
        if !structured.is_empty() {
            return Ok(Some(Input::Structured(structured)));
        }
        if let Some(reason) = &self.unread {
            return Err(Refusal::Unread(reason.clone()));
        }
        if given.is_empty() && !self.object() {
            return Ok(Some(Input::None));
        }
        let mut missing = vec![];
        self.missing(None, &given, &mut missing)?;
        if !missing.is_empty() {
            return Err(Refusal::Missing(missing));
        }
        let mut text = String::new();
        Given::Object(given).write(&mut text);
        let value = JsonValue::parse(text).map_err(|_| Refusal::Limit)?;
        Ok(Some(Input::Value(value)))
    }
    /// The required members that `given`, the object below an option, does not have.
    fn missing(
        &self,
        below: Option<&str>,
        given: &[(String, Given)],
        missing: &mut Vec<String>,
    ) -> Result<(), Refusal> {
        let members = self.members(below);
        if let Some((name, _)) = members.others.into_iter().find(|(_, required)| *required) {
            return Err(Refusal::NoOption(name));
        }
        for option in members.options {
            let last = option.name.rsplit('.').next();
            match given.iter().find(|(name, _)| Some(name.as_str()) == last) {
                Some((_, Given::Object(inner))) => {
                    self.missing(Some(&option.name), inner, missing)?;
                }
                None if option.required => {
                    // The required members inside it say more than it does.
                    let inner = self.members(Some(&option.name)).options;
                    let mut names = inner.into_iter().filter(|o| o.required).peekable();
                    if names.peek().is_none() {
                        missing.push(option.name);
                    } else {
                        missing.extend(names.map(|o| o.name));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    fn complete(&self, given: &[String], partial: &str) -> Vec<Candidate> {
        // The options given so far, and the one that waits for its value.
        let mut names: Vec<&str> = vec![];
        let mut waiting = None;
        for word in given {
            if waiting.take().is_some() && !like_an_option(word) {
                continue;
            }
            let Some(rest) = word.strip_prefix("--") else {
                continue;
            };
            let name = rest.split('=').next().unwrap_or(rest);
            names.push(name);
            let detached = name == "input"
                || self
                    .option(name)
                    .is_some_and(|o| o.many || o.takes != Takes::Boolean);
            if detached && !rest.contains('=') {
                waiting = Some(name);
            }
        }
        if let Some(name) = waiting
            && !partial.starts_with("--")
        {
            return self.values(name, "", partial);
        }
        if let Some((name, value)) = partial
            .strip_prefix("--")
            .and_then(|rest| rest.split_once('='))
        {
            return self.values(name, &format!("--{name}="), value);
        }
        let below = partial
            .strip_prefix("--")
            .and_then(|rest| Some(rest.rsplit_once('.')?.0));
        let mut found = vec![];
        if !names.contains(&"input") {
            for option in self.members(below).options {
                let inner = option.members.then(|| self.members(Some(&option.name)));
                found.push(option);
                found.extend(inner.into_iter().flat_map(|members| members.options));
            }
        }
        found.retain(|option| {
            !names.iter().any(|name| {
                (option.name == *name && !option.many)
                    || inside(&option.name, name)
                    || inside(name, &option.name)
            })
        });
        let mut words: Vec<_> = found
            .into_iter()
            .map(|option| candidate(format!("--{}", option.name), &option.description))
            .collect();
        if names.iter().all(|name| *name == "input") {
            words.push(candidate("--input".into(), &None));
        }
        words.push(candidate("--help".into(), &None));
        words.retain(|c| c.word.starts_with(partial));
        words
    }
    fn values(&self, name: &str, before: &str, partial: &str) -> Vec<Candidate> {
        self.option(name)
            .into_iter()
            .flat_map(|option| option.choices)
            .filter(|choice| choice.starts_with(partial))
            .map(|choice| candidate(format!("{before}{choice}"), &None))
            .collect()
    }
}

/// Whether one option gives a member inside what the other gives.
fn inside(name: &str, outer: &str) -> bool {
    name.strip_prefix(outer)
        .is_some_and(|rest| rest.starts_with('.'))
}

/// Usage's rule for a word that is not taken as a value unless it is attached.
fn like_an_option(word: &str) -> bool {
    word.starts_with('-') && word != "-" && Takes::Number.read(word).is_none()
}

/// Whether a member's name can be part of an option's.
fn nameable(name: &str, top: bool) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|c| c == '.' || c == '=' || c.is_whitespace() || c.is_control())
        && !(top && HOST.contains(&name))
}

fn option(input: &Reader, name: String, node: &Node, required: bool) -> Opt {
    let shape = input.shape(node);
    let many = shape.types.only(Types::ARRAY) && !shape.tuple;
    let item = match &shape.items {
        Some(items) if many => Some(input.shape(items)),
        _ => None,
    };
    let (takes, listed) = match (&item, many) {
        (None, true) => (Takes::Json, None),
        (Some(item), _) => (Takes::of(item), item.choices.as_ref()),
        (None, false) => (Takes::of(&shape), shape.choices.as_ref()),
    };
    let kinds = match (&item, many) {
        (None, true) => Types::ALL,
        (Some(item), _) => item.types,
        (None, false) => shape.types,
    }
    .kinds();
    let mut choices: Vec<_> = listed
        .into_iter()
        .flatten()
        .filter_map(|v| takes.word(v))
        .collect();
    if takes == Takes::Boolean && listed.is_none() {
        choices = vec!["true".into(), "false".into()];
    }
    Opt {
        name,
        takes,
        many,
        required,
        members: shape.types.has(Types::OBJECT) && !shape.members.is_empty(),
        kinds,
        choices,
        description: shape.description,
        format: shape.format,
        default: shape.default,
        deprecated: shape.deprecated,
    }
}

impl Takes {
    /// The one reading that every value the schema admits has, apart from null.
    fn of(shape: &Shape) -> Self {
        if shape.types.only(Types::STRING) {
            Self::Text
        } else if shape.types.only(Types::NUMBER) {
            Self::Number
        } else if shape.types.only(Types::BOOLEAN) {
            Self::Boolean
        } else {
            Self::Json
        }
    }
    fn read(self, word: &str) -> Option<JsonValue> {
        let kind = match self {
            Self::Text => return JsonValue::string(word).ok(),
            Self::Number => JsonKind::Number,
            Self::Boolean => JsonKind::Boolean,
            Self::Json => return JsonValue::parse(word).ok(),
        };
        JsonValue::parse(word).ok().filter(|v| v.kind() == kind)
    }
    /// The word that [`read`](Self::read) turns into this value.
    fn word(self, value: &JsonValue) -> Option<String> {
        let word = match self {
            Self::Text => value.view().as_str()?.into_owned(),
            _ => value.text().into_owned(),
        };
        self.read(&word).is_some().then_some(word)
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

/// Put a value at the member an option names.
fn place(
    root: &mut Vec<(String, Given)>,
    name: &str,
    value: JsonValue,
    many: bool,
) -> Result<(), Refusal> {
    let mut members = root;
    let mut reached = 0;
    loop {
        let rest = &name[reached..];
        let end = rest.find('.').map(|dot| reached + dot);
        let member = &name[reached..end.unwrap_or(name.len())];
        let at = members.iter().position(|(n, _)| n == member);
        let Some(end) = end else {
            return match at.map(|at| &mut members[at].1) {
                None if many => {
                    members.push((member.into(), Given::Items(vec![value])));
                    Ok(())
                }
                None => {
                    members.push((member.into(), Given::Value(value)));
                    Ok(())
                }
                Some(Given::Items(items)) => {
                    items.push(value);
                    Ok(())
                }
                Some(Given::Value(_)) => Err(Refusal::Again(name.into())),
                Some(Given::Object(inner)) => Err(Refusal::Overlap(
                    name.into(),
                    format!("{name}.{}", inner[0].0),
                )),
            };
        };
        let at = at.unwrap_or_else(|| {
            members.push((member.into(), Given::Object(vec![])));
            members.len() - 1
        });
        match &mut members[at].1 {
            Given::Object(inner) => members = inner,
            _ => return Err(Refusal::Overlap(name[..end].into(), name.into())),
        }
        reached = end + 1;
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(None) => f.write_str("no command was given"),
            Self::Command(Some(name)) => write!(f, "there is no operation {name:?}"),
            Self::Unavailable(reason) => write!(f, "this command cannot be called here: {reason}"),
            Self::Unread(reason) => {
                write!(
                    f,
                    "the input schema cannot be read, so give --input: {reason}"
                )
            }
            Self::Option(name) => write!(f, "this command has no option --{name}"),
            Self::Stray(at) => write!(
                f,
                "word {at} after the command is not an option, and the option before it takes no \
                 separate value. A value that starts with a hyphen, and true or false, is \
                 attached: --name=value"
            ),
            Self::NoValue(name) => write!(
                f,
                "--{name} needs a value. One that starts with a hyphen is attached: \
                 --{name}=value"
            ),
            Self::Value(name, takes, kinds) => {
                write!(f, "the value of --{name} is not ")?;
                match takes {
                    Takes::Text => return f.write_str("text that can be sent"),
                    Takes::Number => return f.write_str("a number"),
                    Takes::Boolean => return f.write_str("true or false"),
                    Takes::Json => f.write_str("JSON")?,
                }
                for (at, kind) in kinds.iter().enumerate().filter(|_| kinds.len() < 6) {
                    let word = match kind {
                        JsonKind::Null => "null",
                        JsonKind::Boolean => "true or false",
                        JsonKind::Number => "a number",
                        JsonKind::String => "text in double quotes",
                        JsonKind::Array => "a list",
                        JsonKind::Object => "an object",
                    };
                    write!(f, "{}{word}", if at > 0 { ", or " } else { " for " })?;
                }
                Ok(())
            }
            Self::Again(name) => write!(f, "--{name} takes one value and is given again"),
            Self::Overlap(outer, inner) => {
                write!(
                    f,
                    "--{outer} already gives what --{inner} gives. Use one of them"
                )
            }
            Self::InputAlone(name) => write!(
                f,
                "--input gives the whole input, so it cannot be used with --{name}"
            ),
            Self::Missing(names) => {
                f.write_str("missing ")?;
                for (at, name) in names.iter().enumerate() {
                    write!(f, "{}--{name}", if at > 0 { ", " } else { "" })?;
                }
                f.write_str(". --input gives an input without this check")
            }
            Self::Limit => f.write_str("the input is too large or too deeply nested"),
            Self::NoOption(name) => write!(
                f,
                "the required member {name:?} has no option. Give the option above it as JSON, \
                 or --input"
            ),
        }
    }
}
impl std::error::Error for Refusal {}
