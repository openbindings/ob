// The command surface: one clap Command per page of the surface draft. The
// family modules are generated from the draft's help pages; this module holds
// the helpers they call and assembles the root.
mod add_parts;
mod documents;
mod help;
mod operation_add;
mod parts;
mod service;
mod sources;

pub(crate) use add_parts::schema_value_argument;
pub(crate) use help::{ROOT_HELP, summary};

use clap::{Arg, ArgAction, Command, ValueHint};

const VALIDATE_NOTICE: &str =
    "PREVIEW: A URL is read only as an origin,\nlooked up at /.well-known/openbindings.";
pub(crate) fn notice(path: &str) -> &'static str {
    if path == "ob validate" {
        VALIDATE_NOTICE
    } else {
        ""
    }
}
pub(crate) fn with_notice(path: &str, text: &str) -> String {
    if path == "ob validate" {
        format!("{VALIDATE_NOTICE}\n\n{text}")
    } else {
        text.to_owned()
    }
}
const TOPICS: [(&str, &str); 4] = [
    ("obi", include_str!("../install/help/obi.txt")),
    ("documents", include_str!("../install/help/documents.txt")),
    ("exit-codes", include_str!("../install/help/exit-codes.txt")),
    ("output", include_str!("../install/help/output.txt")),
];

pub(crate) fn topic(name: &str) -> Option<&'static str> {
    TOPICS
        .iter()
        .find_map(|(key, text)| (*key == name).then_some(*text))
}

/// Every word of `ob help` names a command or a topic, so a parser error
/// anywhere below it shows the drafted usage.
const HELP_USAGE: &str = "ob help [<command>...]";

fn help_branch(command: &Command) -> Command {
    // Model the help tree for shell generators without exposing topics as root commands.
    let mut rendered = command.clone();
    Command::new(command.get_name().to_owned())
        .about(command.get_about().cloned().unwrap_or_default())
        .override_usage(HELP_USAGE)
        .override_help(rendered.render_long_help())
        .subcommands(command.get_subcommands().map(help_branch))
}

pub(crate) fn root() -> Command {
    let mut commands: Vec<_> = documents::commands()
        .into_iter()
        .chain(parts::commands())
        .chain(sources::commands())
        .chain(service::commands())
        .collect();
    commands.push(completion());
    let help = Command::new("help")
        .about("Print help for a command or a topic")
        .override_usage(HELP_USAGE)
        .override_help(include_str!("../install/help/help.txt").trim_end())
        .subcommand(
            Command::new("help")
                .about("Print help for a command or a topic")
                .override_usage(HELP_USAGE)
                .override_help(include_str!("../install/help/help.txt").trim_end()),
        )
        .subcommands(commands.iter().map(help_branch))
        .subcommands(TOPICS.map(|(name, text)| {
            Command::new(name)
                .about("Help topic")
                .override_usage(HELP_USAGE)
                .override_help(text.trim_end())
        }));
    commands.push(help);
    value_hints(
        Command::new("ob")
            .disable_help_subcommand(true)
            .version(env!("CARGO_PKG_VERSION"))
            .about("Work with OpenBindings interface documents")
            .override_usage("ob <command> [options]")
            .override_help(ROOT_HELP)
            .subcommands(commands),
    )
}

/// What a shell offers for each value, so completion never offers a file
/// name where a name, a kind, a number or a JSON value belongs: files for
/// the arguments that take a document or a path to write, URLs for
/// fetch's <url>, and nothing else. Fixed choices are offered either way.
fn value_hints(command: Command) -> Command {
    command
        .mut_args(|arg| {
            if !arg.get_action().takes_values() {
                return arg;
            }
            let hint = match arg.get_id().as_str() {
                "obi" | "delegate-obi" | "before" | "after" | "shared-contract" | "from"
                | "patch" | "out" => ValueHint::FilePath,
                "url" => ValueHint::Url,
                _ => ValueHint::Other,
            };
            arg.value_hint(hint)
        })
        .mut_subcommands(value_hints)
}

/// A command whose `--help` is its drafted page, printed as written. Clap
/// still parses the arguments declared on it and prints its own usage errors.
fn page(
    name: &'static str,
    summary: &'static str,
    text: &'static str,
    usage: &'static str,
) -> Command {
    let path = usage.split(" [").next().unwrap_or(usage);
    let notice = if name == "validate" {
        VALIDATE_NOTICE
    } else {
        notice(path)
    };
    let help = if notice.is_empty() {
        text.to_owned()
    } else {
        format!("{notice}\n\n{text}")
    };
    Command::new(name)
        .about(summary)
        .override_usage(usage)
        .override_help(help)
}

fn leaf(
    name: &'static str,
    summary: &'static str,
    text: &'static str,
    usage: &'static str,
) -> Command {
    page(name, summary, text, usage)
}

fn group(
    name: &'static str,
    summary: &'static str,
    text: &'static str,
    usage: &'static str,
) -> Command {
    page(name, summary, text, usage)
}

fn positional(name: &'static str, help: &'static str, required: bool, repeated: bool) -> Arg {
    let arg = Arg::new(name)
        .value_name(name)
        .help(help)
        .required(required);
    if repeated {
        arg.num_args(1..)
    } else {
        arg.num_args(1)
    }
}

fn text(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name).long(name).help(help).action(ArgAction::Set)
}

fn repeated(name: &'static str, help: &'static str) -> Arg {
    text(name, help).action(ArgAction::Append)
}

fn boolean(name: &'static str, help: &'static str) -> Arg {
    text(name, help)
        .num_args(0..=1)
        .require_equals(true)
        .default_missing_value("true")
        .default_value("false")
        .value_name("BOOL")
        .hide_default_value(true)
        .hide_possible_values(true)
        .value_parser(clap::value_parser!(bool))
}

fn integer(name: &'static str, help: &'static str) -> Arg {
    text(name, help)
        .allow_negative_numbers(true)
        .value_parser(clap::value_parser!(i64))
}

fn duration(name: &'static str, help: &'static str) -> Arg {
    text(name, help)
        .allow_negative_numbers(true)
        .value_parser(crate::syntax::duration)
}

fn choice(name: &'static str, help: &'static str, allowed: &'static [&'static str]) -> Arg {
    text(name, help).value_parser(clap::builder::PossibleValuesParser::new(
        allowed.iter().copied(),
    ))
}

/// `--name` alone, or `--name=<value>`, repeatable: `--force` applies every
/// proposal and `--force=<entry>` a named one. An empty value stands for
/// "every"; the grammar refuses the two forms together.
fn optional_value(name: &'static str, help: &'static str, value: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .help(help)
        .value_name(value)
        .num_args(0..=1)
        .require_equals(true)
        .default_missing_value("")
        .action(ArgAction::Append)
}

fn format(allowed: &'static [&'static str]) -> Arg {
    text("format", "Output format")
        .short('F')
        .value_parser(clap::builder::PossibleValuesParser::new(
            allowed.iter().copied(),
        ))
        .default_value(allowed[0])
}

/// The shells `ob completion <shell>` prints a script for.
pub(crate) const SHELLS: [&str; 4] = ["bash", "zsh", "fish", "powershell"];

fn completion() -> Command {
    Command::new("completion")
        .about("Print a shell completion script")
        .override_usage("ob completion <shell>")
        .override_help(include_str!("../install/help/completion.txt").trim_end())
        .arg(
            positional("shell", "bash, zsh, fish, or powershell", true, false)
                .value_parser(clap::builder::PossibleValuesParser::new(SHELLS)),
        )
}

#[cfg(test)]
mod tests;
