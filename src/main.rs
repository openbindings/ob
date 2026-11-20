mod command_id;
mod commands;
mod exit;
mod findings;
mod install;
mod json;
mod kinds;
mod obi;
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
        "operation add",
        "edit the document in your editor, then run ob validate; scripts use ob patch",
    ),
    (
        "operation set",
        "edit the document in your editor, then run ob validate; scripts use ob patch",
    ),
    (
        "operation example",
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
    let Ok(args) = std::env::args_os()
        .skip(1)
        .map(|s| s.into_string())
        .collect::<Result<Vec<_>, _>>()
    else {
        writeln!(io::stderr(), "error: ob expects UTF-8 command arguments")?;
        return Ok(2);
    };
    if let Some((path, hint)) = removed_command(&args) {
        writeln!(
            io::stderr(),
            "error: ob has no {path} command\nhint: {hint}"
        )?;
        return Ok(2);
    }
    let mut command = commands::root();
    let matches = match command.try_get_matches_from_mut(std::env::args_os()) {
        Ok(matches) => matches,
        Err(error) => {
            if error.kind() == ErrorKind::DisplayHelp
                && let Some(text) = short_help(&command, &args)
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
            if error.use_stderr() {
                write!(io::stderr(), "{error}")?;
            } else {
                write!(io::stdout(), "{error}")?;
            }
            return Ok(code);
        }
    };
    if let Some(("completion", sub)) = matches.subcommand()
        && let Some((shell, _)) = sub.subcommand()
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
        writeln!(
            io::stderr(),
            "ob: {message}\nRun '{path} --help' for the intended syntax."
        )?;
        return Ok(2);
    }
    // This is the only domain dispatch boundary. Handlers receive validated
    // command input here; parsing/help must remain independent of SDK or host setup.
    if id == CommandId::Validate {
        return validate::run(leaf);
    }
    if let Some(result) = install::dispatch(id, leaf) {
        return result;
    }
    writeln!(
        io::stderr(),
        "ob: '{path}' is not implemented in this Rust command-surface build; no operation ran."
    )?;
    Ok(3)
}

/// A removed command typed as the leading words of the command line.
fn removed_command(args: &[String]) -> Option<(&'static str, &'static str)> {
    REMOVED.iter().copied().find(|(path, _)| {
        let words: Vec<_> = path.split(' ').collect();
        args.len() >= words.len() && args.iter().zip(&words).all(|(a, w)| a == w)
    })
}

/// `-h` prints the summary cut from the command's page (usage, first
/// paragraph, commands, options, examples, exit status); `--help` and
/// `ob help <command>` print the whole page.
fn short_help(root: &clap::Command, args: &[String]) -> Option<String> {
    if !args.iter().take_while(|s| *s != "--").any(|s| s == "-h") {
        return None;
    }
    let mut words = args.iter().map(String::as_str).peekable();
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
    let notice = commands::notice(&path);
    Some(if notice.is_empty() {
        text.to_owned()
    } else {
        format!("{notice}\n\n{}\n", text.trim_end())
    })
}

#[cfg(test)]
#[path = "../tests/support/install_kind.rs"]
mod install_fake;
