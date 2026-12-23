//! What a Usage file says that a call needs, under Usage's own names. The module in
//! `guest/` writes these as JSON and this crate reads them back, and both compile this file.
use serde::{Deserialize, Serialize};

/// The command line that one Usage file describes.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Cli {
    /// The program's name, where the file gives one. It is a name, not a location.
    pub bin: Option<String>,
    /// Whether the name it is run under can choose the command.
    pub multicall: bool,
    /// Every command, each before its subcommands. The first is the program itself. Where a
    /// file declares one command twice, Usage keeps the later one and so does this list.
    pub commands: Vec<Command>,
}

/// One command, with everything that reaches it from the commands above it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Command {
    /// The names that select it, from the program down. Empty for the program itself.
    pub path: Vec<String>,
    /// Other words that select it in place of the last of those names.
    pub aliases: Vec<String>,
    /// Whether the file declares it more than once. This is the last declaration.
    pub repeated: bool,
    /// The flags it accepts after its name: its own in declared order, then the `global`
    /// flags of the commands above it. Flags may share a name, with each other or with an
    /// argument.
    pub flags: Vec<Flag>,
    /// Its positional arguments in declared order.
    pub args: Vec<Arg>,
    /// The outputs it can write.
    pub outputs: Vec<Output>,
    /// The flag whose value names the output, as the file spells it.
    pub select: Option<String>,
    /// The exit codes the file describes.
    pub exit_codes: Vec<ExitCode>,
    /// Whether it cannot run without one of its subcommands.
    pub subcommand_required: bool,
    /// Whether the name of a subcommand selects it even where an argument could take the word.
    pub subcommand_precedence_over_arg: bool,
    /// Whether it prints its help when no word follows its name.
    pub arg_required_else_help: bool,
    /// Constructs declared on this command that change what a word of its command line
    /// means and that this crate names without describing: `clause`, `default_subcommand`,
    /// `external_subcommand`, `mount` and `restart_token`.
    pub undescribed: Vec<String>,
}

/// A flag.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Flag {
    /// The name Usage gives it: its own, or its first long or short spelling.
    pub name: String,
    /// Spellings of one letter, without the hyphen.
    pub short: Vec<char>,
    /// Long spellings, without the hyphens.
    pub long: Vec<String>,
    /// The spelling that turns it off, hyphens included.
    pub negate: Option<String>,
    /// Whether the commands below accept it too.
    pub global: bool,
    /// Whether it must be given.
    pub required: bool,
    /// Whether it may be repeated, with the least and the most times where the file says so.
    pub var: bool,
    pub var_min: Option<usize>,
    pub var_max: Option<usize>,
    /// Whether what counts is how often it is given.
    pub count: bool,
    /// The value it takes. A flag without one is a switch.
    pub arg: Option<Arg>,
    /// Whether a value must be attached with `=`.
    pub require_equals: bool,
    /// Whether it may be given without its value, and the value it then has.
    pub value_optional: bool,
    pub default_missing: Option<String>,
    /// Whether this switch accepts `=true` and `=false`.
    pub bool_value: bool,
    /// What the program uses when the flag is absent.
    pub default: Vec<String>,
    /// The environment variables that supply it, first to last.
    pub env: Vec<String>,
    /// The flags it silently replaces when it comes later.
    pub overrides: Vec<String>,
    /// Whether it must be given alone.
    pub exclusive: bool,
    /// The settings in the file's `config` that name one of its spellings.
    pub config: Vec<String>,
    /// As on [`Command`]: `action`, for a flag that prints help or a version, and
    /// `default_if`.
    pub undescribed: Vec<String>,
}

/// A positional argument, or the value of a flag.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Arg {
    pub name: String,
    /// Whether it must be given.
    pub required: bool,
    /// Whether it takes several words, with the fewest and the most where the file says so.
    pub var: bool,
    pub var_min: Option<usize>,
    pub var_max: Option<usize>,
    /// The character that splits one word into several values.
    pub delimiter: Option<char>,
    /// The word that ends its values and is not one of them.
    pub value_terminator: Option<String>,
    /// What a word must start with to be its value.
    pub sigil: Option<String>,
    /// What it does with `--`.
    pub double_dash: DoubleDash,
    /// What the program uses when it is absent.
    pub default: Vec<String>,
    /// The environment variables that supply it, first to last.
    pub env: Vec<String>,
}

/// How an argument treats `--` and words that start with a hyphen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum DoubleDash {
    /// From its first word on, every word is a value, as if `--` came before it. The value
    /// of a flag with `allow_hyphen_values` has this too.
    Automatic,
    /// `--` may come before it.
    Optional,
    /// `--` must come before it.
    Required,
    /// `--` is one of its values.
    Preserve,
}

/// Something a command can write to standard output.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Output {
    pub name: String,
    pub framing: Framing,
    /// Whether the command writes it when nothing selects another.
    pub default: bool,
    /// The switch that selects it, as the file spells it.
    pub select: Option<String>,
}

/// How to read an output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum Framing {
    /// Text, to its end.
    Text,
    /// One JSON value.
    Json,
    /// One JSON value on each line.
    Jsonl,
}

/// An exit code and what the file says it means.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ExitCode {
    pub code: i64,
    pub help: String,
}

/// Why a file was not read.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum Error {
    /// It is not a Usage file. The message is Usage's own, and the line counts from 1.
    Invalid {
        line: Option<usize>,
        message: String,
    },
    /// It asks for a Usage version that is later than 7.7.0 or that is not a version.
    Version(String),
    /// It takes part of its content from this other file. No other file is opened.
    OtherFile(String),
    /// It is too long or too deeply nested, or takes too much work or memory to read.
    Limit,
    /// The reader stopped on it without an answer.
    Failed,
}
