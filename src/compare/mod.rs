//! The two-document commands. Document meaning comes from retained SDK proofs.
mod compat;
mod diff;
mod merge;
mod profile;
mod report;

use crate::{command_id::CommandId, exit::Status, findings, obi, text, validate};
use clap::ArgMatches;
use openbindings::{Conformance, ConformantDocument, Document, Evidence, Operation};
use std::{
    collections::BTreeSet,
    io::{self, Write},
};

type Result<T> = std::result::Result<T, Error>;

enum Error {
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
        let mut message = problem.text();
        for hint in &problem.hints {
            message.push_str(&format!("\nhint: {hint}"));
        }
        Self::Diagnostic(problem.status, message)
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
pub(crate) fn run(id: CommandId, args: &ArgMatches) -> io::Result<u8> {
    let result = match id {
        CommandId::Diff => diff::run(args),
        CommandId::Compat => compat::run(args),
        CommandId::Merge => merge::run(args),
        _ => unreachable!("two-document command dispatch"),
    };
    match result {
        Ok(status) => Ok(status.code()),
        Err(Error::Io(error)) => Err(error),
        // compat -q hides the report, warnings and hints, never an error:
        // an error is not an answer (grep -q, git diff --quiet; STYLE S11).
        Err(Error::Diagnostic(status, message)) => {
            crate::output::diagnostic(&mut io::stderr().lock(), "error", message)?;
            Ok(status.code())
        }
    }
}
fn read(reader: &mut obi::Reader, argument: &str) -> Result<obi::Loaded> {
    Ok(reader.read(argument)?)
}

impl From<crate::error::Error> for Error {
    fn from(error: crate::error::Error) -> Self {
        match error {
            crate::error::Error::Command(status, message) => Self::Diagnostic(status, message),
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
    Err(obi::Problem::new(status, code, message)
        .hint(format!(
            "ob validate {} lists the findings",
            validate::operand(argument, operand.placeholder)
        ))
        .into())
}
fn readable<'a>(
    loaded: &'a obi::Loaded,
    argument: &str,
    placeholder: &str,
) -> Result<&'a Document> {
    let report = loaded.validation.report();
    let doc = loaded.validation.document().filter(|doc| {
        doc.value().view().members().is_some()
            && report.evidence.get("OBI-01") == Some(&Evidence::Met)
    });
    let hint = format!(
        "ob validate {} lists the findings",
        validate::operand(argument, placeholder)
    );
    let Some(doc) = doc else {
        let mut message = format!(
            "cannot read {} as a JSON object meeting OBI-01",
            text::visible(&loaded.name)
        );
        let shown = findings::shown(loaded);
        for (line, _) in findings::lines(&shown, &loaded.name).into_iter().take(3) {
            message.push_str(&format!("\n  {line}"));
        }
        return Err(trouble(format!("{message}\nhint: {hint}")));
    };
    if report.conclusion != Conformance::Conformant {
        let affected: Vec<_> = report
            .evidence
            .iter()
            .filter(|(_, e)| matches!(e, Evidence::Violated | Evidence::Inconclusive))
            .map(|(r, _)| *r)
            .collect();
        let state = if report.conclusion == Conformance::NonConformant {
            "is non-conformant"
        } else {
            "is undetermined"
        };
        writeln!(
            io::stderr().lock(),
            "warning: {} {state} ({}); {hint}",
            text::visible(&loaded.name),
            affected.join(", ")
        )?;
    }
    Ok(doc)
}
fn operation(doc: &ConformantDocument, name: &str, file: &str) -> Result<Operation> {
    Ok(validate::operation(doc, name, file)?)
}
fn selected(args: &ArgMatches, doc: &ConformantDocument, file: &str) -> Result<BTreeSet<String>> {
    operations(args)
        .map(|name| operation(doc, name, file).map(|op| op.key().to_owned()))
        .collect()
}
fn escape(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}
fn entry(map: &str, key: &str) -> String {
    format!("/{map}/{}", escape(key))
}
