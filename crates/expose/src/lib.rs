//! The operations of an OpenBindings interface document as commands of a command line.
//!
//! [`Exposure`] is the commands of a whole document. [`Command`] is one operation, which a host
//! can also put at a path of its own. It gives what a help page and completion need, and turns
//! words into an operation key and an input. All of it comes from the document, so help,
//! completion and calls cannot disagree.
//!
//! - A command's name is the operation's key, spelled for a command line: `listTasks` is
//!   `list-tasks`. A hyphen goes where a capital follows a small letter, and there are no
//!   capitals. Nothing is split or grouped at `_` or `.`. Names that would become the same stay
//!   exact. The exact key and the aliases always work.
//! - An option's name is the path to a member of the input, joined by dots, with each member
//!   spelled in the same way: `--payload.due-date`. There are no positional arguments, since a
//!   schema gives its members no order.
//! - The schema decides how a word becomes a value, never the word. Where that is text, or text
//!   or a number, a word that can be read in two ways is refused. Where it is several other
//!   types, or the schema says nothing, the word is JSON: `404` is a number, `"404"` is text.
//! - `--input` gives the whole input as structured values, and stands alone. A value that no
//!   option can express can be given there.
//! - After a command's name, only `--help`, `-h` and `--input` belong to the host. It takes its
//!   own options before that name, so it can add some without changing any command.
//!
//! Words are read as Usage 7.7.0 describes, with `unknown_flags "error"`,
//! `args_override_self #false` and `bool_value` on switches.
//!
//! # What the host must do
//!
//! - **Escape text.** Names, descriptions, choices, defaults and reasons come from the document
//!   as they are. They can hold line breaks, escape sequences and marks that reverse text.
//!   Only an option's name and a completion word never do. A shell can still act on an
//!   option's name, as on any text here. It cannot act on a completion word, which holds only
//!   the letters A to Z, digits, `=` and `- _ . / : @ % + ,`. Other names and values are not
//!   suggested, and work when typed. A candidate's description is text like any other.
//! - **Keep its own words first.** An operation can be called `--help`. A first word that starts
//!   with a hyphen is the host's, unless it comes after `--`.
//! - **Call nothing in `callable`.** Help, listing and completion ask it. It must answer without
//!   starting a program or opening a connection.
//! - **Store keys, not names.** A name can change when another operation is added.
//!
//! This crate reads no file, calls nothing, prints nothing and checks no value against a schema.
//!
//! Private to the ob workspace (`publish = false`), not an API commitment.
#![warn(missing_docs)]
mod command;
mod names;
mod refusal;
mod shape;
mod usage;
mod value;

pub use command::Command;
pub use names::unseen;
pub use refusal::Refusal;
pub use usage::Usage;
pub use value::Takes;

use names::{folded, inert, plain, shown};
use openbindings::{
    Binding, ConformantDocument, JsonKind, JsonValue, Operation, PreparationLimits,
};
use value::Word;

/// The commands of one document.
pub struct Exposure {
    document: ConformantDocument,
    limits: PreparationLimits,
    entries: Vec<Entry>,
}

/// One line of a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The operation's exact key.
    pub key: String,
    /// The key as commands are spelled, or the exact key where two would become the same.
    pub name: String,
    /// Other names that select it, exact.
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

/// What a command takes at one place in its input.
#[derive(Clone, Debug, Default)]
pub struct Members {
    /// The members that have an option.
    pub options: Vec<Opt>,
    /// The exact names of the members that have none, because of those names, and whether they
    /// are required. The option above, or `--input`, can give them.
    pub others: Vec<(String, bool)>,
    /// Whether there are more, because the schema is too large to list to the end. An option
    /// that is not listed still works.
    pub cut: bool,
}

/// An option.
#[derive(Clone, Debug)]
pub struct Opt {
    /// Its name, without the leading `--`.
    pub name: String,
    /// The same path in the document's own spelling, which works as well.
    pub exact: String,
    /// How a word becomes its value.
    pub takes: Takes,
    /// Whether it takes one item for each time it is given.
    pub many: bool,
    /// Whether an input that has the object around it must have this too.
    pub required: bool,
    /// Whether [`Command::members`] lists options below it, which are used in its place.
    pub members: bool,
    /// The JSON types that the schema admits for what one word gives: the member, or one item
    /// of it.
    pub kinds: Vec<JsonKind>,
    /// The values that the schema lists, as words. A suggestion: other words are not refused
    /// for being absent here.
    pub choices: Vec<String>,
    /// The schema's description.
    pub description: Option<String>,
    /// The schema's `format`, such as `date-time` or `password`.
    pub format: Option<String>,
    /// The schema's `default`, which is never sent.
    pub default: Option<JsonValue>,
    /// Whether the schema marks it deprecated.
    pub deprecated: bool,
    word: Word,
    place: command::Place,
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

/// Something that can come next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// The whole word. It holds nothing that a terminal hides or a shell acts on.
    pub word: String,
    /// What the document says of it, as it is.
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
        let operations = document.operations();
        let named = spellings(document);
        let entries = operations
            .iter()
            .zip(named)
            .map(|(operation, name)| Entry::new(operation, name, &callable))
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
    /// The command with this name, or with this exact key or alias.
    pub fn command(&self, name: &str) -> Option<Command> {
        let entry = match self.document.operation_identified_by(name) {
            Some(operation) => self.entries.iter().find(|e| e.key == operation.key()),
            None => self.entries.iter().find(|e| e.name == name),
        }?;
        let operation = self.document.operation(&entry.key)?;
        Some(Command::prepare(&operation, entry.clone(), &self.limits))
    }
    /// Read the words after the host's own. The first is the command's name.
    pub fn read(&self, words: &[String]) -> Result<Read, Refusal> {
        let name = words.first().ok_or(Refusal::Command(None, vec![]))?;
        let command = self
            .command(name)
            .ok_or_else(|| Refusal::Command(Some(name.clone()), self.near(name)))?;
        command.read(&words[1..])
    }
    /// The commands whose name, key or alias differs from this only in a way that is easy to
    /// get wrong.
    fn near(&self, name: &str) -> Vec<String> {
        let wanted = folded(name);
        let same = |name: &str| folded(name) == wanted && plain(name);
        self.entries
            .iter()
            .filter(|entry| same(&entry.name) || entry.aliases.iter().any(|a| same(a)))
            .map(|entry| entry.name.clone())
            .filter(|name| plain(name))
            .take(3)
            .collect()
    }
    /// What can stand in place of the last word, which may be empty.
    pub fn complete(&self, words: &[String]) -> Vec<Candidate> {
        match words {
            [] => vec![],
            [partial] => self
                .entries
                .iter()
                .flat_map(|entry| {
                    let fits = |name: &&String| {
                        name.starts_with(partial.as_str()) && !name.starts_with('-') && inert(name)
                    };
                    // The exact key only for somebody who is typing it.
                    let own = [&entry.name, &entry.key].into_iter().find(fits);
                    let others = entry.aliases.iter().filter(fits);
                    let names = own.into_iter().chain(others);
                    names.map(|name| Candidate {
                        word: name.clone(),
                        description: entry.description.clone(),
                    })
                })
                .collect(),
            [name, rest @ ..] => self
                .command(name)
                .map(|command| command.complete(rest))
                .unwrap_or_default(),
        }
    }
}

/// How each operation is spelled, in their order.
fn spellings(document: &ConformantDocument) -> Vec<String> {
    let operations = document.operations();
    let named: Vec<(String, Vec<String>)> = operations
        .iter()
        .map(|operation| (operation.key().to_owned(), aliases(operation)))
        .collect();
    shown(
        named.iter().map(|(key, aliases)| (&**key, &aliases[..])),
        &[],
    )
}
fn aliases(operation: &Operation) -> Vec<String> {
    let aliases = operation.aliases().into_iter().flatten();
    aliases
        .filter(|alias| alias != operation.key())
        .map(|alias| alias.into_owned())
        .collect()
}
impl Entry {
    fn new(
        operation: &Operation,
        name: String,
        callable: &impl Fn(&Binding) -> Result<(), String>,
    ) -> Self {
        let tags = operation.tags().into_iter().flatten();
        Self {
            key: operation.key().to_owned(),
            name,
            aliases: aliases(operation),
            description: operation.description().map(|text| text.into_owned()),
            tags: tags.map(|tag| tag.into_owned()).collect(),
            deprecated: operation.deprecated() == Some(true),
            unavailable: unavailable(operation, callable),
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
