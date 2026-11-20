//! Document command entry points and common diagnostics.
mod canonical;
mod edit;
mod fmt;
mod guard;
mod http;
mod layout;
mod patch;
mod show;
mod storage;

use crate::{
    command_id::CommandId,
    exit::Status,
    findings,
    obi::{self, Loaded, Problem},
    text,
};
use clap::ArgMatches;
use openbindings::{Document, Edit, Evidence, JsonKind, JsonValue};
use std::io::{self, Write};

type Result<T> = std::result::Result<T, Error>;

enum Error {
    Command(Status, String),
    Output(io::Error),
}
impl Error {
    fn usage(message: impl Into<String>) -> Self {
        Self::Command(Status::Trouble, message.into())
    }
    fn refused(message: impl Into<String>) -> Self {
        Self::Command(Status::Refused, message.into())
    }
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Output(e)
    }
}
impl From<Problem> for Error {
    fn from(p: Problem) -> Self {
        let mut message = p.text();
        for hint in p.hints {
            message.push_str("\nhint: ");
            message.push_str(&hint);
        }
        Self::Command(p.status, message)
    }
}
fn finish(result: Result<Status>) -> io::Result<Status> {
    match result {
        Ok(status) => Ok(status),
        Err(Error::Command(status, message)) => {
            writeln!(io::stderr().lock(), "error: {message}")?;
            Ok(status)
        }
        Err(Error::Output(error)) => Err(error),
    }
}
pub(crate) fn run(id: CommandId, m: &ArgMatches) -> io::Result<u8> {
    finish(match id {
        CommandId::Init => init(m),
        CommandId::Fmt => fmt::run(m),
        CommandId::Show => show::run(m),
        CommandId::Patch => patch::run(m),
        _ => unreachable!("document command dispatch"),
    })
    .map(Status::code)
}

fn arg<'a>(m: &'a ArgMatches, name: &str) -> &'a str {
    m.get_one::<String>(name)
        .expect("required or defaulted argument")
}
fn local(path: &str) -> Result<()> {
    if obi::is_url(path) {
        return Err(Error::usage("the document to write must be a path or -"));
    }
    Ok(())
}
fn hint(path: &str) -> String {
    format!(
        "ob validate {} lists the findings",
        text::document_argument(path)
    )
}
fn readable<'a>(input: &'a Loaded, path: &str) -> Result<&'a Document> {
    if let Some(doc) = input.validation.document()
        && doc.value().view().kind() == JsonKind::Object
        && input.validation.report().evidence["OBI-01"] == Evidence::Met
    {
        return Ok(doc);
    }
    Err(unreadable_document(input, path))
}

fn unreadable_document(input: &Loaded, path: &str) -> Error {
    let mut message = format!("cannot read {} as an OpenBindings document", input.name);
    for item in findings::shown(input).iter().take(3) {
        message.push_str("\n  ");
        message.push_str(&item.line(&input.name));
    }
    message.push_str(&format!("\nhint: {}", hint(path)));
    Error::usage(message)
}
fn init(m: &ArgMatches) -> Result<Status> {
    let path = arg(m, "obi");
    local(path)?;
    let mut edits = Vec::new();
    for (flag, field) in [
        ("name", "name"),
        ("interface-version", "version"),
        ("description", "description"),
    ] {
        if let Some(s) = m.get_one::<String>(flag) {
            if field == "version" && s.is_empty() {
                return Err(Error::usage("--interface-version must not be empty"));
            }
            let value = JsonValue::string(s).map_err(|e| Error::usage(e.to_string()))?;
            edits.push(Edit::set(&[field], value));
        }
    }
    let doc = Document::new()
        .edit(&edits)
        .map_err(|e| Error::usage(e.to_string()))?;
    let validation = doc
        .validate()
        .map_err(|_| Error::usage("cannot create this document"))?;
    if validation.conformant().is_none() {
        return Err(Error::usage(
            "the supplied fields do not form a conformant document",
        ));
    }
    let bytes = layout::format(&doc)?;
    storage::create(path, bytes.as_bytes(), m.get_flag("force"))?;
    if path != "-" {
        writeln!(io::stderr().lock(), "wrote {path}")?;
    }
    Ok(Status::Done)
}
