//! AC-16 trial, built only with `--cfg ob_host_trial`: the terminal edge of a
//! selected application. The first argument opts one run in:
//!
//! ```text
//! ob --host-trial -- <command>...                    the compiled-in toolkit
//! ob --host-trial <obi> <authority> -- <command>...  a local application
//! ```
//!
//! That is a harness for the trial and proposes no syntax for ob. Files are
//! read, arguments parsed and answers shown here; what may run is [app]'s.
mod app;
mod natives;

use crate::{
    document_limits,
    exit::Status,
    findings,
    ob_validate_host::{self, Outcome},
    obi::{self, Problem},
    output::{self, Warning, Warnings},
    text,
};
use app::{Answer, Refusal, Selected, Stopped};
use clap::{Arg, Command};
use openbindings::{Conformance, Evidence, ValidationReport};
use openbindings_kind_description::CancellationToken;
use same_file::Handle;
use std::{
    ffi::OsString,
    fs::{self, File},
    io::{self, IsTerminal, Read, Write},
};

const MARKER: &str = "--host-trial";
/// Test instrumentation: names a new file for [record].
const CALLS: &str = "OB_HOST_TRIAL_CALLS";
/// The most characters of an OBI's description a help page shows.
const DESCRIPTION: usize = 400;

/// The run's status, if its first argument opts it in.
pub(crate) fn run(args: &[OsString]) -> Option<io::Result<u8>> {
    let marked = args.get(1).is_some_and(|arg| arg == MARKER);
    marked.then(|| {
        let status = start(&args[2..]);
        record().and(status)
    })
}

/// The implementations the run entered, one ID to a line, in the file that
/// whoever starts ob asks for. It is made, empty, for a run that entered none.
/// The run is over by now: this changes nothing it chose or showed, and an
/// existing file is never written.
fn record() -> io::Result<()> {
    let Some(path) = std::env::var_os(CALLS) else {
        return Ok(());
    };
    let mut calls = File::create_new(path)?;
    for id in natives::entered() {
        writeln!(calls, "{id}")?;
    }
    Ok(())
}

fn start(args: &[OsString]) -> io::Result<u8> {
    let Some(end) = args.iter().position(|arg| arg == "--") else {
        let message = format!("{MARKER} needs -- before the command");
        return fail(&Problem::new(Status::Trouble, "", message));
    };
    match selected(&args[..end]) {
        Ok(selected) => serve(&selected, &args[end + 1..]),
        // The way back is the person's to take: a selection that fails is
        // never answered by another.
        Err(problem) => fail(&problem.hint(format!(
            "nothing ran. ob {MARKER} -- <command> selects the compiled-in toolkit, and ob validate needs no selection"
        ))),
    }
}

fn selected(selection: &[OsString]) -> Result<Selected, Problem> {
    let selected = match selection {
        [] => app::select(
            ob_validate_host::OBI,
            natives::TOOLKIT_AUTHORITY,
            natives::PERMITTED,
        ),
        [obi, authority] => {
            let obi = file("OBI", obi, document_limits::BYTES)?;
            let authority = file("authority", authority, app::AUTHORITY_BYTES)?;
            app::select(&obi, &authority, natives::PERMITTED)
        }
        _ => return Err(two_files()),
    }
    .map_err(|refusal| {
        Problem::new(
            Status::Refused,
            "",
            format!("the application is refused: {}", refused(&refusal)),
        )
    })?;
    if !selection.is_empty() {
        reserved(&selected)?;
    }
    Ok(selected)
}

/// Refuse a file application that takes the name of a command this ob
/// compiles in, `validate` and `help` among them, whatever implementation it
/// gives it: those names are the way back, and mean ob's own commands. This
/// is the executable's rule and not [app]'s, as an embedder has no commands.
fn reserved(selected: &Selected) -> Result<(), Problem> {
    let own = crate::commands::root();
    let taken = |row: &&app::Row| own.find_subcommand(&row.name).is_some();
    let Some(row) = selected.rows().iter().find(taken) else {
        return Ok(());
    };
    let message = format!(
        "the application is refused: \"{}\" is the name of ob's own command",
        row.name
    );
    Err(Problem::new(Status::Refused, "", message)
        .hint("expose the operation under another name in the authority".to_owned()))
}

/// A file of the selection, `what` it is, and at most one byte past `limit`,
/// by which its admission says that it is too long.
fn file(what: &str, path: &OsString, limit: usize) -> Result<Vec<u8>, Problem> {
    let path = path.to_str().filter(|path| *path != "-");
    let path = path.ok_or_else(two_files)?;
    regular_bytes(path, limit).map_err(|error| {
        let shown = text::name(path);
        let message = if error.kind() == io::ErrorKind::NotFound {
            format!("the {what} {shown} does not exist")
        } else {
            format!("cannot read the {what} {shown}: {}", obi::reason(&error))
        };
        Problem::new(Status::Trouble, "", message)
    })
}

/// Read a regular file that is not also standard input, which is the
/// command's alone under any name, such as /dev/stdin. The kind is looked at
/// before opening, so that no device is opened, and again once open, when a
/// FIFO that has taken the file's place is not waited for.
fn regular_bytes(path: &str, limit: usize) -> io::Result<Vec<u8>> {
    regular(&fs::metadata(path)?)?;
    #[allow(unused_mut)]
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.read(true).open(path)?;
    regular(&file.metadata()?)?;
    let file = Handle::from_file(file)?;
    if file == Handle::stdin()? {
        return Err(io::Error::other(
            "it is also standard input, which is the command's alone",
        ));
    }
    let mut bytes = Vec::new();
    file.as_file()
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn regular(meta: &fs::Metadata) -> io::Result<()> {
    if meta.is_dir() {
        Err(io::ErrorKind::IsADirectory.into())
    } else if !meta.is_file() {
        Err(io::Error::other("it is not a regular file"))
    } else {
        Ok(())
    }
}

fn two_files() -> Problem {
    let message = "a selection is two named files, an OBI and its authority";
    Problem::new(Status::Trouble, "", message.to_owned())
}

/// The commands are the selection's rows and no others.
fn commands(selected: &Selected) -> Command {
    let rows = selected.rows().iter().map(|row| {
        let description = row.description.as_deref().unwrap_or("No description");
        let mut about: String = description.chars().take(DESCRIPTION).collect();
        if about.len() < description.len() {
            about.push_str("...");
        }
        // The OBI's words and the authority's choice, side by side: ob does
        // not know that they agree, and says so.
        let bound = format!(
            "Operation: {}\nImplementation: {}\n\nThe OBI describes the operation and the authority chose the implementation.\nob does not check that one does what the other says.",
            text::visible(&row.operation),
            row.implementation()
        );
        Command::new(row.name.clone())
            .about(text::visible(&about).into_owned())
            .after_help(bound)
            .arg(
                Arg::new("input")
                    .value_name("file")
                    .required(true)
                    .help("The input, or - for standard input"),
            )
    });
    Command::new("ob")
        .bin_name(format!("ob {MARKER} [<obi> <authority>] --"))
        .no_binary_name(true)
        .disable_help_subcommand(true)
        .subcommand_required(true)
        .subcommands(rows)
}

fn serve(selected: &Selected, args: &[OsString]) -> io::Result<u8> {
    let matches = match commands(selected).try_get_matches_from(args) {
        Ok(matches) => matches,
        Err(error) if !error.use_stderr() => return crate::print(error),
        Err(error) => {
            let (shown, _) = text::displayed(&error.to_string());
            output::stderr().write_all(shown.as_bytes())?;
            return Ok(Status::Trouble.code());
        }
    };
    let (name, leaf) = matches.subcommand().expect("a command is required");
    let row = selected.row(name).expect("each command is a row");
    let argument = leaf.get_one::<String>("input").expect("input is required");
    let input = match obi::local_bytes(argument) {
        Ok(input) => input,
        Err(problem) => return fail(&problem),
    };
    let warnings = Warnings::new(false, io::stdout().is_terminal());
    // An interrupt ends the process, as it does plain ob validate, so nothing
    // here cancels.
    let status = match row.call(&input, &CancellationToken::new()) {
        Ok(Answer::Text(text)) => {
            output::unless_gone(output::result(text, &warnings))?;
            Ok(Status::Done.code())
        }
        Ok(Answer::Validation(outcome)) => validation(argument, input, *outcome, &warnings),
        Err(stopped) => {
            let (status, why) = match stopped {
                Stopped::TooLong { limit } => (
                    Status::Trouble,
                    format!("did not run: its input is limited to {limit} bytes"),
                ),
                Stopped::Cancelled => (Status::Cancelled, "was cancelled".to_owned()),
                Stopped::Failed(why) => (Status::Trouble, format!("failed: {why}")),
            };
            fail(&Problem::new(status, "", format!("{name} {why}")))
        }
    };
    let _ = warnings.print(&mut output::stderr());
    status
}

/// A judgement in ob validate's words: the same naming, findings and refusal
/// code, and the result line below.
fn validation(
    argument: &str,
    input: Vec<u8>,
    outcome: Outcome,
    warnings: &Warnings,
) -> io::Result<u8> {
    let (validation, external, failing) = match outcome {
        Outcome::Unsupported(refusal) => (Err(refusal), None, None),
        Outcome::Judged {
            validation,
            external,
            failing_examples,
        } => (Ok(validation), external, failing_examples),
    };
    let loaded = match obi::judge(argument, input.into(), validation) {
        Ok(loaded) => loaded,
        Err(problem) => return fail(&problem),
    };
    let report = loaded.validation.report();
    let line =
        |line: &str| output::unless_gone(writeln!(output::stdout(), "{}", text::visible(line)));
    if report.conclusion == Conformance::Conformant {
        line(&result(&loaded.shown(), report, 0))?;
        match external {
            Some(Ok(external)) => {
                for schema in external.schemas {
                    warnings.add(format!(
                        "{} references a schema it does not contain: {}",
                        loaded.shown(),
                        text::visible(&schema.resource)
                    ));
                }
                if external.incomplete {
                    warnings.add("could not inspect every referenced schema".to_owned());
                }
            }
            Some(Err(_)) => warnings.add("could not list the external schemas".to_owned()),
            None => {}
        }
        let failing = failing.unwrap_or_default();
        if !failing.is_empty() {
            let mut warning = Warning::new(format!(
                "example values that fail their schemas: {}",
                failing.len()
            ));
            for example in failing.iter().take(output::SHOWN) {
                warning.detail(format!(
                    "{} {} {}",
                    text::visible(&example.operation),
                    text::visible(&example.example),
                    example.side
                ));
            }
            warnings.add(warning);
        }
        warnings.add("kind data was not checked; ob validate checks it".to_owned());
        return Ok(Status::Done.code());
    }
    let shown = findings::shown(&loaded);
    for (finding, hint) in findings::lines(&shown, &text::name(&loaded.name)) {
        line(&finding)?;
        if let Some(hint) = hint {
            output::diagnostic(&mut output::stderr(), "hint", hint)?;
        }
    }
    for observation in &report.observations {
        let state = if observation.status == Evidence::Inconclusive {
            "incomplete"
        } else {
            "contradiction"
        };
        let place = observation.location.as_ref().map(|at| loaded.place(at));
        let position = place
            .as_ref()
            .map_or_else(String::new, |at| format!(":{}:{}", at.line, at.column));
        let pointer = place
            .as_ref()
            .and_then(|at| at.pointer.as_ref())
            .map_or_else(String::new, |at| format!(" (at {})", text::at(at)));
        line(&format!(
            "{}{position}: {state} [{}] {}{pointer}",
            text::name(&loaded.name),
            observation.code,
            observation.message
        ))?;
    }
    let count = findings::runs(&shown).count() + report.observations.len();
    line(&result(&loaded.shown(), report, count))?;
    Ok(match report.conclusion {
        Conformance::Conformant => Status::Done,
        Conformance::NonConformant => Status::No,
        Conformance::Undetermined => Status::NoVerdict,
    }
    .code())
}

/// `validate::result`, copied so that production keeps it private. The trial
/// compares it with the original through the executable.
fn result(name: &str, report: &ValidationReport, count: usize) -> String {
    let findings = format!(
        "{count} finding{}{}",
        if count == 1 { "" } else { "s" },
        if report.findings_truncated {
            ", more not shown"
        } else {
            ""
        }
    );
    let state = match report.conclusion {
        Conformance::Conformant => "conformant".to_owned(),
        Conformance::NonConformant => format!("non-conformant, {findings}"),
        Conformance::Undetermined => format!("conformance undetermined, {findings}"),
    };
    let revision = report.revision.get(..7).unwrap_or(report.revision);
    format!(
        "{name}: {state} (OpenBindings {}, revision {revision})",
        report.release
    )
}

fn refused(refusal: &Refusal) -> String {
    let named = |what: &str, name: &str| format!("{} {what}", text::visible(&format!("{name:?}")));
    match refusal {
        Refusal::Obi(ob_validate_host::Refusal::ObiUnsupported { declared }) => format!(
            "its OBI declares OpenBindings {}, which this ob does not read",
            text::visible(declared)
        ),
        Refusal::Obi(ob_validate_host::Refusal::ObiNotConformant(Conformance::Undetermined)) => {
            "the conformance of its OBI is undetermined".to_owned()
        }
        Refusal::Obi(_) => "its OBI is not conformant".to_owned(),
        Refusal::Authority(why) => format!("its authority is not valid: {why}"),
        Refusal::Name(name) => named("is not a command name", name),
        Refusal::Repeated(name) => named("is exposed twice", name),
        Refusal::Undeclared(key) => named("is not the key of an operation its OBI declares", key),
        Refusal::Contradicted { name, operation } => named(
            &format!(
                "is its OBI's name for another operation, {}",
                text::visible(&format!("{operation:?}"))
            ),
            name,
        ),
        Refusal::Unpermitted(id) => named("is not an implementation this ob permits", id),
    }
}

fn fail(problem: &Problem) -> io::Result<u8> {
    output::message(
        &mut output::stderr(),
        "error",
        text::visible(&problem.line()),
        &problem.details,
        &problem.hints,
    )?;
    Ok(problem.status.code())
}
