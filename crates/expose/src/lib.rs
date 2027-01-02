//! The operations of an OpenBindings interface document as commands of a command line, and a
//! document for the callers of those commands.
//!
//! There are two halves, and each works without the other:
//!
//! - **Reading.** [`Exposure`] is the commands of a whole document, and [`Command`] is one
//!   operation, which a host can also put at a path of its own. They give what a help page and
//!   completion need, and turn words into an operation's key and an input.
//! - **Describing.** [`Exposure::describe`] says where a host has put the commands, as an interface
//!   document. A caller that has nothing else can call them through it.
//!
//! Both come from the same document, so help, completion, calls and the description cannot
//! disagree. This crate opens no file and no connection, starts no program and calls no operation.
//! It does not check a value against a schema. It needs Rust 1.99.
//!
//! # Names
//!
//! - A command's name is the operation's key, spelled for a command line: `listTasks` is
//!   `list-tasks`. A hyphen goes where a capital follows a small letter, and there are no
//!   capitals. Nothing is split or grouped at `_` or `.`. Names that would become the same stay
//!   exact. The exact key and the aliases always work, and an exact key always wins.
//! - `--exact` before the name takes it only as an exact key or alias: `tasks --exact listTasks`.
//!   Without it, a script that calls `list-tasks` can reach another operation once the document
//!   changes, such as when the operation with that key goes and `listTasks` comes. With it, the
//!   call is refused and nothing is called. After the name, `--exact` is an ordinary option of a
//!   member called `exact`.
//! - An option's name is the path to a member of the input, joined by dots, with each member
//!   spelled in the same way: `--payload.due-date`. There are no positional arguments, since a
//!   schema gives its members no order.
//! - The schema decides how a word becomes a value, never the word. Where that is text, or text
//!   or a number, a word that can be read in two ways is refused. Where it is several other
//!   types, or the schema says nothing, the word is JSON: `404` is a number, `"404"` is text.
//! - `--input` gives the whole input as structured values, and stands alone. A value that no
//!   option can express can be given there.
//! - After a command's name, only `--help`, `-h` and `--input` belong to the host. It takes its
//!   own options before that name, so it can add some without changing any command. Only `--exact`
//!   and `--` are read here, so the host passes these on.
//!
//! Words are read as Usage 7.7.0 describes, with `unknown_flags "error"`,
//! `args_override_self #false` and `bool_value` on switches.
//!
//! # A program with these commands
//!
//! This is a whole program, apart from its help page and the call itself. `call` is the host's own:
//! it may use a binding of the document or run code of its own. It gives each output to `each`,
//! as soon as it has it.
//!
//! ```
//! use ob_expose::{Exposure, Mount, Read, compact};
//! use openbindings::{ConformantDocument, JsonLimits, JsonValue, PreparationLimits};
//! use std::io::{self, Write};
//!
//! type Each<'a> = &'a mut dyn FnMut(&JsonValue) -> io::Result<()>;
//!
//! /// Gives the program's exit status.
//! fn run(
//!     document: &ConformantDocument,
//!     words: &[String],
//!     stdin: &mut dyn io::Read,
//!     out: &mut dyn Write,
//!     call: impl Fn(&str, Option<JsonValue>, Each) -> Result<(), String>,
//! ) -> u8 {
//!     // Here every operation can be called. A host says why where one cannot.
//!     let commands = Exposure::new(document, PreparationLimits::default(), |_| Ok(()))
//!         // Without this, a command with no words after it can mean `{}`, and nothing says so.
//!         .bare_is_no_input();
//!     // What is refused here has called nothing.
//!     let refused = |why: String| {
//!         eprintln!("not called: {}", why.escape_debug());
//!         2
//!     };
//!     let (key, input) = match commands.read(words) {
//!         Ok(Read::Call(key, input)) => (key, input),
//!         Ok(Read::Help(_)) => return 0, // The host's own page.
//!         Err(refusal) => return refused(refusal.to_string()),
//!     };
//!     let input = match input.value(stdin, JsonLimits::default()) {
//!         Ok(input) => input,
//!         Err(why) => return refused(why),
//!     };
//!     let done = call(&key, input, &mut |value| {
//!         writeln!(out, "{}", compact(&value.text()))?;
//!         out.flush() // A caller waits for this line.
//!     });
//!     match done {
//!         Ok(()) => 0,
//!         Err(why) => {
//!             eprintln!("{}", why.escape_debug());
//!             1
//!         }
//!     }
//! }
//!
//! let document = openbindings::validate_document(
//!     r#"{"openbindings": "0.2.0", "operations": {"addTask": {"input": {
//!         "type": "object", "required": ["title"], "properties": {"title": {"type": "string"}}}}}}"#,
//! )
//! .unwrap()
//! .conformant()
//! .unwrap();
//! let echo = |_key: &str, input: Option<JsonValue>, each: Each| {
//!     each(&input.unwrap()).map_err(|why| why.to_string())
//! };
//! let given = |text: &str| -> Vec<String> { text.split(' ').map(str::to_owned).collect() };
//!
//! // A person writes options.
//! let mut out = vec![];
//! let words = given("add-task --title Milk");
//! assert_eq!(run(&document, &words, &mut io::empty(), &mut out, echo), 0);
//! assert_eq!(out, b"{\"title\":\"Milk\"}\n");
//!
//! // A caller that has the description gives the whole input on standard input.
//! let mut out = vec![];
//! let words = given("--exact addTask --input -");
//! let mut stdin = &br#"{"title": 1.50}"#[..];
//! assert_eq!(run(&document, &words, &mut stdin, &mut out, echo), 0);
//! assert_eq!(out, b"{\"title\":1.50}\n");
//!
//! // An exact name that no operation has is refused, and never read as another one.
//! let words = given("--exact add-task --title Milk");
//! assert_eq!(run(&document, &words, &mut io::empty(), &mut vec![], echo), 2);
//!
//! // The description, for a program `tasks` whose own commands these are.
//! // It says what the program does without an input, so it needs the same choice.
//! let commands =
//!     Exposure::new(&document, PreparationLimits::default(), |_| Ok(())).bare_is_no_input();
//! let here = Mount { words: &[], operation: None };
//! let description = commands.describe("tasks", &[here]).unwrap();
//! assert!(description.left_out.is_empty());
//! assert_eq!(description.commands[&vec!["addTask".to_owned()]], "addTask");
//! print!("{}", String::from_utf8_lossy(&description.document.as_bytes()));
//! ```
//!
//! # What the host must do
//!
//! For every use:
//!
//! - **Say what no words mean.** With [`bare_is_no_input`](Exposure::bare_is_no_input) a command with
//!   no words after it gives no input, and `--input '{}'` gives an empty object. A host whose
//!   operations tell the two apart needs it, on every [`Exposure`] and [`Command`] that it makes.
//! - **Escape text.** Names, descriptions, choices, defaults, reasons and what was left out come
//!   from the document as they are. They can hold line breaks, escape sequences and marks that
//!   reverse text. Only an option's name and a completion word never do. A shell can still act on
//!   an option's name, as on any text here. It cannot act on a completion word, which holds only
//!   the letters A to Z, digits, `=` and `- _ . / : @ % + ,`. Other names and values are not
//!   suggested, and work when typed. A candidate's description is text like any other.
//! - **Keep its own words first.** An operation can be called `--help`. A first word that starts
//!   with a hyphen is the host's, unless it comes after `--`. The host passes on `--exact` and
//!   `--`, which [`Exposure::read`] and [`Exposure::complete`] read, and its help page of a group
//!   names `--exact` ([`EXACT_HELP`]).
//! - **Call nothing in `callable`.** Help, listing and completion ask it. It must answer without
//!   starting a program or opening a connection.
//! - **Store keys, not names.** A name can change when another operation is added.
//!
//! A description also makes promises about the program. The described callers rely on these, for
//! each command in [`Description::commands`]:
//!
//! - **The words lead to that operation.** They are the words of the [`Mount`] and, for a group,
//!   `--exact` and the exact key: `op --exact addTask`. The host's own routing decides that, so it
//!   must agree with the mounts it described.
//! - **`--input -` takes the whole input.** The program reads one JSON value from standard input to
//!   its end, and calls with exactly that value: `{}` and `null` are values, and `1.50` stays
//!   `1.50`. It asks no question, since nobody would see one.
//! - **Standard output has the outputs and nothing else.** Each is one line of JSON that ends with a
//!   line feed, written out as soon as it is known. [`compact`] makes one line of a value. Messages
//!   go to standard error.
//! - **Status 0 means that the call completed**, with all its outputs written, also where there
//!   were none. Every other status means that it did not. The kind gives no other status a meaning:
//!   a caller learns that the call failed, keeps the outputs that it has, and must expect that there
//!   may have been an effect. So a program refuses what it can before it calls anything, but a
//!   caller cannot tell that refusal from a failure.
//! - **A stop ends the call.** A caller that cancels, or no longer reads, stops the program. What the
//!   program has called should then be cancelled too, as far as it can be. How the stop arrives, such
//!   as by which signal, and how long the program then has is for whoever makes the call. So is the
//!   environment and the folder that the program gets. A description says nothing of either. The
//!   kind's text has both, in US77-031 and US77-084.
//! - **An old description never reaches something else in silence.** Callers keep theirs. After a
//!   mount moves, an operation goes, or another interface takes its place, the same words can lead
//!   elsewhere. With `--exact`, a call below a group reaches its operation or none, as long as the
//!   same interface is there. It does not help where another interface with the same key has
//!   the place, nor at the path of a single operation, whose words hold no key. [`reused`] finds
//!   all of them, and the host decides: refuse the change, ask, or tell its callers.
//!
//! # One operation out of a group
//!
//! A mount without an operation has a command for every operation. To move one of them elsewhere, or
//! to leave it out, a host mounts each of the others by itself, with the words that it had:
//!
//! ```
//! # use ob_expose::{Exposure, Mount};
//! # use openbindings::PreparationLimits;
//! # let text = r#"{"openbindings": "0.2.0", "operations": {"add": {}, "list": {}, "print": {}}}"#;
//! # let document = openbindings::validate_document(text).unwrap().conformant().unwrap();
//! let commands =
//!     Exposure::new(&document, PreparationLimits::default(), |_| Ok(())).bare_is_no_input();
//! let mut mounts = vec![(vec!["label".to_owned()], "print")];
//! for entry in commands.entries().iter().filter(|entry| entry.key != "print") {
//!     mounts.push((vec!["op".to_owned(), entry.key.clone()], &entry.key));
//! }
//! let mounts: Vec<_> = (mounts.iter())
//!     .map(|(words, key)| Mount { words, operation: Some(key) })
//!     .collect();
//! let description = commands.describe("tasks", &mounts).unwrap();
//! let told: Vec<_> = description.commands.keys().map(|words| words.join(" ")).collect();
//! assert_eq!(told, ["label", "op add", "op list"]);
//! ```
//!
//! This has a price. The host routes the words of each mount itself, such as `op add`, and reads what
//! follows with [`Exposure::command`]. If it also keeps `op` for people and older descriptions, with
//! [`Exposure::read`], that still takes every name, so the host refuses the moved one there. The
//! callable check is no way to do this: an operation that it refuses has no command anywhere.
//!
//! # What a description holds
//!
//! An interface document with the operations of the mounted commands, under their own keys: their
//! descriptions, tags, aliases, schemas and examples, word for word, and the shared schemas that
//! those need. The document's name, version and description come along. How the host itself calls an
//! operation does not: no sources, bindings, dependencies or extensions of the document.
//!
//! Whatever stands inside a schema is told, notes and `x-` members included, since any member can
//! change what a schema means. A private note there reaches the callers.
//!
//! A caller also sees what the program writes on standard error when a call fails. Where a message
//! names the supplier's address, or a binding or an interface of the host, the caller learns it
//! that way. Somebody with the same account on the same machine could find it out anyway. A host
//! that offers its commands to others in another way passes that text on to them.
//!
//! Its one source is a small Usage file with the commands and their option `--input`, under the kind
//! `local.usage-7.7.r2`. Callers give the program's name to their system, or say which file it is.
//!
//! Some things are left out, and [`Description::left_out`] names each:
//!
//! - an operation that cannot be called here;
//! - an operation whose key a binding cannot name, because it is empty, has a control character in
//!   it, or starts with a hyphen. A mount of its own, with other words, helps;
//! - a mount of one operation that the document no longer has;
//! - an operation that is in the document only by a native reference, or whose schemas lead outside
//!   the document's shared schemas;
//! - extensions of operations.
//!
//! A call without an input is made only where the command has a way to say it, which is where no
//! words after it mean no input. For any other command it is refused before the program starts,
//! since the program would refuse it or make `{}` of it. An operation that takes an object without
//! required members is such a command, unless the host says
//! [`bare_is_no_input`](Exposure::bare_is_no_input).
//!
//! The generated binding sends the supplied value as one JSON document on stdin.
//! Missing input omits the input option or fails before launch if required.
//! Normal input and process limits apply. Numbers never pass through an evaluator.
//!
//! A document with more than 100,000 schemas cannot be described, also where its commands work.
//!
//! This crate is not published and is no API commitment.
#![warn(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

mod answer;
mod command;
mod describe;
mod names;
mod refusal;
mod shape;
mod usage;
mod value;

pub use answer::compact;
pub use command::Command;
pub use describe::{Description, Mount, reused};
pub use names::unseen;
pub use refusal::Refusal;
pub use usage::Usage;
pub use value::Takes;

use names::{folded, inert, plain, shown};
use openbindings::{ConformantDocument, JsonKind, JsonValue, Operation, PreparationLimits};
use value::Word;

/// The commands of one document.
pub struct Exposure {
    document: ConformantDocument,
    limits: PreparationLimits,
    entries: Vec<Entry>,
    bare: bool,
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
    /// `callable` says why an operation cannot be called here, if it cannot. It is asked once
    /// about each. How an operation is called is the host's own affair: through a binding of the
    /// document, or by code of its own.
    pub fn new(
        document: &ConformantDocument,
        limits: PreparationLimits,
        callable: impl Fn(&Operation) -> Result<(), String>,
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
            bare: false,
        }
    }
    /// Let a command without any words after it mean no input, for operations that tell that
    /// from `{}`. Reading and describing both follow. Without this, an operation that takes only
    /// objects and requires no member gets `{}`. Where a member is required, a command without
    /// words is refused either way, and `--input '{}'` gives an empty object.
    #[must_use]
    pub fn bare_is_no_input(mut self) -> Self {
        self.bare = true;
        self
    }
    /// Keep the commands chosen by the host, retaining their original names,
    /// aliases and document for schema resolution. Omitted commands are also
    /// absent from reading, completion and generated descriptions.
    #[must_use]
    pub fn retain_commands(mut self, keep: impl Fn(&Operation) -> bool) -> Self {
        self.entries.retain(|entry| {
            self.document
                .operation(&entry.key)
                .as_ref()
                .is_some_and(&keep)
        });
        self
    }
    /// Every retained operation, in the order of their keys. This reads no schema.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
    /// The command with this name, or with this exact key or alias.
    pub fn command(&self, name: &str) -> Option<Command> {
        self.exact(name).or_else(|| {
            let entry = self.entries.iter().find(|entry| entry.name == name)?;
            self.prepared(entry)
        })
    }
    /// The command with this exact key or alias, as [`EXACT`] asks for it.
    pub fn exact(&self, name: &str) -> Option<Command> {
        let operation = self.document.operation_identified_by(name)?;
        let mut entries = self.entries.iter();
        self.prepared(entries.find(|entry| entry.key == operation.key())?)
    }
    fn prepared(&self, entry: &Entry) -> Option<Command> {
        let operation = self.document.operation(&entry.key)?;
        let mut command = Command::prepare(&operation, entry.clone(), &self.limits);
        command.bare = self.bare;
        Some(command)
    }
    /// Read the words after the host's own: the command's name, and what belongs to the command.
    /// [`EXACT`] can stand before the name, and then `--`, after which a word is a name whatever
    /// it starts with.
    pub fn read(&self, words: &[String]) -> Result<Read, Refusal> {
        let (exact, words) = before_name(words);
        let (name, rest) = words.split_first().ok_or(Refusal::Command(None, vec![]))?;
        let command = match exact {
            true => self
                .exact(name)
                .ok_or_else(|| Refusal::Exact(name.clone(), self.near(name, |entry| &entry.key))),
            false => self.command(name).ok_or_else(|| {
                Refusal::Command(Some(name.clone()), self.near(name, |entry| &entry.name))
            }),
        };
        command?.read(rest)
    }
    /// The commands whose name, key or alias differs from this only in a way that is easy to
    /// get wrong, each as `said` gives it.
    fn near(&self, name: &str, said: fn(&Entry) -> &String) -> Vec<String> {
        let wanted = folded(name);
        let same = |name: &str| folded(name) == wanted && plain(name);
        self.entries
            .iter()
            .filter(|entry| same(&entry.name) || entry.aliases.iter().any(|a| same(a)))
            .map(|entry| said(entry).clone())
            .filter(|name| plain(name))
            .take(3)
            .collect()
    }
    /// What can stand in place of the last word, which may be empty.
    pub fn complete(&self, words: &[String]) -> Vec<Candidate> {
        let Some((partial, before)) = words.split_last() else {
            return vec![];
        };
        if before.is_empty() && !partial.is_empty() && EXACT.starts_with(&**partial) {
            return vec![Candidate {
                word: EXACT.into(),
                description: Some(EXACT_HELP.into()),
            }];
        }
        let (exact, before) = before_name(before);
        if let [name, given @ ..] = before {
            let command = match exact {
                true => self.exact(name),
                false => self.command(name),
            };
            let rest = &words[words.len() - given.len() - 1..];
            return command.map_or_else(Vec::new, |command| command.complete(rest));
        }
        let fits =
            |name: &&String| name.starts_with(&**partial) && !name.starts_with('-') && inert(name);
        let names = self.entries.iter().flat_map(|entry| {
            // Without the option, the exact key only for somebody who is typing it.
            let own = [&entry.name, &entry.key].into_iter();
            let own = own.skip(usize::from(exact)).find(fits);
            let others = entry.aliases.iter().filter(fits);
            own.into_iter().chain(others).map(|name| Candidate {
                word: name.clone(),
                description: entry.description.clone(),
            })
        });
        names.collect()
    }
}

/// The option before a command's name that takes the name only as an operation's exact key or
/// alias, never as the way that another operation is spelled. Descriptions use it for the commands
/// of a group.
pub const EXACT: &str = "--exact";
/// What a help page can say of [`EXACT`].
pub const EXACT_HELP: &str = "Take the name only as an operation's exact key or alias. Use it in \
                              scripts: a changed interface may give a spelled name to another \
                              operation";

/// Whether [`EXACT`] is given, and the words from the name on.
fn before_name(words: &[String]) -> (bool, &[String]) {
    let (exact, words) = match words {
        [first, rest @ ..] if first == EXACT => (true, rest),
        words => (false, words),
    };
    match words {
        [first, rest @ ..] if first == "--" => (exact, rest),
        words => (exact, words),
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
        callable: &impl Fn(&Operation) -> Result<(), String>,
    ) -> Self {
        let tags = operation.tags().into_iter().flatten();
        Self {
            key: operation.key().to_owned(),
            name,
            aliases: aliases(operation),
            description: operation.description().map(|text| text.into_owned()),
            tags: tags.map(|tag| tag.into_owned()).collect(),
            deprecated: operation.deprecated() == Some(true),
            unavailable: callable(operation).err(),
        }
    }
}
