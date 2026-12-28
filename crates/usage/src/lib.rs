//! The rules of the kind `local.usage-7.7.r1`: from the data of a source and a
//! binding and one input value to one [`ob_tool::Run`], and from its outcome to
//! an output value, or from its output to one value for each line.
//!
//! This crate finds no tool, starts nothing and asks nobody. That belongs to
//! whoever delivers the run. Numbers in the comments, such as US77-047, are
//! those of the kind's text, `binding-specs/usage-7.7` in openbindings/spec.
//!
//! Private to the ob workspace (`publish = false`), not an API commitment.
mod answer;
mod command;
mod context;
mod data;
mod lines;
mod value;
mod words;

pub use answer::{Failure, NO_STATUS, OUTPUT, STATUS};
pub use command::Framing;
pub use lines::Lines;
pub use ob_usage_reader::{Allowance, Cli, read};

use command::{Command, Reading};
use data::Data;
use ob_tool::{Run, Tool};
use openbindings::{JsonRef, JsonValue};
use std::{collections::BTreeSet, fmt};

/// The name that a source gives as its kind.
pub const KIND: &str = "local.usage-7.7.r1";

/// Why nothing was run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub class: Class,
    /// Why, as a whole sentence without its period.
    pub message: String,
    /// A JSON Pointer to it in the binding's data, if it is wrong by itself there.
    pub at: Option<String>,
}

/// Where a refusal comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Source or binding data that the rules do not allow.
    NotValid,
    /// A binding that does not fit the file.
    Unusable,
    /// Something that this version of the kind leaves out.
    Excluded,
    /// The input value, or a member of context in the wrong form.
    CannotBeSent,
    /// A decision or a limit of ob.
    NotSupported,
    /// A file that ob did not read, since the document's others took all the
    /// steps. This says nothing about the file, which may be a good one.
    NotRead,
}

impl Refusal {
    fn new(class: Class, message: impl Into<String>) -> Self {
        Self {
            class,
            message: message.into(),
            at: None,
        }
    }
    /// For a file that an [`Allowance`] has too few steps for.
    pub fn not_read() -> Self {
        let message = format!(
            "ob did not read this source's Usage file, because {}; calling this binding alone, with --binding, can still work",
            others_took_all()
        );
        Self::new(Class::NotRead, message)
    }
    fn cannot(message: impl Into<String>) -> Self {
        Self::new(Class::CannotBeSent, message)
    }
}

/// Why a file was not read, after "because".
pub fn others_took_all() -> String {
    format!(
        "the document's other Usage files took all {} billion steps, which is the limit",
        ob_usage_reader::ALL_WORK / 1_000_000_000
    )
}
impl From<ob_usage_reader::Refusal> for Refusal {
    fn from(refusal: ob_usage_reader::Refusal) -> Self {
        let class = match refusal.class {
            ob_usage_reader::Class::NotValid => Class::NotValid,
            ob_usage_reader::Class::Unusable => Class::Unusable,
            ob_usage_reader::Class::Excluded => Class::Excluded,
            ob_usage_reader::Class::NotSupported => Class::NotSupported,
        };
        Self::new(class, refusal.message)
    }
}
impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Refusal {}

/// The text of the Usage file in a source's data, for [`read`].
pub fn document(source: Option<JsonRef<'_>>) -> Result<String, Refusal> {
    data::document(source)
}

/// One binding that a call can use, checked against its file.
#[derive(Debug)]
pub struct Binding<'a> {
    command: Command<'a>,
    data: Data<'a>,
    reading: Reading<'a>,
}

/// A piece of a run, as far as it is known without the input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// The same in every run.
    Fixed(String),
    /// This member of the input.
    Member(String),
    /// What this expression makes of the input.
    Expression(String),
    /// What the input itself has for it.
    Input,
}
/// The words and the standard input that a binding's runs have in common.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outline {
    pub words: Vec<Part>,
    pub stdin: Option<Part>,
}

impl<'a> Binding<'a> {
    /// Check a binding's data by every rule that needs no input value.
    pub fn new(cli: &'a Cli, data: Option<JsonRef<'a>>) -> Result<Self, Refusal> {
        let data = Data::read(data)?;
        let command = Command::find(cli, &data.command)?;
        let reading = command.reading(&data)?;
        data.check_reading(&reading)?;
        data.check_places(&command)?;
        Ok(Self {
            command,
            data,
            reading,
        })
    }

    /// The program and the command, such as `git log`.
    pub fn command(&self) -> &str {
        self.command.said()
    }

    /// Whether the files describe the command of both in the same way.
    pub fn declared_as(&self, other: &Binding<'_>) -> bool {
        self.command.chain == other.command.chain
    }

    /// Whether the filename passed to the program can select a command.
    pub fn multicall(&self) -> bool {
        self.command.cli.multicall
    }

    /// How standard output is read.
    pub fn framing(&self) -> Framing {
        self.reading.framing
    }

    /// The members of the operation's input that a map for `input` places, if
    /// the binding has one.
    pub fn placed(&self) -> Option<BTreeSet<&str>> {
        self.data.placed()
    }

    /// The run for one input value and binding context.
    pub fn run(
        &self,
        input: Option<&JsonValue>,
        context: Option<JsonRef<'_>>,
    ) -> Result<Run, Refusal> {
        let (words, input) = self.words(input)?;
        Ok(Run {
            words,
            input,
            ..self.surroundings(context)?
        })
    }

    /// A run without words or input: the tool, and what context says of where
    /// it runs. Enough to look for the tool before there is an input value.
    pub fn surroundings(&self, context: Option<JsonRef<'_>>) -> Result<Run, Refusal> {
        let context = context::read(context)?;
        let cli = self.command.cli;
        if let Some(file) = context.program.as_ref().filter(|_| cli.multicall) {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            if !dispatcher_name(&cli.bin, &name) {
                let message = format!(
                    "{} takes a command from the name it is run under, and program in context is called {name}: give one called {}",
                    cli.bin, cli.bin
                );
                return Err(Refusal::new(Class::NotSupported, message));
            }
        }
        Ok(Run {
            tool: Tool {
                name: cli.bin.clone(),
                program: context.program,
            },
            words: Vec::new(),
            input: None,
            folder: context.folder,
            environment: context.environment,
        })
    }
}

/// The dispatcher spellings ob supports. Usage removes a single trailing
/// .exe from bin and argv[0]. Adding another suffix to an already suffixed
/// bin would leave a different name and select an applet.
pub fn dispatcher_name(bin: &str, name: &str) -> bool {
    let suffixed = bin
        .as_bytes()
        .last_chunk::<4>()
        .is_some_and(|end| end.eq_ignore_ascii_case(b".exe"));
    name == bin || (!suffixed && name.strip_suffix(".exe") == Some(bin))
}

/// The refusal of a second input value (US77-027).
pub fn second_input() -> Refusal {
    Refusal::cannot("a call takes one input value, and a second one was given")
}
