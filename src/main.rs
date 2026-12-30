mod closings;
mod command_id;
mod commands;
mod compare;
mod documents;
mod error;
mod exit;
mod findings;
#[cfg(test)]
#[path = "../tests/support/in_memory.rs"]
mod in_memory;
mod inside;
mod install;
#[cfg(test)]
#[path = "../tests/support/install_kind.rs"]
mod install_fake;
mod installed_kinds;
mod json;
use openbindings_cli::{document_limits, kinds};
#[path = "kinds/commands.rs"]
mod kind_commands;
mod kind_data;
#[cfg(test)]
#[path = "../tests/support/loopback.rs"]
mod loopback;
mod mcp_transport;
mod names;
mod native;
mod network;
#[cfg(test)]
#[path = "../tests/support/oauth_renewal.rs"]
mod oauth_renewal;
mod obi;
mod openapi_transport;
mod output;
mod parts;
mod programs;
mod run;
mod schema;
mod service;
#[cfg(test)]
#[path = "../tests/support/service_cases.rs"]
mod service_cases;
mod signals;
#[cfg(test)]
#[path = "../tests/support/source_cases.rs"]
mod source_cases;
mod sources;
mod storage;
mod syntax;
#[cfg(test)]
#[path = "../tests/support/task_fixture.rs"]
mod task_fixture;
mod terminal;
mod text;
mod validate;
mod values;
#[cfg(test)]
#[path = "../tests/support/warnings.rs"]
mod warnings;

use clap::error::ErrorKind;
use command_id::CommandId;
use exit::Status;
use install::interfaces::{Taken, run::Words};
use run::Run;
use std::{
    borrow::Cow,
    ffi::OsString,
    io::{self, Write},
    process::ExitCode,
    rc::Rc,
};

/// Commands ob 0.1 or an earlier draft had, and guesses at one, each with a
/// hint that names what does the job now.
const REMOVED: &[(&str, &str)] = &[
    // The first row that matches answers, so a group's own rows precede it.
    (
        "operation exec",
        "ob invoke <obi> <operation> calls an operation",
    ),
    ("op exec", "ob invoke <obi> <operation> calls an operation"),
    (
        "create",
        "ob init <obi> starts a document; ob source add <obi> <key> --from <description> --pull fills it from an OpenAPI description",
    ),
    (
        "sync",
        "ob source add <obi> <key> --from <description> --replace && ob source pull <obi> <key> --apply && ob source pull <obi> --check updates source <key>, one that ob show <obi> lists, from a newer description, and exits 1 if something is left for you to settle, or 4 if ob cannot tell",
    ),
    (
        "info",
        "ob --version prints ob's version and the OpenBindings release it applies",
    ),
    (
        "format",
        "ob fmt <obi> formats a document; ob kind lists the kinds this ob supports",
    ),
    ("formats", "ob kind lists the kinds this ob supports"),
    (
        "set",
        "edit the document in your editor, then run ob validate; ob help obi shows how",
    ),
    (
        "edit",
        "edit the document in your editor, then run ob validate; ob help obi shows how",
    ),
    (
        "source set",
        "edit the document in your editor, then run ob validate; ob help obi shows how",
    ),
    (
        "operation list",
        "ob show <obi> shows the document; ob show <obi> <part> shows one part",
    ),
    (
        "operation show",
        "ob show <obi> shows the document; ob show <obi> <part> shows one part",
    ),
    (
        "operation example list",
        "ob show <obi> shows the document; ob show <obi> <part> shows one part",
    ),
    (
        "operation example show",
        "ob show <obi> shows the document; ob show <obi> <part> shows one part",
    ),
    (
        "binding list",
        "ob show <obi> shows the document; ob show <obi> <part> shows one part",
    ),
    (
        "binding show",
        "ob show <obi> shows the document; ob show <obi> <part> shows one part",
    ),
    (
        "dependency list",
        "ob show <obi> shows the document; ob show <obi> <part> shows one part",
    ),
    (
        "dependency show",
        "ob show <obi> shows the document; ob show <obi> <part> shows one part",
    ),
    (
        "schema list",
        "ob show <obi> shows the document; ob show <obi> <part> shows one part",
    ),
    (
        "schema show",
        "ob show <obi> shows the document; ob show <obi> <part> shows one part",
    ),
    (
        "schema bundle",
        "ob bundle embeds the external schemas a document references",
    ),
    (
        "operation",
        "edit the document in your editor, then run ob validate; ob help obi shows how",
    ),
    (
        "binding",
        "edit the document in your editor, then run ob validate; ob help obi shows how",
    ),
    (
        "dependency",
        "edit the document in your editor, then run ob validate; ob help obi shows how",
    ),
    (
        "schema",
        "edit the document in your editor, then run ob validate; ob help obi shows how",
    ),
    (
        "patch",
        "edit the document, or change it with jq, then run ob fmt and ob validate",
    ),
    (
        "source list",
        "ob show <obi> shows the document; ob show <obi> <part> shows one part",
    ),
    (
        "source show",
        "ob show <obi> shows the document; ob show <obi> <part> shows one part",
    ),
    (
        "source rename",
        "edit the document in your editor, then run ob validate; ob help obi shows how",
    ),
    (
        "source remove",
        "edit the document in your editor, then run ob validate; ob help obi shows how",
    ),
    (
        "context show",
        "ob context list <obi> <source> shows one record, masked",
    ),
    (
        "context get",
        "ob context list <obi> <source> shows one record, masked",
    ),
    (
        "context rm",
        "ob context remove <obi> <source> removes what is stored for a source",
    ),
    // The verbs people carry from other CLIs, where the group has the
    // command they mean (panel g16 item 8).
    (
        "context delete",
        "ob context remove <obi> <source> removes what is stored for a source",
    ),
    ("context ls", "ob context list shows what is stored, masked"),
    (
        "context update",
        "ob context set <obi> <source> <value> replaces what is stored for a source",
    ),
    (
        "shortcut list",
        "ob list shows your shortcuts, and the interfaces in this folder",
    ),
    (
        "shortcut ls",
        "ob list shows your shortcuts, and the interfaces in this folder",
    ),
    (
        "shortcut show",
        "ob list shows your shortcuts, and the interfaces in this folder",
    ),
    (
        "shortcut rm",
        "ob shortcut remove <word> removes a shortcut",
    ),
    (
        "shortcut delete",
        "ob shortcut remove <word> removes a shortcut",
    ),
    // Verbs ob never had, which a person or an agent may guess. Each row
    // comes before any spelling guess, so `ob delete` is never answered
    // with `delegate` (choice 74).
    (
        "add",
        "edit the document in your editor, then run ob validate; ob help obi shows how",
    ),
    (
        "delete",
        "edit the document in your editor, then run ob validate; ob help obi shows how",
    ),
    (
        "remove",
        "edit the document in your editor, then run ob validate; ob help obi shows how",
    ),
    (
        "rm",
        "edit the document in your editor, then run ob validate; ob help obi shows how",
    ),
    (
        "rename",
        "edit the document in your editor, then run ob validate; ob help obi shows how",
    ),
    ("lint", "ob validate <obi> checks a document"),
    ("check", "ob validate <obi> checks a document"),
    (
        "pull",
        "ob source pull <obi> pulls what its sources offer into the document",
    ),
    ("call", "ob invoke <obi> <operation> calls an operation"),
    (
        "fetch",
        "ob get <url> <file> saves a copy; every command reads a URL",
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
        "ob source pull --dry-run shows what a pull would add; ob kind <kind> shows what a kind reads",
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
        "kind list",
        "ob kind lists the kinds; ob kind <kind> describes one",
    ),
    (
        "kind describe",
        "ob kind lists the kinds; ob kind <kind> describes one",
    ),
    (
        "kind check",
        "ob kind lists what this ob supports; ob kind <kind> describes a kind",
    ),
    (
        "delegate jobs",
        "ob delegate --help states each job's rule; ob kind <kind> shows which provider ob would use",
    ),
    (
        "delegate resolve",
        "ob delegate --help states each job's rule; ob kind <kind> shows which provider ob would use",
    ),
    (
        "delegate set",
        "ob delegate list -F json shows a registration; remove it and add it again to change it",
    ),
    (
        "delegate show",
        "ob delegate list -F json shows a registration; remove it and add it again to change it",
    ),
    (
        "delegate update",
        "ob delegate list -F json shows a registration; remove it and add it again to change it",
    ),
    (
        "delegate get",
        "ob delegate list -F json shows a registration; remove it and add it again to change it",
    ),
    (
        "delegate rm",
        "ob delegate remove <id> removes a registration",
    ),
    (
        "delegate delete",
        "ob delegate remove <id> removes a registration",
    ),
    ("delegate ls", "ob delegate list shows the registrations"),
    (
        "delegate roles",
        "ob delegate --help states the jobs and their rule",
    ),
    (
        "version",
        "ob --version prints ob's version and the OpenBindings release it applies",
    ),
    (
        "diff",
        "git diff shows what changed; ob compat shows whether it matters to callers",
    ),
];

fn main() -> ExitCode {
    service::no_core_dumps();
    #[cfg(windows)]
    storage::end_on_ctrl_c();
    escape_crashes();
    inside::remember(std::env::current_exe().ok());
    ExitCode::from(enter(std::env::args_os().collect(), Run::default()))
}

/// A crash can quote a document or an input, also that of a run in memory.
fn escape_crashes() {
    std::panic::set_hook(Box::new(|crash| {
        // Where it happened, and what it says on the next line.
        let said = crash.to_string().replacen('\n', " ", 1);
        let mut err = output::stderr();
        let _ = writeln!(err, "{}", text::visible(&said));
        // Only if RUST_BACKTRACE asks for it.
        let trace = std::backtrace::Backtrace::capture();
        if trace.status() == std::backtrace::BacktraceStatus::Captured {
            let _ = writeln!(err, "{trace}");
        }
    }));
}

/// One run of ob, given its words, its own name first, and what it reads and
/// writes: its exit status.
fn enter(args: Vec<OsString>, run: Run) -> u8 {
    run.clone().within(|| ended(command(args, &run), &run))
}

/// The exit status of a run that came to `result`.
fn ended(result: io::Result<u8>, run: &Run) -> u8 {
    let failure = match result {
        Ok(code) => match run.finish() {
            Err(error) if !output::gone(&error) => error,
            _ => return code,
        },
        // A command with an answer to give keeps it when standard output's
        // reader goes away (output::gone); one that stops here had only
        // output to give, such as a page or a document, and is done.
        Err(error) if output::gone(&error) => return Status::Done.code(),
        Err(error) => error,
    };
    let _ = output::diagnostic(&mut run.stderr(), "error", obi::reason(&failure));
    Status::Trouble.code()
}

fn command(args: Vec<OsString>, run: &Run) -> io::Result<u8> {
    match asked(args, run) {
        Ok(asked) => asked.dispatch(run),
        Err(answered) => answered,
    }
}

/// A command that ob's words name, with what they say to it.
struct Asked {
    id: CommandId,
    path: String,
    leaf: clap::ArgMatches,
    /// What a call read of the document that its words lead to.
    taken: Option<Taken>,
    #[cfg(test)]
    words: Vec<OsString>,
}
impl Asked {
    /// The command that `words`, without ob's own name, lead to. None where they
    /// would only get a page or a refusal, which is not written here.
    fn by(words: &[String]) -> Option<Self> {
        let args = std::iter::once("ob").chain(words.iter().map(String::as_str));
        let run = Run::silent();
        run.clone()
            .within(|| asked(args.map(Into::into).collect(), &run).ok())
    }
    /// Does what was asked, on a thread that is outside any async runtime and has
    /// the stack of a main thread: the exit status.
    fn enter(self, run: Run) -> u8 {
        run.clone().within(|| ended(self.dispatch(&run), &run))
    }
    fn dispatch(self, run: &Run) -> io::Result<u8> {
        #[cfg(test)]
        loopback::entered(&self.words, run);
        let run = &run.clone().with(self.taken);
        let quiet = self.leaf.try_get_one::<bool>("quiet").ok().flatten();
        let warnings = output::Warnings::new(
            quiet == Some(&true),
            run.stdout_is_terminal(),
            Rc::new(run.clone()),
        );
        let work = || dispatch(self.id, &self.path, &self.leaf, &warnings);
        let status = run.clone().within(work);
        // A run that stopped before it printed a warning it took, such as at a
        // closed standard output, prints it here.
        let _ = warnings.print(&mut run.stderr());
        status
    }
}

/// Reads ob's words. What names no command is answered here, and the answer's
/// status is the error.
fn asked(args: Vec<OsString>, run: &Run) -> Result<Asked, io::Result<u8>> {
    let mut command = commands::root();
    let typed = args.clone();
    if args
        .get(1)
        .is_some_and(|word| word == install::completion::ASK)
    {
        return Err(install::completion::answer(
            &command,
            &args[2..],
            &mut run.stdout(),
        ));
    }
    let (args, taken) = match install::interfaces::run::words(&command, args) {
        Words::Ob(args) => (syntax::end_of_help_options(args), None),
        Words::Call(args, taken) => (syntax::end_of_help_options(args), taken.map(|taken| *taken)),
        Words::Page(page) => return Err(print(page, run)),
        Words::Refused { usage, invoke } => {
            let (json, frames) = syntax::invoke_usage_options(&command, &invoke);
            let (source_json, quiet) = syntax::source_usage_options(&command, &invoke);
            return Err(if source_json {
                sources::usage(usage, quiet, None)
            } else if json || frames {
                service::invoke_usage(usage, frames, json)
            } else {
                usage_error(usage, run)
            });
        }
    };
    // Only the preliminary command-name scan needs Unicode. Clap gets the original bytes.
    let words: Vec<_> = args
        .iter()
        .skip(1)
        .map(|arg| arg.to_string_lossy())
        .collect();
    let (json_usage, frames_usage) = syntax::invoke_usage_options(&command, &words);
    let (source_json, source_quiet) = syntax::source_usage_options(&command, &words);
    let usage_error = |usage, source| {
        if source_json {
            sources::usage(usage, source_quiet, source)
        } else if json_usage || frames_usage {
            service::invoke_usage(usage, frames_usage, json_usage)
        } else {
            usage_error(usage, run)
        }
    };
    if let Some((path, hint)) = fixed_hint(&words) {
        return Err(usage_error(
            syntax::Usage {
                message: format!("ob has no {path} command"),
                hint: Some(hint.into_owned()),
            },
            None,
        ));
    }
    if let Some(usage) = syntax::misread_dash(&command, &words) {
        return Err(usage_error(usage, None));
    }
    let short = short_help(&command, &words);
    // What is wrong with the words themselves is said first.
    let (args, changed) = install::shortcuts::settled(&command, args.clone());
    let mut leaf = match command.try_get_matches_from_mut(json_value_arguments(args.clone())) {
        Ok(matches) => matches,
        Err(error) => {
            if error.kind() == ErrorKind::DisplayHelp
                && let Some(text) = short
            {
                return Err(print(text, run));
            }
            if error.use_stderr() {
                let usage = syntax::parser_error(&command, &words, &error);
                return Err(usage_error(usage, None));
            }
            if error.kind() == ErrorKind::DisplayVersion
                && let Some(usage) = syntax::version_with(&words)
            {
                return Err(usage_error(usage, None));
            }
            return Err(print(error, run));
        }
    };
    if let Some(("completion", sub)) = leaf.subcommand()
        && let Some(shell) = sub.get_one::<String>("shell")
    {
        let mut out = output::stdout();
        let written = install::completion::write(shell, &mut command, &mut out);
        return Err(written.and_then(|()| out.flush()).map(|()| 0));
    }

    let mut path = String::from("ob");
    let mut definition = &mut command;
    while let Some((name, nested)) = leaf.remove_subcommand() {
        path.push(' ');
        path.push_str(&name);
        leaf = nested;
        definition = definition
            .find_subcommand_mut(&name)
            .expect("parsed command exists");
    }
    if path == "ob help" {
        return Err(print(command.render_long_help(), run));
    }
    let Some(id) = CommandId::from_path(&path) else {
        // A group named without a subcommand is a command left unfinished,
        // as one that lacks an argument is: a usage error naming its
        // commands. ob alone, and a help topic, print their pages.
        if path != "ob" && !path.starts_with("ob help") && definition.has_subcommands() {
            let names: Vec<String> = definition
                .get_subcommands()
                .filter(|sub| !sub.is_hide_set())
                .map(|sub| sub.get_name().to_owned())
                .collect();
            let message = format!("{path} needs a command: {}", text::series(&names, "or"));
            return Err(usage_error(syntax::Usage::named(message, &path), None));
        }
        return Err(print(definition.render_long_help(), run));
    };
    if let Err(message) = syntax::validate(id, &leaf, definition) {
        return Err(usage_error(syntax::refusal(&path, message), Some(&leaf)));
    }
    let changed = match changed {
        Ok(changed) => changed,
        Err(usage) => return Err(usage_error(usage, Some(&leaf))),
    };
    let words: Vec<_> = (args.iter().skip(1))
        .map(|arg| arg.to_string_lossy())
        .collect();
    // A device is there and no file. A look at it could use up what it gives.
    let on_disk = |path: &str| obi::is_device(path) || std::path::Path::new(path).exists();
    let a_file = |path: &str| !obi::is_device(path) && std::path::Path::new(path).is_file();
    if let Some(usage) = syntax::swapped_document(&command, &words, on_disk, a_file) {
        return Err(usage_error(usage, Some(&leaf)));
    }
    if let Some(line) = changed {
        // Whether standard error takes it changes nothing of what the command does.
        let _ = output::summary(&mut output::stderr(), line);
    }
    let mut taken = taken.or_else(|| match id {
        CommandId::Invoke => Taken::by(leaf.get_one::<String>("obi")?),
        _ => None,
    });
    if let Some(taken) = &mut taken
        && !leaf.contains_id("context")
        && let Some(operation) = leaf.get_one::<String>("operation")
        && !taken.begins(operation)
    {
        return asked(typed, run);
    }
    Ok(Asked {
        id,
        path,
        leaf,
        taken,
        #[cfg(test)]
        words: args,
    })
}

/// This is the only domain dispatch boundary. Handlers receive validated
/// command input here; parsing/help must remain independent of SDK or host setup.
fn dispatch(
    id: CommandId,
    path: &str,
    leaf: &clap::ArgMatches,
    warnings: &output::Warnings,
) -> io::Result<u8> {
    if id == CommandId::Bundle {
        return schema::bundle(leaf, warnings);
    }
    if sources::handles(id) {
        return sources::run(id, leaf, warnings);
    }
    if let Some(status) = service::run(id, leaf, warnings) {
        return status;
    }
    if let Some(result) = install::dispatch(id, leaf, warnings) {
        return result;
    }
    if matches!(
        id,
        CommandId::Init | CommandId::Get | CommandId::Show | CommandId::Fmt
    ) {
        return documents::run(id, leaf, warnings);
    }
    if id == CommandId::Validate {
        return validate::run(leaf, warnings);
    }
    if id == CommandId::RuntimeValidateDocument {
        return validate::document(warnings);
    }
    if matches!(id, CommandId::Compat | CommandId::Merge) {
        return compare::run(id, leaf, warnings);
    }
    if id == CommandId::Kind {
        return kind_commands::run(leaf, warnings);
    }
    output::diagnostic(
        &mut output::stderr(),
        "error",
        format_args!("{path} is not implemented in this build; no operation ran"),
    )?;
    Ok(3)
}

/// A usage error: ob's `error:` line and its hint, exit 2 (STYLE S4).
fn usage_error(usage: syntax::Usage, run: &Run) -> io::Result<u8> {
    let hints: Vec<String> = usage.hint.into_iter().collect();
    output::message(&mut run.stderr(), "error", usage.message, &[], &hints)?;
    Ok(2)
}

/// A page, a topic or the version line, all the run prints.
fn print(text: impl std::fmt::Display, run: &Run) -> io::Result<u8> {
    let mut out = run.stdout();
    out.write_all(text.to_string().as_bytes())?;
    out.flush()?;
    Ok(0)
}

/// Clap's negative-number grammar omits signed exponents. Attach an admitted negative
/// JSON token to its value option without making unrelated flags valid as operands.
fn json_value_arguments(args: Vec<OsString>) -> Vec<OsString> {
    if !args.get(1).is_some_and(|arg| arg == "validate") {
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
        if matches!(word.to_str(), Some("--input" | "--output"))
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

/// Leading words of the command line that name no command and have a fixed
/// hint: a command the surface removed or never had, or a help topic typed
/// as a command, whose hint names it.
fn fixed_hint<'a>(args: &'a [Cow<'_, str>]) -> Option<(&'a str, Cow<'static, str>)> {
    let removed = REMOVED.iter().find(|(path, _)| {
        let words: Vec<_> = path.split(' ').collect();
        args.len() >= words.len() && args.iter().zip(&words).all(|(a, w)| a == w)
    });
    if let Some(&(path, hint)) = removed {
        return Some((path, hint.into()));
    }
    let topic = args.first()?;
    commands::topic(topic)?;
    Some((
        topic,
        format!("ob help {topic} prints that help topic").into(),
    ))
}

/// `-h` prints the summary cut from the command's page (usage, first
/// paragraph, commands, arguments, options, examples), alone or grouped
/// with other switches, as in `-qh`; `--help` and `ob help <command>`
/// print the whole page. Used only where the parser found help asked for.
fn short_help(root: &clap::Command, args: &[Cow<'_, str>]) -> Option<String> {
    let short = |word: &str| {
        word.strip_prefix('-')
            .filter(|cluster| !cluster.starts_with('-'))
            .is_some_and(|cluster| {
                cluster.contains('h') && cluster.chars().all(|c| c.is_ascii_alphabetic())
            })
    };
    if !args.iter().take_while(|s| *s != "--").any(|s| short(s)) {
        return None;
    }
    let mut words = args.iter().map(|word| word.as_ref()).peekable();
    let mut current = root;
    if words.peek() == Some(&"help") {
        words.next();
        match words.peek() {
            Some(&"-h") => {
                let help = root.find_subcommand("help").expect("ob help exists");
                return Some(commands::page_summary(help));
            }
            Some(topic) if commands::topic(topic).is_some() => {
                return commands::topic(topic).map(|text| text.into_owned());
            }
            _ => (),
        }
    }
    for word in words {
        let Some(sub) = current.find_subcommand(word) else {
            break;
        };
        current = sub;
    }
    Some(if std::ptr::eq(current, root) {
        commands::root_summary()
    } else {
        commands::page_summary(current)
    })
}
