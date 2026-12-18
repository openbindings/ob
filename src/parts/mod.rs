//! `ob show <obi> <part>`: one part of a document in full (choice 63).
//! Readers retain the SDK's document revision throughout selection and
//! rendering.
mod document;
mod show;

use crate::{exit::Status, findings::Place, obi, output::Warnings, text};
use document::Parts;
use openbindings::JsonRef;
use std::io::{self, Write};

/// Print the part `part` of the document `loaded`, read from `argument`:
/// its text view, or with `json` the part as stored (spine, R4, R6).
pub(crate) fn show(
    loaded: &obi::Loaded,
    argument: &str,
    part: &str,
    json: bool,
    warnings: &Warnings,
) -> crate::error::Result<()> {
    let shown =
        Parts::new(loaded, argument).and_then(|parts| show::run(&parts, part, json, warnings));
    match shown {
        Ok(()) => Ok(()),
        // A closed standard output stops the view and is no error.
        Err(error) if error.code == 0 => Ok(()),
        Err(error) => {
            let status = if error.code == 3 {
                Status::Refused
            } else {
                Status::Trouble
            };
            Err(crate::error::Error::Command(status, error.message))
        }
    }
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
        Self {
            code: p.status.code(),
            message: p.printed(),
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
            crate::error::Error::Problem(problem) => problem.into(),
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

fn field<'a>(v: JsonRef<'a>, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str().map(parsed)
}
fn members(v: Option<JsonRef<'_>>) -> impl Iterator<Item = (&str, JsonRef<'_>)> {
    v.and_then(|v| v.members())
        .into_iter()
        .flatten()
        .filter_map(|m| Some((crate::validate::member_name(m.name.as_str())?, m.value)))
}
fn strings<'a>(v: JsonRef<'a>, key: &str) -> impl Iterator<Item = &'a str> {
    v.get(key)
        .and_then(|x| x.elements())
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(parsed))
}
/// A string of the document ob parsed from its text, which every part shown
/// is: the SDK lends each string it parsed, and owns only the Base64 of a
/// value built from native bytes, which no parsed document holds.
fn parsed(text: std::borrow::Cow<'_, str>) -> &str {
    match text {
        std::borrow::Cow::Borrowed(text) => text,
        std::borrow::Cow::Owned(_) => unreachable!("a parsed document's strings are borrowed"),
    }
}
/// The document operand of a command a hint gives: `-` is `<obi>`, since the
/// document on standard input is not there to read again (spine, R7).
fn hint_document(argument: &str) -> std::borrow::Cow<'_, str> {
    text::hint_document(argument)
}
fn path(parent: &str, key: &str) -> String {
    format!("{parent}/{}", key.replace('~', "~0").replace('/', "~1"))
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

/// A compact spelling for a value in a text table.
fn compact(value: JsonRef<'_>) -> String {
    text::compact(&value.text())
}
