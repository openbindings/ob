//! Operation, binding and dependency commands. Readers retain the SDK's
//! document revision throughout selection, rendering and edit planning.
mod add;
mod binding;
mod dependency_add;
mod document;
mod edit;
mod list;
mod operation;
mod operation_add;
mod schema_add;
mod show;

use crate::{
    command_id::CommandId,
    findings::Place,
    json::{self, Json},
    obi, text,
};
use clap::ArgMatches;
use document::Parts;
use openbindings::JsonRef;
use std::io::{self, Write};

pub(super) fn handles(id: CommandId) -> bool {
    use CommandId::*;
    matches!(
        id,
        DependencyAdd
            | SchemaAdd
            | OperationAdd
            | OperationExampleAdd
            | OperationList
            | OperationShow
            | OperationRename
            | OperationRemove
            | BindingList
            | BindingShow
            | BindingAdd
            | DependencyList
            | DependencyShow
    )
}

struct Error {
    code: u8,
    message: String,
}

impl Error {
    fn usage(message: impl Into<String>) -> Self {
        Self {
            code: 2,
            message: message.into(),
        }
    }
    fn refused(message: impl Into<String>) -> Self {
        Self {
            code: 3,
            message: message.into(),
        }
    }
}

impl From<obi::Problem> for Error {
    fn from(p: obi::Problem) -> Self {
        let mut message = p.text();
        for hint in p.hints {
            message.push_str(&format!("\nhint: {hint}"));
        }
        Self {
            code: p.status.code(),
            message,
        }
    }
}

impl From<crate::error::Error> for Error {
    fn from(error: crate::error::Error) -> Self {
        match error {
            crate::error::Error::Command(status, message) => Self {
                code: status.code(),
                message,
            },
            crate::error::Error::Output(error) => error.into(),
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self {
            code: if e.kind() == io::ErrorKind::BrokenPipe {
                0
            } else {
                2
            },
            message: e.to_string(),
        }
    }
}

type Result<T> = std::result::Result<T, Error>;
fn arg<'a>(m: &'a ArgMatches, id: &str) -> &'a str {
    m.get_one::<String>(id)
        .map(String::as_str)
        .unwrap_or_default()
}

pub(super) fn run(id: CommandId, m: &ArgMatches) -> io::Result<u8> {
    match execute(id, m) {
        Ok(()) => Ok(0),
        Err(error) => {
            if error.code != 0 {
                crate::output::diagnostic(&mut io::stderr(), "error", error.message)?;
            }
            Ok(error.code)
        }
    }
}

fn execute(id: CommandId, m: &ArgMatches) -> Result<()> {
    use CommandId::*;
    let editing = matches!(
        id,
        DependencyAdd
            | SchemaAdd
            | OperationAdd
            | OperationExampleAdd
            | OperationRename
            | OperationRemove
            | BindingAdd
    );
    let argument = arg(m, "obi");
    let loaded = document::load(argument, editing)?;
    let parts = Parts::new(&loaded, argument, editing)?;
    match id {
        OperationList | BindingList | DependencyList => list::run(&parts, id, m),
        OperationShow | BindingShow | DependencyShow => show::run(&parts, id, m),
        SchemaAdd => edit::finish(&parts, m, schema_add::plan(&parts, m)?),
        DependencyAdd => edit::finish(&parts, m, dependency_add::plan(&parts, m)?),
        OperationAdd => edit::finish(&parts, m, operation_add::operation(&parts, m)?),
        OperationExampleAdd => edit::finish(&parts, m, operation_add::example(&parts, m)?),
        OperationRename => edit::finish(&parts, m, operation::rename(&parts, m)?),
        OperationRemove => edit::finish(&parts, m, operation::remove(&parts, m)?),
        BindingAdd => {
            let mut err = io::stderr().lock();
            let change = binding::add(&parts, m, &mut err)?;
            edit::finish_to(&parts, m, change, &mut io::stdout().lock(), &mut err)
        }
        _ => unreachable!("dispatch restricted to parts"),
    }
}

fn field<'a>(v: JsonRef<'a>, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str()
}
fn members(v: Option<JsonRef<'_>>) -> impl Iterator<Item = (&str, JsonRef<'_>)> {
    v.and_then(|v| v.members())
        .into_iter()
        .flatten()
        .filter_map(|m| Some((m.name.as_str()?, m.value)))
}
fn strings<'a>(v: JsonRef<'a>, key: &str) -> impl Iterator<Item = &'a str> {
    v.get(key)
        .and_then(|x| x.elements())
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str())
}
fn array<'a>(items: impl IntoIterator<Item = &'a str>) -> Json {
    Json::Array(items.into_iter().map(Json::string).collect())
}
/// The document operand of a command a hint gives: `-` is `<obi>`, since the
/// document on standard input is not there to read again (spine, R7).
fn hint_document(argument: &str) -> std::borrow::Cow<'_, str> {
    if argument == "-" {
        "<obi>".into()
    } else {
        text::document_argument(argument)
    }
}
fn path(parent: &str, key: &str) -> String {
    format!("{parent}/{}", key.replace('~', "~0").replace('/', "~1"))
}
fn location(bytes: &[u8], v: JsonRef<'_>) -> Json {
    crate::validate::location(&Place::new(bytes, &v.location()))
}
use crate::output::{measure, row as table_line};

/// Widen the columns to a row's cells but its last, which nothing follows:
/// a short row's last cell, such as where a row is unreadable, spans the rest.
fn measure_row(widths: &mut Vec<usize>, row: &[String]) {
    measure(widths, &row[..row.len().saturating_sub(1)]);
}

fn table(rows: &[Vec<String>]) -> String {
    let mut widths = Vec::new();
    for row in rows {
        measure_row(&mut widths, row);
    }
    let mut out = String::new();
    for row in rows {
        out.push_str(&table_line(row, &widths));
        out.push('\n');
    }
    out
}

/// Lay out rows in two passes, retaining only column widths and one row.
/// `rows(true)` gives the rows to measure, whose last cells are not read.
fn write_table<I>(
    out: &mut impl Write,
    rows: impl Fn(bool) -> I,
    label: Option<&str>,
) -> io::Result<()>
where
    I: Iterator<Item = Vec<String>>,
{
    let mut widths = Vec::new();
    for row in rows(true) {
        measure_row(&mut widths, &row);
    }
    for (i, row) in rows(false).enumerate() {
        if let Some(label) = label {
            write!(out, "{:<18}", if i == 0 { label } else { "" })?;
        }
        writeln!(out, "{}", table_line(&row, &widths))?;
    }
    Ok(())
}
fn words<'a>(items: impl IntoIterator<Item = &'a str>, empty: &str) -> String {
    let joined = items
        .into_iter()
        .map(text::visible)
        .collect::<Vec<_>>()
        .join(", ");
    if joined.is_empty() {
        empty.into()
    } else {
        joined
    }
}

/// A value on one line in ob's layout: `{ "a": 1 }`, `[1, 2]`, tokens exact.
fn inline(v: JsonRef<'_>) -> String {
    single_line(v, true)
}

/// A compact spelling for a value in a text table.
fn compact(value: JsonRef<'_>) -> String {
    single_line(value, false)
}

// The SDK admits deeply nested values. Walk their tokens once, without
// recursing or rebuilding every enclosing string on the way back out.
fn single_line(v: JsonRef<'_>, spaces: bool) -> String {
    let mut output = String::new();
    let mut quoted = false;
    let mut escaped = false;
    let mut previous = None;
    for c in v.text().chars() {
        if quoted {
            output.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
                previous = Some('"');
            }
            continue;
        }
        if c.is_ascii_whitespace() {
            continue;
        }
        if spaces
            && ((previous == Some('{') && c != '}')
                || (c == '}' && previous != Some('{'))
                || matches!(previous, Some(':' | ',')))
        {
            output.push(' ');
        }
        output.push(c);
        quoted = c == '"';
        previous = Some(c);
    }
    output
}
