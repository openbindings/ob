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
    crate::json::report(&mut io::stdout().lock(), members, warnings)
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

pub(super) fn location(pointer: &str, at: &openbindings::SourceLocation, bytes: &[u8]) -> Json {
    Json::Line(vec![
        ("pointer", Json::string(pointer)),
        ("line", Json::Number(at.line)),
        ("column", Json::Number(text::column(bytes, at))),
        ("offset", Json::Number(at.byte_offset)),
    ])
}
