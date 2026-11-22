//! Commands and SDK providers belonging to this installation.
pub(crate) mod answer;
pub(crate) mod bridge;
pub(crate) mod completion;
mod describe;
mod frames;
mod jobs;
mod manage;

mod read;
pub(crate) mod resolve;
mod store;
pub(crate) use store::state_dir;

use crate::{
    command_id::CommandId,
    exit::Status,
    json::{self, Json},
    obi::Problem,
};
use clap::ArgMatches;
use std::io::{self, Write};

type Result<T> = std::result::Result<T, Problem>;
/// Bound material retained across a complete report or registry. Individual
/// documents and role replies have their own SDK admission limits.
struct SnapshotBudget(usize);
impl Default for SnapshotBudget {
    fn default() -> Self {
        Self(512 * 1024 * 1024)
    }
}
impl SnapshotBudget {
    fn charge(&mut self, bytes: usize) -> Result<()> {
        self.0 = self.0.checked_sub(bytes).ok_or_else(|| {
            trouble("the installation snapshot exceeds the aggregate memory limit")
        })?;
        Ok(())
    }
}

fn trouble(message: impl Into<String>) -> Problem {
    Problem::new(Status::Trouble, "ERR_DELEGATE", message.into())
}
/// A delegate that does not correspond to an accepted interface. None of
/// R7's classes covers it, so its refusal carries no code.
fn refused(message: impl Into<String>) -> Problem {
    Problem::new(Status::Refused, "", message.into())
}
impl From<io::Error> for Problem {
    fn from(e: io::Error) -> Self {
        trouble(format!(
            "cannot access installation state: {}",
            crate::obi::reason(&e)
        ))
    }
}
fn arg<'a>(args: &'a ArgMatches, name: &str) -> Result<&'a str> {
    args.get_one::<String>(name)
        .map(String::as_str)
        .ok_or_else(|| trouble(format!("missing {name}")))
}
fn job(name: &str) -> Result<&'static str> {
    match name {
        "pull" => Ok("pull"),
        "invoke" => Ok("invoke"),
        _ => Err(trouble("the job must be pull or invoke")),
    }
}

enum Output {
    Text(String),
    Report(Json),
}
struct Answer {
    output: Output,
    warnings: Vec<String>,
    /// What an edit changed, on standard error (spine, R5 and R7).
    summary: Option<String>,
    hint: Option<&'static str>,
}
impl Answer {
    fn text(text: String) -> Self {
        Self {
            output: Output::Text(text),
            warnings: Vec::new(),
            summary: None,
            hint: None,
        }
    }
    fn report(key: &'static str, value: Json) -> Self {
        Self::fields(vec![(key, value)])
    }
    fn fields(fields: Vec<(&'static str, Json)>) -> Self {
        let mut report = vec![("formatVersion", Json::Number(1))];
        report.extend(fields);
        Self {
            output: Output::Report(Json::Object(report)),
            warnings: Vec::new(),
            summary: None,
            hint: None,
        }
    }
    fn warnings(mut self, warnings: Vec<String>) -> Self {
        self.warnings = warnings;
        self
    }
    fn hint(mut self, hint: &'static str) -> Self {
        self.hint = Some(hint);
        self
    }
    fn summary(mut self, summary: String) -> Self {
        self.summary = Some(summary);
        self
    }
    /// The result, then on standard error the summary, the warnings and the
    /// hint, in that order (S2).
    fn write(self, out: &mut impl Write, err: &mut impl Write) -> io::Result<()> {
        match self.output {
            Output::Text(text) => out.write_all(text.as_bytes()),
            Output::Report(report) => json::write(out, &report),
        }?;
        out.flush()?;
        if let Some(summary) = self.summary {
            crate::output::summary(err, summary)?;
        }
        for warning in self.warnings {
            writeln!(err, "warning: {warning}")?;
        }
        if let Some(hint) = self.hint {
            writeln!(err, "hint: {hint}")?;
        }
        Ok(())
    }
}
pub(crate) fn dispatch(id: CommandId, args: &ArgMatches) -> Option<io::Result<u8>> {
    use CommandId::*;
    let json = args
        .try_get_one::<String>("format")
        .ok()
        .flatten()
        .is_some_and(|f| f == "json");
    let result = match id {
        Describe => describe::run(json),
        DelegateJobs => Ok(if json {
            Answer::report("jobs", jobs::report())
        } else {
            Answer::text(jobs::text())
        }),
        DelegateAdd => manage::add(args, json),
        DelegateSet => manage::set(args, json),
        DelegateRemove => manage::remove(args),
        DelegateList => manage::list(args, json),
        DelegateShow => manage::show(args, json),
        DelegateResolve => resolve::run(args, json),
        _ => return None,
    };
    Some(print(
        result,
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    ))
}
fn print(result: Result<Answer>, out: &mut impl Write, err: &mut impl Write) -> io::Result<u8> {
    match result {
        Ok(answer) => {
            answer.write(out, err)?;
            Ok(0)
        }
        Err(problem) => {
            crate::output::diagnostic(err, "error", problem.text())?;
            for hint in problem.hints {
                crate::output::diagnostic(err, "hint", hint)?;
            }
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
        .map_err(|_| trouble("cannot start the delegate runtime"))
}

#[cfg(test)]
#[path = "../../tests/support/install_runtime.rs"]
mod tests;
