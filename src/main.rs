mod command_id;
mod commands;
mod compare;
mod document_url;
mod documents;
mod error;
mod exit;
mod findings;
mod json;
use openbindings_cli::kinds;
#[path = "kinds/commands.rs"]
mod kind_commands;
mod kind_data;
mod obi;
mod output;
mod parts;
mod resource_http;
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
        "schema add",
        "edit the document in your editor, then run ob validate; scripts use ob patch",
    ),
    (
        "schema set",
        "edit the document in your editor, then run ob validate; scripts use ob patch",
    ),
    (
        "dependency add",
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
            let _ = writeln!(io::stderr(), "ob: {error}");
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
        writeln!(
            io::stderr(),
            "error: ob has no {path} command\nhint: {hint}"
        )?;
        return Ok(2);
    }
    let mut command = commands::root();
    if words.first().is_none_or(|word| word != "validate")
        && let Some(text) = short_help(&command, &words)
    {
        write!(io::stdout(), "{text}")?;
        return Ok(0);
    }
    let is_validate = words.first().is_some_and(|word| word == "validate");
    let matches = match command.try_get_matches_from_mut(json_value_arguments(args)) {
        Ok(matches) => matches,
        Err(error) => {
            let code = if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                0
            } else {
                2
            };
            if error.use_stderr() {
                if is_validate {
                    validate_parser_error(&error)?;
                } else {
                    write!(io::stderr(), "{error}")?;
                }
            } else {
                write!(io::stdout(), "{error}")?;
            }
            return Ok(code);
        }
    };
    if let Some(("completion", sub)) = matches.subcommand()
        && let Some((shell, _)) = sub.subcommand()
    {
        let shell = match shell {
            "bash" => clap_complete::Shell::Bash,
            "fish" => clap_complete::Shell::Fish,
            "powershell" => clap_complete::Shell::PowerShell,
            "zsh" => clap_complete::Shell::Zsh,
            _ => unreachable!("parser limits completion shells"),
        };
        // Generate to memory so writing a closed pipe is handled without a generator panic.
        let mut output = Vec::new();
        clap_complete::generate(shell, &mut command, "ob", &mut output);
        io::stdout().write_all(&output)?;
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
    let Some(id) = CommandId::from_path(&path) else {
        // A group named without a subcommand, or a help topic: print its page.
        definition.print_long_help()?;
        if path != "ob schema" {
            writeln!(io::stdout())?;
        }
        return Ok(0);
    };
    if let Err(message) = syntax::validate(id, leaf, definition) {
        if id == CommandId::Validate {
            writeln!(
                io::stderr(),
                "error: {message}\nhint: ob validate --help shows the syntax"
            )?;
            return Ok(2);
        }
        if id == CommandId::Fmt {
            writeln!(io::stderr(), "error: {message}")?;
            return Ok(2);
        }
        writeln!(
            io::stderr(),
            "ob: {message}\nRun '{path} --help' for the intended syntax."
        )?;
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
    writeln!(
        io::stderr(),
        "ob: '{path}' is not implemented in this Rust command-surface build; no operation ran."
    )?;
    Ok(3)
}

/// Preserve the parser's layout while rendering terminal controls visibly.
fn validate_parser_error(error: &clap::Error) -> io::Result<()> {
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
fn json_value_arguments(args: Vec<std::ffi::OsString>) -> Vec<std::ffi::OsString> {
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
    if args == ["help", "validate", "-h"] {
        let path = "ob validate";
        return Some(commands::with_notice(path, commands::summary(path)?));
    }
    let mut words = args.iter().take_while(|word| *word != "--");
    let mut path = String::from("ob");
    let mut current = root;
    let mut seen = false;
    for word in words.by_ref() {
        if word == "-h" {
            seen = true;
            break;
        }
        match current.find_subcommand(word.as_ref()) {
            Some(sub) if !word.starts_with('-') => {
                path.push(' ');
                path.push_str(word);
                current = sub;
            }
            _ => break,
        }
    }
    if !seen && !words.any(|word| word == "-h") {
        return None;
    }
    let text = if path == "ob" {
        commands::ROOT_HELP
    } else {
        commands::summary(&path)?
    };
    Some(commands::with_notice(&path, text))
}
