mod command_id;
mod commands;
mod compare;
mod documents;
mod error;
mod exit;
mod findings;
mod install;
#[cfg(test)]
#[path = "../tests/support/install_kind.rs"]
mod install_fake;
mod installed_kinds;
mod json;
use openbindings_cli::kinds;
#[path = "kinds/commands.rs"]
mod kind_commands;
mod kind_data;
mod network;
mod obi;
mod output;
mod parts;
mod schema;
mod service;
#[cfg(test)]
#[path = "../tests/support/service_cases.rs"]
mod service_cases;
#[cfg(test)]
#[path = "../tests/support/source_cases.rs"]
mod source_cases;
mod sources;
mod storage;
mod syntax;
mod text;
mod validate;
mod values;

use clap::error::ErrorKind;
use command_id::CommandId;
use std::{
    io::{self, Write},
    process::ExitCode,
};

/// Commands the surface removed or renamed, each with the hint the draft
/// gives (spine, section 3, "Help and completion").
const REMOVED: &[(&str, &str)] = &[
    (
        "set",
        "edit the document in your editor, then run ob validate; scripts use ob patch",
    ),
    (
        "edit",
        "edit the document in your editor, then run ob validate; scripts use ob patch",
    ),
    (
        "operation set",
        "edit the document in your editor, then run ob validate; scripts use ob patch",
    ),
    (
        "source set",
        "edit the document in your editor, then run ob validate; scripts use ob patch",
    ),
    (
        "schema set",
        "edit the document in your editor, then run ob validate; scripts use ob patch",
    ),
    (
        "dependency set",
        "edit the document in your editor, then run ob validate; scripts use ob patch",
    ),
    (
        "dependency rename",
        "edit the document in your editor, then run ob validate; scripts use ob patch",
    ),
    (
        "dependency remove",
        "edit the document in your editor, then run ob validate; scripts use ob patch",
    ),
    (
        "binding set",
        "edit the document in your editor, then run ob validate; scripts use ob patch",
    ),
    (
        "binding rename",
        "edit the document in your editor, then run ob validate; scripts use ob patch",
    ),
    (
        "binding remove",
        "edit the document in your editor, then run ob validate; scripts use ob patch",
    ),
    (
        "synthesize",
        "ob source add adds a source; ob source pull pulls its operations in",
    ),
    (
        "source import",
        "ob source add adds a source; ob source pull pulls its operations in",
    ),
    (
        "source inspect",
        "ob source pull --dry-run shows what a pull would add; ob kind describe shows what a kind reads",
    ),
    (
        "status",
        "ob source pull --check checks a document against its sources",
    ),
    (
        "source status",
        "ob source pull --check checks a document against its sources",
    ),
    (
        "kind check",
        "ob kind list --supports <op> lists what this ob supports; ob kind describe describes a kind",
    ),
    (
        "delegate roles",
        "ob delegate jobs lists the jobs and their rule",
    ),
    (
        "version",
        "ob --version prints the version; ob describe describes this ob",
    ),
];

fn main() -> ExitCode {
    service::no_core_dumps();
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(error) => {
            let _ = output::diagnostic(&mut io::stderr().lock(), "error", error);
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<u8> {
    let args: Vec<_> = std::env::args_os().collect();
    // Only the preliminary command-name scan needs Unicode. Clap gets the original bytes.
    let words: Vec<_> = args
        .iter()
        .skip(1)
        .map(|arg| arg.to_string_lossy())
        .collect();
    if let Some((path, hint)) = removed_command(&words) {
        let mut err = io::stderr().lock();
        output::diagnostic(&mut err, "error", format_args!("ob has no {path} command"))?;
        output::diagnostic(&mut err, "hint", hint)?;
        return Ok(2);
    }
    let mut command = commands::root();
    let short = short_help(&command, &words);
    let matches = match command.try_get_matches_from_mut(json_value_arguments(args.clone())) {
        Ok(matches) => matches,
        Err(error) => {
            if error.kind() == ErrorKind::DisplayHelp
                && let Some(text) = short
            {
                write!(io::stdout(), "{text}")?;
                return Ok(0);
            }
            let code = if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                0
            } else {
                2
            };
            if let Some(path) = format_option_unknown(&command, &words, &error) {
                let mut err = io::stderr().lock();
                output::diagnostic(&mut err, "error", format_args!("{path} takes no -F option"))?;
                output::diagnostic(
                    &mut err,
                    "hint",
                    format_args!("{path} --help lists its options"),
                )?;
            } else if error.use_stderr() {
                parser_error(&error)?;
            } else {
                write!(io::stdout(), "{error}")?;
            }
            return Ok(code);
        }
    };
    if let Some(("completion", sub)) = matches.subcommand()
        && let Some(shell) = sub.get_one::<String>("shell")
    {
        install::completion::write(shell, &mut command, &mut io::stdout().lock())?;
        return Ok(0);
    }

    let mut path = String::from("ob");
    let mut leaf = &matches;
    let mut definition = &mut command;
    while let Some((name, nested)) = leaf.subcommand() {
        path.push(' ');
        path.push_str(name);
        leaf = nested;
        definition = definition
            .find_subcommand_mut(name)
            .expect("parsed command exists");
    }
    if path == "ob help" {
        command.print_long_help()?;
        return Ok(0);
    }
    let Some(id) = CommandId::from_path(&path) else {
        // A group named without a subcommand, or a help topic: print its page.
        definition.print_long_help()?;
        return Ok(0);
    };
    if let Err(message) = syntax::validate(id, leaf, definition) {
        let mut err = io::stderr().lock();
        output::diagnostic(&mut err, "error", message)?;
        if id != CommandId::Fmt {
            output::diagnostic(
                &mut err,
                "hint",
                format_args!("{path} --help shows the syntax"),
            )?;
        }
        return Ok(2);
    }
    if let Some(command) = schema::Command::from_id(id) {
        return schema::run(command, leaf);
    }
    if sources::handles(id) {
        return sources::run(id, leaf);
    }
    if let Some(status) = service::run(id, leaf) {
        return status;
    }
    if let Some(result) = install::dispatch(id, leaf) {
        return result;
    }
    // This is the only domain dispatch boundary. Handlers receive validated
    // command input here; parsing/help must remain independent of SDK or host setup.
    if matches!(
        id,
        CommandId::Init | CommandId::Show | CommandId::Fmt | CommandId::Patch
    ) {
        return documents::run(id, leaf);
    }
    if id == CommandId::Validate {
        return validate::run(leaf);
    }
    if matches!(id, CommandId::Diff | CommandId::Compat | CommandId::Merge) {
        return compare::run(id, leaf);
    }
    if matches!(id, CommandId::KindList | CommandId::KindDescribe) {
        return kind_commands::run(id, leaf);
    }
    if parts::handles(id) {
        return parts::run(id, leaf);
    }
    output::diagnostic(
        &mut io::stderr().lock(),
        "error",
        format_args!("{path} is not implemented in this build; no operation ran"),
    )?;
    Ok(3)
}

/// The command a `-F` was given to when that command has no `-F`: clap's
/// tip would tell the user to pass `-F` as a value.
fn format_option_unknown(
    root: &clap::Command,
    args: &[std::borrow::Cow<'_, str>],
    error: &clap::Error,
) -> Option<String> {
    use clap::error::{ContextKind, ContextValue};
    let Some(ContextValue::String(arg)) = error.get(ContextKind::InvalidArg) else {
        return None;
    };
    if error.kind() != ErrorKind::UnknownArgument
        || !(arg.starts_with("-F") || arg.starts_with("--format"))
    {
        return None;
    }
    let mut path = String::from("ob");
    let mut current = root;
    for word in args.iter().take_while(|word| *word != "--") {
        if let Some(sub) = current.find_subcommand(word.as_ref()) {
            path.push(' ');
            path.push_str(word);
            current = sub;
        }
    }
    Some(path)
}

/// Preserve the parser's layout while rendering terminal controls visibly.
fn parser_error(error: &clap::Error) -> io::Result<()> {
    let mut stderr = io::stderr().lock();
    let rendered = error.to_string();
    for line in rendered.split_inclusive('\n') {
        if let Some(line) = line.strip_suffix('\n') {
            writeln!(stderr, "{}", text::visible(line))?;
        } else {
            write!(stderr, "{}", text::visible(line))?;
        }
    }
    Ok(())
}

/// Clap's negative-number grammar omits signed exponents. Attach an admitted negative
/// JSON token to its value option without making unrelated flags valid as operands.
fn json_value_arguments(mut args: Vec<std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    if args.get(1..3).is_some_and(|path| path == ["schema", "add"]) {
        commands::schema_value_argument(&mut args[3..]);
        return args;
    }
    let operation_add = args
        .get(1..3)
        .is_some_and(|path| path == ["operation", "add"]);
    let uses_value_options = operation_add
        || args.get(1).is_some_and(|arg| arg == "validate")
        || args
            .get(1..4)
            .is_some_and(|path| path == ["operation", "example", "add"]);
    if !uses_value_options {
        return args;
    }
    let mut words = args.into_iter().peekable();
    let mut normalized = Vec::with_capacity(words.len());
    while let Some(mut word) = words.next() {
        if word == "--" {
            normalized.push(word);
            normalized.extend(words);
            break;
        }
        let takes_json = matches!(word.to_str(), Some("--input" | "--output"))
            || (operation_add && word == "--examples");
        if takes_json
            && let Some(value) = words.next_if(|word| word.to_str().is_some_and(is_negative_json))
        {
            word.push("=");
            word.push(value);
        }
        normalized.push(word);
    }
    normalized
}

fn is_negative_json(value: &str) -> bool {
    value.as_bytes().starts_with(b"-")
        && value.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
        && openbindings::JsonValue::parse(value).is_ok()
}

/// A removed command typed as the leading words of the command line.
fn removed_command(args: &[std::borrow::Cow<'_, str>]) -> Option<(&'static str, &'static str)> {
    REMOVED.iter().copied().find(|(path, _)| {
        let words: Vec<_> = path.split(' ').collect();
        args.len() >= words.len() && args.iter().zip(&words).all(|(a, w)| a == w)
    })
}

/// `-h` prints the summary cut from the command's page (usage, first
/// paragraph, commands, options, examples, exit status); `--help` and
/// `ob help <command>` print the whole page.
fn short_help(root: &clap::Command, args: &[std::borrow::Cow<'_, str>]) -> Option<String> {
    if !args.iter().take_while(|s| *s != "--").any(|s| s == "-h") {
        return None;
    }
    let mut words = args.iter().map(|word| word.as_ref()).peekable();
    let mut path = String::from("ob");
    let mut current = root;
    if words.peek() == Some(&"help") {
        words.next();
        match words.peek() {
            Some(&"-h") => return commands::summary("ob help").map(str::to_owned),
            Some(topic) if commands::topic(topic).is_some() => {
                return commands::topic(topic).map(str::to_owned);
            }
            _ => (),
        }
    }
    for word in words {
        let Some(sub) = current.find_subcommand(word) else {
            break;
        };
        path.push(' ');
        path.push_str(word);
        current = sub;
    }
    let text = if path == "ob" {
        commands::ROOT_HELP
    } else {
        commands::summary(&path)?
    };
    Some(text.to_owned())
}
