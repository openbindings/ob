//! Document command entry points and common diagnostics.
mod canonical;
mod edit;
mod fmt;
mod guard;
pub(crate) use guard::{Guard, schema_reference};

mod layout;
#[cfg(test)]
pub(crate) use layout::format;
pub(crate) use layout::fragment_in;
pub(crate) use layout::next_root_field;
mod patch;
mod show;
mod write;
use crate::{
    error::{Error, Result},
    storage,
};
pub(crate) use write::{Splices, Style, write};

use crate::{
    command_id::CommandId,
    exit::Status,
    findings,
    obi::{self, Loaded},
    text,
};
use clap::ArgMatches;
use openbindings::{Document, Edit, Evidence, JsonKind, JsonValue};
use std::io::{self, Write};

fn finish(result: Result<Status>) -> io::Result<Status> {
    match result {
        Ok(status) => Ok(status),
        Err(Error::Command(status, message)) => {
            crate::output::diagnostic(&mut io::stderr().lock(), "error", message)?;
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
        crate::output::summary(&mut io::stderr().lock(), format_args!("wrote {path}"))?;
    }
    if arg(m, "format") == "json" {
        report(path, &bytes)?;
    }
    Ok(Status::Done)
}

/// R5's edit report. RFC 6902 writes a whole document as an add at the root.
fn report(path: &str, written: &str) -> Result<()> {
    let value = text::compact(written);
    let patch = JsonValue::parse(format!(r#"[{{"op":"add","path":"","value":{value}}}]"#))
        .expect("a patch around an admitted document");
    let report = crate::json::edit_report(path, true, true, crate::json::Json::Exact(patch), []);
    crate::json::write(&mut io::stdout().lock(), &report)?;
    Ok(())
}
