//! The two-document commands. Document meaning comes from retained SDK proofs.
mod compat;
mod diff;
mod merge;
mod profile;
mod report;

use crate::{command_id::CommandId, exit::Status, findings, obi, text, validate};
use clap::ArgMatches;
use openbindings::{Conformance, ConformantDocument, Document, Evidence, JsonLimits, Operation};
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
        let mut message = format!("error: {}", problem.text());
        for hint in &problem.hints {
            message.push_str(&format!("\nhint: {hint}"));
        }
        Self::Diagnostic(problem.status, message)
    }
}
fn trouble(message: impl std::fmt::Display) -> Error {
    Error::Diagnostic(Status::Trouble, format!("error: {message}"))
}
fn refused(message: impl std::fmt::Display) -> Error {
    Error::Diagnostic(Status::Refused, format!("error: {message}"))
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
    let quiet = id == CommandId::Compat && args.get_flag("quiet");
    let result = match id {
        CommandId::Diff => diff::run(args),
        CommandId::Compat => compat::run(args),
        CommandId::Merge => merge::run(args),
        _ => unreachable!("two-document command dispatch"),
    };
    match result {
        Ok(status) => Ok(status.code()),
        Err(Error::Io(error)) => Err(error),
        Err(Error::Diagnostic(status, message)) => {
            if !quiet {
                writeln!(io::stderr().lock(), "{message}")?;
            }
            Ok(status.code())
        }
    }
}
fn read(reader: &mut obi::Reader, argument: &str) -> Result<obi::Loaded> {
    if !obi::is_url(argument) {
        return Ok(reader.read(argument)?);
    }
    let url = reqwest::Url::parse(argument).map_err(|_| trouble("invalid document URL"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(trouble("give a document URL without credentials"));
    }
    if url.path() == "/" && url.query().is_none() && url.fragment().is_none() {
        return Ok(reader.read(argument)?);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let bytes = runtime.block_on(fetch(url))?;
    let validation = openbindings::validate_document(&bytes);
    Ok(obi::judge(argument, bytes.into(), validation)?)
}
async fn fetch(url: reqwest::Url) -> Result<Vec<u8>> {
    let client = reqwest::Client::builder()
        .build()
        .map_err(|_| trouble("cannot start HTTP client"))?;
    let mut response = client
        .get(url.clone())
        .send()
        .await
        .map_err(|e| trouble(e.without_url()))?;
    let status = response.status();
    if !status.is_success() {
        let hint = if matches!(status.as_u16(), 401 | 403) {
            "\nhint: fetch it with a tool that can sign in and give ob the file or standard input"
        } else {
            ""
        };
        return Err(trouble(format!(
            "{} answered HTTP {}{hint}",
            text::visible(url.as_str()),
            status.as_u16()
        )));
    }
    let limit = JsonLimits::default().max_bytes;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| trouble("cannot read HTTP response body"))?
    {
        if chunk.len() > limit.saturating_sub(bytes.len()) {
            return Err(trouble(format!(
                "the document exceeds the {limit}-byte admission limit"
            )));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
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
fn proof(loaded: &obi::Loaded, argument: &str, edit: bool) -> Result<ConformantDocument> {
    if let Some(proof) = loaded.validation.conformant() {
        return Ok(proof);
    }
    let name = text::visible(&loaded.name);
    let (status, code, message) = match loaded.validation.report().conclusion {
        Conformance::NonConformant => (
            Status::Refused,
            "ERR_DOCUMENT_NON_CONFORMANT",
            format!(
                "{name} is non-conformant ({})",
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
                "the conformance of {name} is undetermined ({})",
                rules(loaded, Evidence::Inconclusive)
            ),
        ),
    };
    Err(obi::Problem::new(status, code, message)
        .hint(format!(
            "ob validate {} lists the findings",
            text::shell(argument)
        ))
        .into())
}
fn readable<'a>(loaded: &'a obi::Loaded, argument: &str) -> Result<&'a Document> {
    let report = loaded.validation.report();
    let doc = loaded.validation.document().filter(|doc| {
        doc.value().view().members().is_some()
            && report.evidence.get("OBI-01") == Some(&Evidence::Met)
    });
    let hint = format!("ob validate {} lists the findings", text::shell(argument));
    let Some(doc) = doc else {
        let mut message = format!(
            "cannot read {} as a JSON object meeting OBI-01",
            text::visible(&loaded.name)
        );
        for finding in findings::shown(loaded).iter().take(3) {
            message.push_str(&format!("\n  {}", finding.line(&loaded.name)));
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
            "has undetermined conformance"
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
