// The command surface: one clap Command per help page. The family modules hold
// the pages; this module holds the helpers they call and assembles the root.
mod documents;
mod help;
mod runtime;
mod service;
mod shortcuts;
mod sources;

pub(crate) use help::{ROOT_HELP, described, root_summary};

/// The summary `-h` prints for a command: the cut of its full page.
pub(crate) fn page_summary(command: &Command) -> String {
    // Rendered on its own, a command would gain clap's help subcommand,
    // which the root turns off for the whole tree.
    let mut page = command.clone().disable_help_subcommand(true);
    help::summary(&page.render_long_help().to_string())
}

use clap::{Arg, ArgAction, Command, ValueHint};

const TOPICS: &[(&str, &str)] = &[
    ("native", include_str!("../install/help/native.txt")),
    ("obi", include_str!("../install/help/obi.txt")),
    ("documents", include_str!("../install/help/documents.txt")),
    ("commands", include_str!("../install/help/commands.txt")),
    ("exit-codes", include_str!("../install/help/exit-codes.txt")),
    ("output", include_str!("../install/help/output.txt")),
    ("interfaces", include_str!("../install/help/interfaces.txt")),
    ("validation", include_str!("../install/help/validation.txt")),
    (
        "compatibility",
        include_str!("../install/help/compatibility.txt"),
    ),
    ("merging", include_str!("../install/help/merging.txt")),
    ("bundling", include_str!("../install/help/bundling.txt")),
    ("formatting", include_str!("../install/help/formatting.txt")),
    (
        "adding-sources",
        include_str!("../install/help/adding-sources.txt"),
    ),
    (
        "pulling-sources",
        include_str!("../install/help/pulling-sources.txt"),
    ),
    ("invoking", include_str!("../install/help/invoking.txt")),
    ("openapi", include_str!("../kinds/openapi_r3/help.txt")),
    ("programs", include_str!("../install/help/programs.txt")),
    ("sign-ins", include_str!("../install/help/sign-ins.txt")),
    (
        "kind-support",
        include_str!("../install/help/kind-support.txt"),
    ),
    ("delegation", include_str!("../install/help/delegation.txt")),
];

fn editions(page: &str) -> std::borrow::Cow<'_, str> {
    if page.contains("{editions}") {
        page.replace("{editions}", &crate::kinds::edition_names("and"))
            .into()
    } else {
        page.into()
    }
}

pub(crate) fn topic(name: &str) -> Option<std::borrow::Cow<'static, str>> {
    TOPICS
        .iter()
        .find_map(|(key, text)| (*key == name).then(|| editions(text)))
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
        .hide(command.is_hide_set())
}

pub(crate) fn root() -> Command {
    let mut commands: Vec<_> = documents::commands()
        .into_iter()
        .chain(sources::commands())
        .chain(service::commands())
        .chain(shortcuts::commands())
        .chain(runtime::commands())
        .collect();
    commands.push(
        page(
            "describe",
            "Print an interface for the commands of ob or of a local file",
            "Print an interface for the commands of ob or of a local file\n\nUsage: ob describe [<obi>]\n\nWith no argument, print the built-in command interface. With a file,\nprint its commands.\nThe result names the full file path. Edits at that path count at the next\ncall. As with ob invoke, a local file takes precedence over a shortcut of\nthe same name here.\n\nArguments:\n  <obi>    A local interface file or a shortcut to a file\n\nOptions:\n  -h, --help    Print help (see a summary with '-h')\n\nExit status:\n  0    Wrote the command interface\n  2    Bad arguments, a command conflict or a file ob cannot read or describe\n  3    The file declares a version outside the 0.2 line, does not conform or\n       cannot be judged\n  See 'ob help exit-codes'.",
            "ob describe [<obi>]",
        )
        .arg(positional("obi", false, false)),
    );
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
        .subcommands(TOPICS.iter().map(|&(name, text)| {
            Command::new(name)
                .about("Help topic")
                .override_usage(HELP_USAGE)
                .override_help(editions(text.trim_end()))
        }));
    commands.push(help);
    value_hints(
        Command::new("ob")
            .bin_name("ob")
            .disable_help_subcommand(true)
            .version(version())
            .about("Work with OpenBindings interface documents")
            .override_usage("ob <command> [options]")
            .override_help(ROOT_HELP)
            .subcommands(commands),
    )
}

/// The version line `ob --version` prints after `ob`: this ob's version, and
/// the OpenBindings release and revision it applies, so a CI log records
/// which text the run was judged by (spine, section 3; choice 3).
fn version() -> String {
    format!(
        "{} (OpenBindings {}, revision {})",
        env!("CARGO_PKG_VERSION"),
        openbindings::APPLIED_SPEC_RELEASE,
        &openbindings::APPLIED_SPEC_REVISION[..7]
    )
}

/// What a shell offers for each value, so completion never offers a file
/// name where a name, a kind, a number or a JSON value belongs: files for
/// the arguments that take a document or a path to write, folders for one
/// that takes a folder, and nothing else. Fixed choices are offered either way.
fn value_hints(command: Command) -> Command {
    command
        .mut_args(|arg| {
            if !arg.get_action().takes_values() {
                return arg;
            }
            let hint = match arg.get_id().as_str() {
                "obi" | "delegate-obi" | "before" | "after" | "shared-contract" | "from"
                | "out" | "file" => ValueHint::FilePath,
                "folder" => ValueHint::DirPath,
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
    Command::new(name)
        .about(summary)
        .override_usage(usage)
        .override_help(editions(text))
}

fn leaf(
    name: &'static str,
    summary: &'static str,
    text: &'static str,
    usage: &'static str,
) -> Command {
    let command = page(name, summary, text, usage);
    if !usage.starts_with("ob source add ")
        && !matches!(
            name,
            "validate" | "show" | "compat" | "merge" | "pull" | "invoke"
        )
    {
        return command;
    }
    // Extend the generated pages and the tree together, including completion.
    let mut rows = String::from(
        "      --native               Native references in detail (see 'ob help native')
      --native-file <uri> <file>  Register exact bytes (repeatable)
      --native-absent <uri>  Confirm absence (repeatable)
",
    );
    let files = |name| {
        repeated(name)
            .num_args(2)
            .value_names(["uri", "file"])
            .requires("native")
    };
    let absent = |name| repeated(name).value_name("uri").requires("native");
    let mut command = command
        .arg(boolean("native"))
        .arg(files("native-file"))
        .arg(absent("native-absent"));
    if name == "show" {
        rows.push_str("      --effective            Include selection and chain with -F json\n");
        rows.push_str("      --part-json            Read <part> as a JSON string\n");
        command = command.arg(boolean("part-json").requires_all(["native", "part"]));
        command = command.arg(boolean("effective").requires_all(["native", "part"]));
    }
    if name == "validate" {
        rows.push_str(
            "      --schema-file <uri> <file>  Supply an external JSON Schema for values\n",
        );
        command = command.arg(files("schema-file"));
    }
    if matches!(name, "compat" | "merge") {
        rows.push_str(
            "      --other-native-file <uri> <file>  Register for operand two
      --other-native-absent <uri>  Confirm absence for operand two
",
        );
        command = command
            .arg(files("other-native-file"))
            .arg(absent("other-native-absent"));
    }
    // Keep both source pages under the help line limit.
    let page = editions(text).replace(
        "needs, named by its added binding's key\n                               (repeatable)",
        "needs (repeatable by added binding key)",
    );
    let page = if usage.starts_with("ob source add ") {
        page.replace("The exact kind; asked at a terminal when\n                               omitted", "Exact kind, prompted at a terminal if omitted")
            .replace("With --check, print nothing; answer\n                               through the exit status", "With --check, return only the exit status")
    } else {
        page
    };
    command.override_help(page.replacen("\nOptions:\n", &format!("\nOptions:\n{rows}"), 1))
}

fn group(
    name: &'static str,
    summary: &'static str,
    text: &'static str,
    usage: &'static str,
) -> Command {
    page(name, summary, text, usage)
}

// An argument's text is its page's row ([described]).
fn positional(name: &'static str, required: bool, repeated: bool) -> Arg {
    let arg = Arg::new(name).value_name(name).required(required);
    if repeated {
        arg.num_args(1..)
    } else {
        arg.num_args(1)
    }
}

fn text(name: &'static str) -> Arg {
    Arg::new(name).long(name).action(ArgAction::Set)
}

fn repeated(name: &'static str) -> Arg {
    text(name).action(ArgAction::Append)
}

/// A flag, which takes no value: `--dry-run`, never `--dry-run=false`
/// (section 3, choice 79).
fn boolean(name: &'static str) -> Arg {
    Arg::new(name).long(name).action(ArgAction::SetTrue)
}

fn duration(name: &'static str) -> Arg {
    text(name)
        .allow_negative_numbers(true)
        .value_parser(crate::syntax::duration)
}

fn choice(name: &'static str, allowed: &'static [&'static str]) -> Arg {
    text(name).value_parser(clap::builder::PossibleValuesParser::new(
        allowed.iter().copied(),
    ))
}

/// `--name` alone, or `--name=<value>`, repeatable: `--apply` applies every
/// proposal and `--apply=<entry>` a named one. The option alone reaches the
/// command as an empty value, which stands for "every". An empty value
/// typed after `=`, as `--apply="$EMPTY"` gives one, names nothing, so the
/// parser refuses it rather than read it as the option alone.
fn optional_value(name: &'static str, value: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .value_name(value)
        .num_args(0..=1)
        .require_equals(true)
        .default_missing_value(ALONE)
        .value_parser(clap::builder::TypedValueParser::map(
            clap::builder::NonEmptyStringValueParser::new(),
            |value| if value == ALONE { String::new() } else { value },
        ))
        .action(ArgAction::Append)
}

/// What an optional-value option given alone parses from. A command-line
/// word cannot hold a NUL, so no value typed after `=` is this one.
const ALONE: &str = "\0";

fn format(allowed: &'static [&'static str]) -> Arg {
    text("format")
        .short('F')
        .value_parser(clap::builder::PossibleValuesParser::new(
            allowed.iter().copied(),
        ))
        .default_value(allowed[0])
}

/// The shells `ob completion <shell>` prints a script for.
const SHELLS: [&str; 4] = ["bash", "zsh", "fish", "powershell"];

fn completion() -> Command {
    Command::new("completion")
        .about("Print a shell completion script")
        .override_usage("ob completion <shell>")
        .override_help(include_str!("../install/help/completion.txt").trim_end())
        .arg(
            positional("shell", true, false)
                .value_parser(clap::builder::PossibleValuesParser::new(SHELLS)),
        )
}

mod own_bindings;
pub(crate) mod own_description;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod usage_file;
