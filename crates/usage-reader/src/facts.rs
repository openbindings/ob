//! What the kind `local.usage-7.7.r1` needs from a Usage file. The module in `guest/` writes
//! these as JSON and this crate reads them back, and both compile this file.
use serde::{Deserialize, Serialize};

/// The command line that one Usage file describes.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Cli {
    /// The program's name. It holds no path separator and does not say where the program is.
    pub bin: String,
    /// Whether the program takes a word from the name it is run under, unless that is `bin`.
    pub multicall: bool,
    /// Whether `config` has a word that Usage 7.7.0 does not have. It may be a setting for any
    /// flag, beside those that [`Flag::config`] names.
    pub unknown_setting: bool,
    /// Every command, each before the commands below it. The first is the program itself.
    /// [`Cli::command`] finds the one that a binding names.
    pub commands: Vec<Command>,
}

/// One command.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Command {
    /// The names that select it, from the program down. Empty for the program itself.
    pub path: Vec<String>,
    /// Other words that the tool accepts for the last of those names.
    pub aliases: Vec<String>,
    /// Why no binding can use it.
    pub refusal: Option<Refusal>,
    /// Whether the tool finds more commands below it by running another program.
    pub(crate) mount: bool,
    /// The flags that can follow its name: its own in the file's order, then the `global` ones
    /// of the commands above it, nearest command first. A nearer flag, also one that is not
    /// here, replaces a `global` one of the same name. Two flags here can still share a name,
    /// and can share a spelling.
    pub flags: Vec<Flag>,
    /// How many flags at the start are declared here, including flags from a flagset.
    /// A declaration here can be identical to one above it.
    pub declared_flags: usize,
    /// Its arguments in the file's order.
    pub args: Vec<Arg>,
    /// The outputs it can write, inherited ones included and hidden ones left out. Each has
    /// its own name.
    pub outputs: Vec<Output>,
    /// The spelling of the flag whose value names the output. The command itself has that flag,
    /// or it is `global` above.
    pub select: Option<String>,
    /// What the file says about exit statuses.
    pub exit_codes: Vec<ExitCode>,
    /// The properties of Usage with these names.
    pub allow_missing_positional: bool,
    pub args_conflicts_with_subcommands: bool,
    pub external_subcommand: bool,
    pub restart_token: Option<String>,
    pub subcommand_precedence_over_arg: bool,
    /// Whether this command or one above it has `dont_delimit_trailing_values`.
    pub dont_delimit_trailing_values: bool,
}

/// A flag.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Flag {
    /// Its first long spelling, or its first letter when it has no long one, without hyphens.
    pub name: String,
    /// Its long spellings, without hyphens.
    pub long: Vec<String>,
    /// Its spellings of one letter, without the hyphen.
    pub short: Vec<char>,
    /// The spelling that turns it off, hyphens included.
    pub negate: Option<String>,
    /// Why a call cannot give it.
    pub refusal: Option<Refusal>,
    /// What in its declaration has no known meaning, such as a word that Usage 7.7.0 does not
    /// have. The command that declares it is refused, and so are the commands below when it is
    /// `global`. A call of another command below is refused if it gives this flag.
    pub unclear: Option<String>,
    /// Whether the commands below accept it after their own names too.
    pub global: bool,
    /// Whether its declaration requires it, without a condition. A call can still leave it out
    /// when a default, a variable or a setting supplies it.
    pub required: bool,
    /// Whether it can be given several times.
    pub var: bool,
    /// The value it takes. A flag without one is a switch.
    pub arg: Option<Arg>,
    /// Whether the value must be attached with `=`.
    pub require_equals: bool,
    /// Whether this switch accepts `=true` and `=false`.
    pub bool_value: bool,
    /// What the tool uses when it is not given. `arg` can have a default of its own, and so it
    /// is with `env`.
    pub default: Vec<String>,
    /// Whether another flag can supply its value.
    pub default_if: bool,
    /// The environment variables that supply it, first to last.
    pub env: Vec<String>,
    /// The settings in the file's `config` that name one of its spellings.
    pub config: Vec<String>,
    /// The spellings of flags that it replaces.
    pub overrides: Vec<String>,
    /// Whether it must be given alone.
    pub exclusive: bool,
    /// Whether it prints help or a version instead of running the command.
    pub action: bool,
}

/// An argument, or the value of a flag.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Arg {
    /// Its name, or the first of several.
    pub name: String,
    /// Why a call cannot give it.
    pub refusal: Option<Refusal>,
    /// Whether its declaration requires it, without a condition. A call can still leave it out
    /// when a default, a variable or a setting supplies it.
    pub required: bool,
    /// Whether it takes several words, and the most it takes.
    pub var: bool,
    pub var_max: Option<usize>,
    /// The character that splits one word into several values.
    pub delimiter: Option<char>,
    /// The word that ends its values and is not one of them.
    pub value_terminator: Option<String>,
    /// What a word must start with to be its value.
    pub sigil: Option<String>,
    /// What it does with `--`.
    pub double_dash: DoubleDash,
    /// What the tool uses when it is not given.
    pub default: Vec<String>,
    /// The environment variables that supply it, first to last.
    pub env: Vec<String>,
}

/// How an argument treats `--` and words that start with a hyphen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum DoubleDash {
    /// From its first word on, every word is a value, as if `--` came before it. The value of a
    /// flag has this for `allow_hyphen_values`, and for nothing else.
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
    /// Why a call cannot read it.
    pub refusal: Option<Refusal>,
    pub framing: Framing,
    /// Whether the command writes it when nothing selects another.
    pub default: bool,
    /// The spelling of the switch that selects it.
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

/// An exit status and what the file says it means.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ExitCode {
    pub code: i64,
    pub help: String,
}

/// Why something cannot be used, in the words that `ob` shows.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Refusal {
    pub class: Class,
    pub message: String,
}

/// The kind's classes of refusal that this crate gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum Class {
    /// Data that the kind's rules do not allow.
    NotValid,
    /// A binding that does not fit the file.
    Unusable,
    /// Something that this version of the kind leaves out.
    Excluded,
    /// A limit of this reader, or a file that Usage's own reader refuses.
    NotSupported,
}

impl Refusal {
    pub(crate) fn new(class: Class, message: impl Into<String>) -> Self {
        Self {
            class,
            message: message.into(),
        }
    }
}
