//! Commands and SDK providers belonging to this installation.
pub(crate) mod answer;
pub(crate) mod bridge;
pub(crate) mod completion;
mod folder;
mod frames;
pub(crate) mod interfaces;
mod jobs;
mod list;
mod manage;

mod read;
pub(crate) mod resolve;
pub(crate) mod shortcuts;
mod store;
pub(crate) use store::state_dir;

use crate::{
    command_id::CommandId,
    exit::Status,
    json::{self, Json, Members},
    obi::{self, Problem},
    output::{Warning, Warnings},
    text,
};
use clap::ArgMatches;
use interfaces::own::Unanswered;
use openbindings::ConformantDocument;
use std::io::{self, Write};

type Result<T> = std::result::Result<T, Problem>;
/// Bound material retained across a complete report or registry. Individual
/// documents and role replies have their own SDK admission limits.
struct SnapshotBudget(usize);
const SNAPSHOT_BYTES: usize = 512 * 1024 * 1024;
impl Default for SnapshotBudget {
    fn default() -> Self {
        Self(SNAPSHOT_BYTES)
    }
}
impl SnapshotBudget {
    fn charge(&mut self, bytes: usize) -> Result<()> {
        self.0 = self.0.checked_sub(bytes).ok_or_else(|| {
            trouble(format!(
                "the installation snapshot exceeds the aggregate memory limit of {} MiB",
                SNAPSHOT_BYTES / (1024 * 1024)
            ))
            .hint("reduce the registered documents or their kind lists".into())
        })?;
        Ok(())
    }
}

/// A failure of the installation's delegate registrations, which ob
/// could not use (ERR_DELEGATE, exit 2).
fn trouble(message: impl Into<String>) -> Problem {
    Problem::new(Status::Trouble, "ERR_DELEGATE", message.into())
}
/// A value on the command line that the command cannot take: a usage
/// error, which has no code (R7, STYLE S4).
fn uncoded(message: impl Into<String>) -> Problem {
    Problem::new(Status::Trouble, "", message.into())
}
/// A delegate registration ob cannot use, refused before anything is
/// registered: one that lacks a job's operation, does not correspond to
/// the interface it accepts, or that ob could not call for its job. Its
/// error line ends with ERR_DELEGATE, as the delegate add page's exit
/// status 3 has it (R7).
fn refused(message: impl Into<String>) -> Problem {
    Problem::new(Status::Refused, "ERR_DELEGATE", message.into())
}
fn arg<'a>(args: &'a ArgMatches, name: &str) -> Result<&'a str> {
    args.get_one::<String>(name)
        .map(String::as_str)
        .ok_or_else(|| uncoded(format!("missing {name}")))
}
fn job(name: &str) -> Result<&'static str> {
    match name {
        "pull" => Ok("pull"),
        "invoke" => Ok("invoke"),
        _ => Err(uncoded("the job must be pull or invoke")),
    }
}

enum Output {
    Text(String),
    Report(Members),
}
struct Answer {
    output: Output,
    warnings: Vec<Warning>,
    /// What an edit changed, on standard error (spine, R5 and R7).
    summary: Option<String>,
    /// What it did all the same, should standard output fail (STYLE S4).
    done: Option<String>,
}
impl Answer {
    fn text(text: String) -> Self {
        Self {
            output: Output::Text(text),
            warnings: Vec::new(),
            summary: None,
            done: None,
        }
    }
    fn report(key: &'static str, value: Json) -> Self {
        Self {
            output: Output::Report(vec![(key, value)]),
            warnings: Vec::new(),
            summary: None,
            done: None,
        }
    }
    fn warnings(mut self, warnings: Vec<Warning>) -> Self {
        self.warnings = warnings;
        self
    }
    fn summary(mut self, summary: String) -> Self {
        self.summary = Some(summary);
        self
    }
    fn done(mut self, done: String) -> Self {
        self.done = Some(done);
        self
    }
    /// The result, then on standard error the summary and the warnings, each
    /// with its hints, in that order (S2).
    fn write(
        self,
        out: &mut impl Write,
        err: &mut impl Write,
        warnings: &Warnings,
    ) -> io::Result<()> {
        for warning in self.warnings {
            warnings.add(warning);
        }
        match self.output {
            Output::Text(text) => out.write_all(text.as_bytes()),
            Output::Report(members) => json::report(out, members, warnings),
        }
        .and_then(|()| out.flush())
        .map_err(|e| crate::output::after(e, self.done))?;
        if let Some(summary) = self.summary {
            crate::output::summary(err, summary)?;
        }
        warnings.print(err)
    }
}
pub(crate) fn dispatch(
    id: CommandId,
    args: &ArgMatches,
    warnings: &Warnings,
) -> Option<io::Result<u8>> {
    use CommandId::*;
    let json = args
        .try_get_one::<String>("format")
        .ok()
        .flatten()
        .is_some_and(|f| f == "json");
    // Keep registration changes and their context in the same store,
    // including changes requested through the runtime's own interface.
    let changes_registration = match id {
        RuntimeRegister | RuntimeExpose | RuntimeUnexpose | RuntimeRestore | RuntimeUpdate
        | RuntimeRemove => true,
        RuntimeCall => !args
            .get_one::<String>("operation")
            .is_some_and(|op| interfaces::runtime::only_reads(op)),
        _ => false,
    };
    let result = match id {
        _ if changes_registration
            && let Err(problem) = crate::service::store::require_default_profile() =>
        {
            Err(Unanswered::Problem(problem))
        }
        RuntimeList => interfaces::commands::list(json),
        RuntimeShow => interfaces::commands::show(args, json),
        RuntimeRemove => interfaces::commands::remove(args),
        RuntimeUnexpose => interfaces::commands::unexpose(args),
        _ => compiled(id, args, json, warnings)?.map_err(Unanswered::Problem),
    };
    let result = match result {
        Ok(answer) => Ok(answer),
        Err(Unanswered::Problem(problem)) => Err(problem),
        Err(Unanswered::Said(status)) => return Some(Ok(status)),
    };
    Some(print(
        result,
        &mut crate::output::stdout(),
        &mut crate::output::stderr(),
        warnings,
    ))
}
/// The commands that call no operation of the runtime.
fn compiled(
    id: CommandId,
    args: &ArgMatches,
    json: bool,
    warnings: &Warnings,
) -> Option<Result<Answer>> {
    use CommandId::*;
    Some(match id {
        Describe => describe_commands(args, warnings),
        List => list::list(args, json),
        ShortcutAdd => shortcuts::add(args, warnings),
        ShortcutRemove => shortcuts::remove(args),
        DelegateAdd => manage::add(args, json, warnings),
        DelegateRemove => manage::remove(args),
        DelegateList => manage::list(json),
        RuntimeRegister => interfaces::commands::register(args, json, warnings),
        RuntimeDescribe => interfaces::commands::describe(args, warnings),
        RuntimeExpose => interfaces::commands::expose(args, json),
        RuntimeRestore => interfaces::commands::restore(args, json),
        RuntimeUpdate => interfaces::update::update(args, json, warnings),
        RuntimeCall => interfaces::runtime::call(args),
        _ => return None,
    })
}
fn describe_commands(args: &ArgMatches, warnings: &Warnings) -> Result<Answer> {
    let Some(given) = args.get_one::<String>("obi") else {
        let bytes = crate::commands::own_description::document()
            .map_err(|_| uncoded("cannot describe the built-in commands"))?;
        return String::from_utf8(bytes)
            .map(Answer::text)
            .map_err(|_| uncoded("cannot print the built-in command interface"));
    };
    if obi::is_url(given) {
        return Err(uncoded(
            "ob describe needs a local file. A call from a file can run programs without asking. See ob help programs.",
        ));
    }
    if given == "-" {
        return Err(
            uncoded("ob describe needs a local file, not standard input")
                .hint("save the document to a file first".into()),
        );
    }
    if interfaces::is_interface(given) {
        return Err(
            uncoded("ob describe needs a local file, not a registered interface")
                .hint("ob runtime describe <name> prints an interface for its commands".into()),
        );
    }
    let loaded = shortcuts::file(given)?;
    let document = (loaded.validation.conformant()).ok_or_else(|| {
        let so = "its commands cannot be described";
        read::unfit(&loaded, given, "<obi>", so)
    })?;
    let file = shortcuts::full_path(given)?;
    let told = interfaces::run::described_file(&file, &document).map_err(|why| {
        let (file, why) = (obi::label(given), text::visible(&why));
        uncoded(format!("cannot describe the commands of {file}: {why}"))
    })?;
    description(told, warnings, || {
        let file = obi::label(given);
        uncoded(format!("{file} has no command that can be described")).hint(format!(
            "ob show {} shows its operations",
            text::document_argument(given)
        ))
    })
}
/// The answer that prints a description, with a warning for each thing that it
/// leaves out. Where no operation remains, the reasons go before the refusal
/// `none`, and nothing is printed that a script could save.
fn description(
    (document, left_out): (ConformantDocument, Vec<String>),
    warnings: &Warnings,
    none: impl FnOnce() -> Problem,
) -> Result<Answer> {
    let left_out = left_out
        .iter()
        .map(|what| Warning::new(format!("left out {}", text::visible(what))));
    if document.operations().is_empty() {
        left_out.for_each(|warning| warnings.warn(warning));
        return Err(none());
    }
    let text = json::member_text(&Json::Laid(document.value().to_owned()), 0);
    Ok(Answer::text(text + "\n").warnings(left_out.collect()))
}

fn print(
    result: Result<Answer>,
    out: &mut impl Write,
    err: &mut impl Write,
    warnings: &Warnings,
) -> io::Result<u8> {
    match result {
        Ok(answer) => {
            answer.write(out, err, warnings)?;
            Ok(0)
        }
        Err(problem) => {
            crate::output::message(err, "error", problem.text(), &[], &problem.hints)?;
            Ok(problem.status.code())
        }
    }
}

fn table(rows: &[Vec<String>], gaps: &[usize]) -> String {
    let widths = crate::output::widths(rows.iter().map(Vec::as_slice));
    let mut out = String::new();
    for row in rows {
        out.push_str(&crate::output::row_with_gaps(row, &widths, gaps));
        out.push('\n');
    }
    out
}

pub(crate) fn runtime() -> Result<tokio::runtime::Runtime> {
    if tokio::runtime::Handle::try_current().is_ok() {
        return Err(trouble(
            "use kinds::registry_async() inside an async runtime",
        ));
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(runtime_failure)
}

#[cfg(test)]
#[path = "../../tests/support/install_runtime.rs"]
mod tests;

#[cfg(test)]
#[test]
fn aggregate_snapshot_refuses_before_retaining_more_documents() {
    let mut budget = SnapshotBudget(3);
    budget.charge(3).unwrap();
    let error = budget.charge(1).unwrap_err();
    assert_eq!(error.code, "ERR_DELEGATE");
    assert!(error.message.contains("aggregate memory limit of 512 MiB"));
    assert!(error.hints[0].contains("reduce the registered documents or their kind lists"));
}

fn runtime_failure(e: io::Error) -> Problem {
    trouble(format!("cannot start the delegate runtime: {e}"))
        .hint("correct the system error and retry".into())
}
#[cfg(test)]
#[test]
fn runtime_startup_names_the_host_error_and_repair() {
    let error = runtime_failure(io::Error::other("thread unavailable"));
    assert_eq!(
        error.message,
        "cannot start the delegate runtime: thread unavailable"
    );
    assert_eq!(error.hints, ["correct the system error and retry"]);
}
