//! Asks a person at a terminal for what the words of a command leave out. An
//! answer becomes the word that they could have typed, so one reader judges both.
//! All of it is before the call, which starts whole or not at all.
use super::operations;
use crate::{output, service, text};
use ob_expose::{Command, Opt, Read, Refusal};
use std::io::Write;

/// Reads the words after the command `shown`, and asks for each option that is
/// required and missing. Where a value is not given, the refusal is the one that
/// a script gets. `from` says where the document came from.
pub(super) fn read(
    from: Option<&str>,
    shown: &str,
    command: &Command,
    words: &[String],
) -> Result<Read, Refusal> {
    let read = command.read(words);
    let Err(Refusal::Missing(names)) = &read else {
        return read;
    };
    // One that is too deep in a large schema to be listed is for the options.
    let options: Option<Vec<_>> = names.iter().map(|name| option(command, name)).collect();
    let Some(options) = options else {
        return read;
    };
    let named: Vec<_> = names.iter().map(|name| format!("--{name}")).collect();
    say(&format!(
        "ob {shown} lacks {}.{}",
        text::series(&named, "and"),
        from.map_or(String::new(), |from| format!(" {from}"))
    ));
    let mut words = words.to_vec();
    for option in &options {
        if !answered(command, option, &mut words) {
            return read;
        }
    }
    command.read(&words)
}

fn option(command: &Command, name: &str) -> Option<Opt> {
    let above = name.rsplit_once('.').map(|(above, _)| above);
    let mut options = command.members(above).options.into_iter();
    options.find(|option| option.name == name)
}

/// Asks for one option until an answer fits, and adds it to the words. False
/// where a person gives none.
fn answered(command: &Command, option: &Opt, words: &mut Vec<String>) -> bool {
    let name = format!("--{}", text::visible(&option.name));
    let hide = option.format.as_deref() == Some("password");
    let question = match (hide, option.many) {
        (true, false) => format!("  {name} (not echoed):"),
        (true, true) => format!("  {name} (not echoed; Enter ends the list):"),
        (false, true) => format!("  {name} (Enter ends the list): "),
        (false, false) => format!("  {name}: "),
    };
    let row = operations::row(option, false);
    say(&format!("  {}  {}", row[0].trim(), row[1]));
    let (before, mut warned) = (words.len(), false);
    loop {
        let answer = match service::typed(&question, hide) {
            Ok(answer) => answer,
            Err(problem) => {
                say(&format!("  {}", problem.message));
                return false;
            }
        };
        if answer.is_empty() {
            if words.len() > before || warned {
                return words.len() > before;
            }
            warned = true;
            say(&format!(
                "  {name} needs a value; enter it, or press Enter again to stop"
            ));
            continue;
        }
        words.push(format!("--{}={answer}", option.name));
        match command.read(words) {
            Ok(_) | Err(Refusal::Missing(_)) if option.many => {}
            Ok(_) | Err(Refusal::Missing(_)) => return true,
            Err(refusal) => {
                words.pop();
                let why = match &refusal {
                    // The refusal says how to write it for a shell.
                    Refusal::Two { .. } => {
                        "text that could be a number goes in double quotes here".to_owned()
                    }
                    Refusal::Quotes(_) => "leave out the double quotes".to_owned(),
                    _ => text::visible(&refusal.to_string()).into_owned(),
                };
                say(&format!("  {why}; enter it again"));
            }
        }
    }
}

/// Where nobody can read this, nobody answers either.
fn say(line: &str) {
    let _ = writeln!(output::stderr(), "{}", line.trim_end());
}
