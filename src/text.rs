//! Small text conversions for what ob prints: shell quoting for commands it
//! suggests (spine, R7), visible control characters, character columns.
use openbindings::{Pointer, SourceLocation};
use std::borrow::Cow;

/// An argument quoted for a POSIX shell where it needs it.
pub(crate) fn shell(argument: &str) -> Cow<'_, str> {
    let plain = !argument.is_empty()
        && argument
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-./:@%+=,".contains(&b));
    if plain {
        Cow::Borrowed(argument)
    } else {
        Cow::Owned(format!("'{}'", argument.replace('\'', r"'\''")))
    }
}

/// Text from a document, with control characters escaped so one finding stays
/// one line and nothing reaches the terminal raw.
pub(crate) fn visible(text: &str) -> Cow<'_, str> {
    if !text.chars().any(char::is_control) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.chars()
            .map(|c| {
                if c.is_control() {
                    format!("\\u{:04x}", u32::from(c))
                } else {
                    c.to_string()
                }
            })
            .collect(),
    )
}

/// A pointer in a line of text; the root, the empty pointer, shows as `/`,
/// as the draft's sessions show it.
pub(crate) fn at(pointer: &Pointer) -> String {
    let text = pointer.to_string();
    if text.is_empty() {
        "/".to_owned()
    } else {
        visible(&text).into_owned()
    }
}

/// A pointer as JSON carries it: exact text, or, through a member name holding
/// an unpaired surrogate, each such unit replaced as the SDK serializes it.
pub(crate) fn pointer(pointer: &Pointer) -> String {
    match pointer.as_str() {
        Some(text) => text.to_owned(),
        None => String::from_utf16_lossy(&pointer.utf16_units().collect::<Vec<_>>()),
    }
}

/// The one-based character column of a location the SDK gives in UTF-8 bytes,
/// counted in the text the location refers to.
pub(crate) fn column(text: &[u8], at: &SourceLocation) -> usize {
    let end = at.byte_offset.min(text.len());
    let start = end.saturating_sub(at.byte_column - 1);
    String::from_utf8_lossy(&text[start..end]).chars().count() + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_quotes_only_where_needed() {
        assert_eq!(shell("tasks.obi.json"), "tasks.obi.json");
        assert_eq!(shell("https://api.example.com"), "https://api.example.com");
        assert_eq!(shell("my docs/it's.json"), r"'my docs/it'\''s.json'");
        assert_eq!(shell(""), "''");
    }

    #[test]
    fn control_characters_are_escaped() {
        assert_eq!(visible("/bindings/a\nb"), "/bindings/a\\u000ab");
        assert_eq!(visible("/plain/é"), "/plain/é");
    }
}
