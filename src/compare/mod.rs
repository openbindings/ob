//! compat and merge, the two-document commands. Document meaning comes
//! from retained SDK proofs.
mod changes;
mod compat;
mod merge;
mod profile;
mod report;

use crate::{
    command_id::CommandId,
    exit::Status,
    findings, obi,
    output::{Warning, Warnings},
    text, validate,
};
use clap::ArgMatches;
use openbindings::{Conformance, ConformantDocument, Document, Evidence, Operation};
use std::{
    collections::BTreeSet,
    io::{self, Write},
};

pub(crate) use compat::bind;
pub(crate) use openbindings_cli::comparison::limits;
pub(crate) use profile::{Side, realized};

type Result<T> = std::result::Result<T, Error>;

enum Error {
    Draft(&'static str, Box<obi::Problem>),
    Diagnostic(Status, String),
    Io(io::Error),
}
impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
impl From<obi::Problem> for Error {
    fn from(problem: obi::Problem) -> Self {
        Self::Diagnostic(problem.status, problem.printed())
    }
}
fn trouble(message: impl std::fmt::Display) -> Error {
    Error::Diagnostic(Status::Trouble, message.to_string())
}
fn refused(message: impl std::fmt::Display) -> Error {
    Error::Diagnostic(Status::Refused, message.to_string())
}
fn arg<'a>(args: &'a ArgMatches, key: &str) -> &'a str {
    args.get_one::<String>(key).map_or("", String::as_str)
}
fn operations(args: &ArgMatches) -> impl Iterator<Item = &str> {
    args.get_many::<String>("operation")
        .into_iter()
        .flatten()
        .map(String::as_str)
}
pub(crate) fn run(id: CommandId, args: &ArgMatches, warnings: &Warnings) -> io::Result<u8> {
    let result = match id {
        CommandId::Compat => compat::run(args, warnings),
        CommandId::Merge => merge::run(args, warnings),
        _ => unreachable!("two-document command dispatch"),
    };
    match result {
        Ok(status) => Ok(status.code()),
        Err(Error::Io(error)) => Err(error),
        Err(Error::Draft(side, problem)) => {
            if arg(args, "format") == "json" && !(id == CommandId::Compat && args.get_flag("quiet"))
            {
                use crate::json::Json;
                crate::json::draft_report(
                    vec![("side", Json::string(side)), ("error", problem.json())],
                    warnings,
                )?;
            }
            crate::output::diagnostic(
                &mut crate::output::stderr(),
                "error",
                format!("{side}: {}", problem.text()),
            )?;
            Ok(problem.status.code())
        }
        // compat -q hides the report, warnings and hints, never an error:
        // an error is not an answer (grep -q, git diff --quiet; STYLE S11).
        Err(Error::Diagnostic(status, message)) => {
            // The hints come last (STYLE S2).
            let shown = match message.split_once("\nhint: ") {
                Some((error, _)) if id == CommandId::Compat && args.get_flag("quiet") => error,
                _ => &message,
            };
            crate::output::diagnostic(&mut crate::output::stderr(), "error", shown)?;
            Ok(status.code())
        }
    }
}
fn read(reader: &mut obi::Reader<'_>, argument: &str) -> Result<obi::Loaded> {
    Ok(reader.read(argument)?)
}

impl From<crate::error::Error> for Error {
    fn from(error: crate::error::Error) -> Self {
        match error {
            crate::error::Error::Command(status, message) => Self::Diagnostic(status, message),
            crate::error::Error::Problem(problem) => problem.into(),
            crate::error::Error::Output(error) => Self::Io(error),
        }
    }
}

fn rules(loaded: &obi::Loaded, evidence: Evidence) -> String {
    loaded
        .validation
        .report()
        .evidence
        .iter()
        .filter(|(_, state)| **state == evidence)
        .map(|(rule, _)| *rule)
        .collect::<Vec<_>>()
        .join(", ")
}
/// How a command names one of its document arguments: the placeholder a
/// copyable command shows for standard input (STYLE S6), and what cannot be
/// done with that document when it does not conform (STYLE S4).
#[derive(Clone, Copy)]
pub(super) struct Operand {
    pub placeholder: &'static str,
    pub consequence: &'static str,
}
fn proof(
    loaded: &obi::Loaded,
    argument: &str,
    edit: bool,
    operand: Operand,
) -> Result<ConformantDocument> {
    if let Some(proof) = loaded.validation.conformant() {
        return Ok(proof);
    }
    let name = text::visible(&loaded.name);
    let consequence = operand.consequence;
    let (status, code, message) = match loaded.validation.report().conclusion {
        Conformance::NonConformant => (
            Status::Refused,
            "ERR_DOCUMENT_NON_CONFORMANT",
            format!(
                "{name} is non-conformant ({}), so {consequence}",
                rules(loaded, Evidence::Violated)
            ),
        ),
        _ => (
            if edit {
                Status::Refused
            } else {
                Status::NoVerdict
            },
            "ERR_DOCUMENT_UNDETERMINED",
            format!(
                "{name} is undetermined ({}), so {consequence}",
                rules(loaded, Evidence::Inconclusive)
            ),
        ),
    };
    let mut problem = obi::Problem::new(status, code, message).hint(format!(
        "ob validate {} lists the findings",
        validate::operand(argument, operand.placeholder)
    ));
    problem.details = crate::findings::first(loaded);
    problem.hints.extend(loaded.limit_hint());
    Err(problem.into())
}
fn selected(args: &ArgMatches, side: &profile::Side) -> Result<BTreeSet<String>> {
    let (doc, file) = (&side.doc, side.argument.as_str());
    operations(args)
        .map(|name| {
            validate::identified(doc, name, file)
                .map(|op| op.key().to_owned())
                .map_err(|p| validate::listed(p, doc, file, side.placeholder).into())
        })
        .collect()
}
fn escape(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}
fn entry(map: &str, key: &str) -> String {
    format!("/{map}/{}", escape(key))
}
