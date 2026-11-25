use super::profile::{Issue, Location, NotCompared, role_name};
use crate::{
    json::{Json, Members},
    output::Warnings,
    text,
};
use std::io;

pub(super) fn strings<'a>(values: impl IntoIterator<Item = &'a str>) -> Json {
    Json::Array(values.into_iter().map(Json::string).collect())
}
pub(super) fn write(members: Members, warnings: &Warnings) -> io::Result<()> {
    crate::json::report(&mut crate::output::stdout(), members, warnings)
}

/// A command's display form: each argument quoted for the shell, except a
/// placeholder (`<operation>`, `<shared-contract>`), which the user replaces.
pub(super) fn command(argv: &[String], placeholders: &[usize]) -> String {
    argv.iter()
        .enumerate()
        .map(|(i, arg)| {
            if placeholders.contains(&i) {
                arg.clone()
            } else {
                text::visible(&text::shell(arg)).into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A comparison's issues in JSON, compat's and those of an operation a merge
/// is refused for: what each text line says, with its parts as members.
pub(super) fn issues<'a>(issues: impl IntoIterator<Item = &'a Issue>) -> Json {
    Json::Array(issues.into_iter().map(issue).collect())
}
fn issue(i: &Issue) -> Json {
    let mut fields = vec![("issue", Json::string(i.kind))];
    if let Some(keyword) = &i.keyword {
        fields.push(("keyword", Json::string(keyword)));
    }
    if let Some(role) = i.role {
        fields.push(("checkedAs", Json::string(role_name(role))));
    }
    if let Some(slot) = i.slot {
        fields.push(("slot", Json::string(slot)));
    }
    if let Some(pointer) = &i.pointer {
        fields.push(("pointer", Json::string(pointer)));
    }
    fields.push(("detail", Json::string(&i.detail)));
    fields.push(("locations", places(&i.locations)));
    Json::Object(fields)
}
/// The slots a comparison skipped, each with the document that states none.
pub(super) fn not_compared<'a>(slots: impl IntoIterator<Item = &'a NotCompared>) -> Json {
    Json::Array(
        slots
            .into_iter()
            .map(|unstated| {
                Json::Object(vec![
                    ("slot", Json::string(unstated.slot)),
                    ("document", Json::string(&unstated.document)),
                ])
            })
            .collect(),
    )
}
/// Places in the two documents, each a location with its document's name.
pub(super) fn places(places: &[Location]) -> Json {
    Json::Array(
        places
            .iter()
            .map(|l| {
                Json::Line(vec![
                    ("document", Json::string(&l.document)),
                    ("pointer", Json::string(&l.pointer)),
                    ("line", Json::Number(l.line)),
                    ("column", Json::Number(l.column)),
                    ("offset", Json::Number(l.offset)),
                ])
            })
            .collect(),
    )
}

pub(super) fn location(pointer: &str, at: &openbindings::SourceLocation, bytes: &[u8]) -> Json {
    Json::Line(vec![
        ("pointer", Json::string(pointer)),
        ("line", Json::Number(at.line)),
        ("column", Json::Number(text::column(bytes, at))),
        ("offset", Json::Number(at.byte_offset)),
    ])
}
