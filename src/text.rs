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

/// Quote a document operand, spelling an option-like relative path explicitly.
pub(crate) fn document_argument(argument: &str) -> Cow<'_, str> {
    if argument.starts_with('-') && argument != "-" {
        return Cow::Owned(shell(&format!("./{argument}")).into_owned());
    }
    shell(argument)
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

/// A cursor for one document's locations in byte order. A column counts
/// Unicode scalars. A tab counts as one.
#[derive(Default)]
pub(crate) struct Columns {
    line: usize,
    offset: usize,
    column: usize,
}

impl Columns {
    pub(crate) fn column(&mut self, text: &[u8], at: &SourceLocation) -> usize {
        let end = at.byte_offset.min(text.len());
        let start = end.saturating_sub(at.byte_column.saturating_sub(1));
        let (from, column) = if self.line == at.line && (start..=end).contains(&self.offset) {
            (self.offset, self.column)
        } else {
            (start, 1)
        };
        self.column = column + String::from_utf8_lossy(&text[from..end]).chars().count();
        self.line = at.line;
        self.offset = end;
        self.column
    }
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
