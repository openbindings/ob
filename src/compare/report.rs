use crate::{json::Json, text};
use std::io;

pub(super) fn strings<'a>(values: impl IntoIterator<Item = &'a str>) -> Json {
    Json::Array(values.into_iter().map(Json::string).collect())
}
pub(super) fn write(value: Json) -> io::Result<()> {
    crate::json::write(&mut io::stdout().lock(), &value)
}

pub(super) fn command(argv: &[String], placeholder: bool) -> String {
    argv.iter()
        .enumerate()
        .map(|(i, arg)| {
            if placeholder && i + 1 == argv.len() {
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
