//! Small text conversions for what ob prints: shell quoting for commands it
//! suggests (spine, R7), visible control characters, character columns.
use openbindings::{Pointer, SourceLocation};
use std::{borrow::Cow, fmt::Write};

/// A URL without the parts that can hold a secret, as the fetcher gives a
/// URL it refuses: its userinfo (`user:password@`), its query and its
/// fragment, unescaped, for a report's exact string.
pub(crate) fn uncredentialed(url: &str) -> Cow<'_, str> {
    let url = url.split(['?', '#']).next().unwrap_or(url);
    // A server reference can begin with an authority and inherit its scheme.
    let authority_start = if url.starts_with("//") {
        Some(2)
    } else {
        url.find("://").map(|index| index + 3)
    };
    if let Some(start) = authority_start {
        let (prefix, rest) = url.split_at(start);
        let authority = &rest[..rest.find('/').unwrap_or(rest.len())];
        if let Some(at) = authority.rfind('@') {
            return Cow::Owned(format!("{prefix}{}", &rest[at + 1..]));
        }
    }
    Cow::Borrowed(url)
}

/// Display a URL as every message and hint ob prints gives it:
/// [uncredentialed], with control characters escaped.
pub(crate) fn public_url(url: &str) -> Cow<'_, str> {
    match uncredentialed(url) {
        Cow::Borrowed(url) => visible(url),
        Cow::Owned(url) => Cow::Owned(visible(&url).into_owned()),
    }
}

/// A URL in a command a hint gives: quoted for the shell, or the
/// placeholder `'<url>'` for one whose query or fragment messages hide, as
/// every hint that repeats a URL has it.
pub(crate) fn hint_url(url: &str) -> Cow<'_, str> {
    if public_url(url) == url {
        shell(url)
    } else {
        Cow::Borrowed("'<url>'")
    }
}

/// An argument quoted where it needs it, for the shell a person types ob's
/// suggestions into: a POSIX shell, and on Windows PowerShell, the shell
/// it opens and one `ob completion` serves.
pub(crate) fn shell(argument: &str) -> Cow<'_, str> {
    if cfg!(windows) {
        powershell(argument)
    } else {
        posix(argument)
    }
}

/// An argument quoted for a POSIX shell where it needs it.
fn posix(argument: &str) -> Cow<'_, str> {
    if argument.chars().any(needs_escape) {
        // POSIX dollar-single-quotes keep control bytes out of the command
        // text, including a trailing newline in the argument.
        let mut word = String::from("$'");
        for byte in argument.bytes() {
            match byte {
                b'\'' | b'\\' => {
                    word.push('\\');
                    word.push(byte as char);
                }
                0x20..=0x7e => word.push(byte as char),
                _ => {
                    let _ = write!(word, "\\{byte:03o}");
                }
            }
        }
        word.push('\'');
        return Cow::Owned(word);
    }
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

/// An argument quoted for PowerShell where it needs it. A backslash is a
/// path's separator there and plain, as is the tilde of a short name such
/// as `RUNNER~1`; a leading `@` would splat a variable, a leading `~` name a
/// home directory and a comma make a list, so they are quoted. Single quotes
/// keep the rest as it is, a quote doubled, and PowerShell reads the
/// typographic single quotes as quotes too.
fn powershell(argument: &str) -> Cow<'_, str> {
    if argument.chars().any(needs_escape) {
        // Double quotes, in which a subexpression gives each UTF-16 unit of a
        // control character, in every PowerShell version; a backtick escapes
        // what would otherwise end or expand the string.
        let mut word = String::from("\"");
        for c in argument.chars() {
            if needs_escape(c) {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    let _ = write!(word, "$([char]0x{unit:04x})");
                }
                continue;
            }
            if matches!(c, '`' | '$' | '"' | '\u{201c}' | '\u{201d}' | '\u{201e}') {
                word.push('`');
            }
            word.push(c);
        }
        word.push('"');
        return Cow::Owned(word);
    }
    let plain = !argument.is_empty()
        && !argument.starts_with(['@', '~'])
        && argument
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-./:\\@~%+=".contains(&b));
    if plain {
        return Cow::Borrowed(argument);
    }
    let mut word = String::from("'");
    for c in argument.chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            word.push(c);
        }
        word.push(c);
    }
    word.push('\'');
    Cow::Owned(word)
}

/// Names joined as prose with `conjunction`: `a`, `a and b`, `a, b and c`.
pub(crate) fn series<S: AsRef<str>>(names: &[S], conjunction: &str) -> String {
    match names {
        [] => String::new(),
        [one] => one.as_ref().to_owned(),
        [rest @ .., last] => {
            let rest: Vec<&str> = rest.iter().map(AsRef::as_ref).collect();
            format!("{} {conjunction} {}", rest.join(", "), last.as_ref())
        }
    }
}

/// Quote a document operand, spelling an option-like relative path explicitly.
pub(crate) fn document_argument(argument: &str) -> Cow<'_, str> {
    if argument.starts_with('-') && argument != "-" {
        return Cow::Owned(shell(&format!("./{argument}")).into_owned());
    }
    shell(argument)
}

/// A document operand in a command a hint gives: `-` is the placeholder
/// `'<obi>'`, since the document on standard input is not there to read again,
/// quoted since a shell takes a bare one for a redirection (R7, STYLE S6).
pub(crate) fn hint_document(argument: &str) -> Cow<'_, str> {
    if argument == "-" {
        Cow::Borrowed("'<obi>'")
    } else {
        document_argument(argument)
    }
}

/// Text from a document, with control characters escaped so one finding stays
/// one line and nothing reaches the terminal raw.
pub(crate) fn visible(text: &str) -> Cow<'_, str> {
    if !text.chars().any(needs_escape) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if needs_escape(c) {
            escape(&mut out, c);
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// `c` as a JSON string escapes it: `\u202e`, or two surrogates.
pub(crate) fn escape(out: &mut String, c: char) {
    for unit in c.encode_utf16(&mut [0; 2]) {
        let _ = write!(out, "\\u{unit:04x}");
    }
}

/// JSON text, or a diff of it, as a terminal shows it: what [needs_escape]
/// names is escaped, but for the tabs and line ends that lay it out. With it,
/// how many characters are.
pub(crate) fn displayed(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut escaped = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        // A carriage return that ends no line would hide the line before it.
        let layout = matches!(c, '\t' | '\n') || c == '\r' && chars.peek() == Some(&'\n');
        if needs_escape(c) && !layout {
            escape(&mut out, c);
            escaped += 1;
        } else {
            out.push(c);
        }
    }
    (out, escaped)
}

/// A name as text shows it, such as a document's file name (STYLE S3):
/// controls escaped as `visible` escapes them, and a backslash doubled, so
/// a name holding the six characters `\u000a` reads apart from one holding
/// a newline (e2e4-ci F16). A name with neither is shown as it is. On
/// Windows a backslash separates a path's names, and stays as it is: no
/// Windows file name holds a control character, so none reads as escaped.
pub(crate) fn name(text: &str) -> Cow<'_, str> {
    let doubled = |c| c == '\\' && !cfg!(windows);
    if !text.chars().any(|c| doubled(c) || needs_escape(c)) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 1);
    for c in text.chars() {
        if doubled(c) {
            out.push_str("\\\\");
        } else if needs_escape(c) {
            escape(&mut out, c);
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// JSON text without the layout between its tokens; every token keeps its
/// exact spelling.
pub(crate) fn compact(json: &str) -> String {
    let (mut quoted, mut escaped) = (false, false);
    json.chars()
        .filter(|&c| {
            let keep = quoted || !c.is_ascii_whitespace();
            if escaped {
                escaped = false;
            } else if quoted && c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = !quoted;
            }
            keep
        })
        .collect()
}

/// Unicode Bidi_Control, line/paragraph separators, C0/C1 controls, tag
/// characters and the zero width space. The joiners (U+200C, U+200D) are
/// text, which Persian, Hindi and emoji use (choice 77).
pub(crate) fn needs_escape(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200b}' | '\u{200e}'..='\u{200f}' |
        '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' |
        '\u{e0000}'..='\u{e007f}')
}

/// A pointer in a line of text; the root, the empty pointer, shows as `/`,
/// as the draft's sessions show it.
pub(crate) fn at(pointer: &Pointer) -> String {
    visible(pointer_text(&pointer.to_string())).into_owned()
}

/// A pointer's text as a line shows it: the root, the empty pointer, as `/`
/// (`ob help output`).
pub(crate) fn pointer_text(pointer: &str) -> &str {
    if pointer.is_empty() { "/" } else { pointer }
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

/// Character column of an isolated location. For ordered positions, reuse a cursor.
pub(crate) fn column(text: &[u8], at: &SourceLocation) -> usize {
    Columns::default().column(text, at)
}

/// The byte offset in `source` of `token`, a value's or a name's text from
/// the document parsed from `source`: JsonRef::text is a slice of that
/// source, so this builds no pointer, as JsonRef::location does.
pub(crate) fn offset(source: &[u8], token: &str) -> usize {
    token.as_ptr().addr() - source.as_ptr().addr()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_quotes_only_where_needed() {
        assert_eq!(posix("tasks.obi.json"), "tasks.obi.json");
        assert_eq!(posix("https://api.example.com"), "https://api.example.com");
        assert_eq!(posix("my docs/it's.json"), r"'my docs/it'\''s.json'");
        assert_eq!(posix(r"C:\docs\tasks.json"), r"'C:\docs\tasks.json'");
        assert_eq!(posix("@tasks.json"), "@tasks.json");
        assert_eq!(posix("a\nb"), r"$'a\012b'");
        assert_eq!(posix(""), "''");
    }

    /// PowerShell reads a backslash as itself, a leading `@` as a splat and a
    /// comma as a list, and its single quotes take typographic ones too.
    #[test]
    fn powershell_quotes_only_where_needed() {
        assert_eq!(powershell("tasks.obi.json"), "tasks.obi.json");
        assert_eq!(powershell(r"C:\docs\tasks.json"), r"C:\docs\tasks.json");
        assert_eq!(powershell(r"@C:\docs\v.json"), r"'@C:\docs\v.json'");
        assert_eq!(powershell("a@b"), "a@b");
        assert_eq!(
            powershell(r"C:\Users\RUNNER~1\t.json"),
            r"C:\Users\RUNNER~1\t.json"
        );
        assert_eq!(powershell("~/t.json"), "'~/t.json'");
        assert_eq!(powershell("a,b"), "'a,b'");
        assert_eq!(powershell("my docs/it's.json"), "'my docs/it''s.json'");
        assert_eq!(powershell("it\u{2019}s"), "'it\u{2019}\u{2019}s'");
        assert_eq!(powershell("$a b"), "'$a b'");
        assert_eq!(powershell("a\n$`\"b"), "\"a$([char]0x000a)`$```\"b\"");
        assert_eq!(powershell(""), "''");
    }

    #[test]
    fn control_characters_are_escaped() {
        assert_eq!(visible("/bindings/a\nb"), "/bindings/a\\u000ab");
        assert_eq!(visible("/plain/é"), "/plain/é");
    }

    #[cfg(not(windows))]
    #[test]
    fn a_name_escapes_its_escape_character() {
        assert_eq!(name("tasks.obi.json"), "tasks.obi.json");
        assert_eq!(name("bad\nnl.obi.json"), r"bad\u000anl.obi.json");
        assert_eq!(name(r"lit\u000anl.obi.json"), r"lit\\u000anl.obi.json");
        assert_eq!(
            name(r#"back\slash "q".obi.json"#),
            r#"back\\slash "q".obi.json"#
        );
    }

    /// A Windows path's separators stay as they are; its controls cannot be
    /// in a file name, and are escaped.
    #[cfg(windows)]
    #[test]
    fn a_windows_name_keeps_its_separators() {
        assert_eq!(name(r"C:\docs\tasks.obi.json"), r"C:\docs\tasks.obi.json");
        assert_eq!(name("bad\nnl.obi.json"), r"bad\u000anl.obi.json");
    }

    #[test]
    fn a_terminal_shows_a_text_laid_out_and_its_hidden_characters_escaped() {
        // Tabs and line ends lay a text out; a carriage return anywhere else
        // returns to the line's start, over what is there.
        assert_eq!(
            displayed("{\r\n\t\"a\": 1,\r\"b\": 2\r\r\n}\n\r"),
            (
                "{\r\n\t\"a\": 1,\\u000d\"b\": 2\\u000d\r\n}\n\\u000d".into(),
                3
            )
        );
        // The joiners stay; the rest are JSON escapes of the same string.
        let text =
            "\"\u{1b}\u{7f}\u{85}\u{200b}\u{200c}\u{200d}\u{202e}\u{e0001}\u{e007f}\u{1f1ec}\"";
        let (shown, escaped) = displayed(text);
        assert_eq!(escaped, 7);
        assert_eq!(
            shown,
            "\"\\u001b\\u007f\\u0085\\u200b\u{200c}\u{200d}\\u202e\\udb40\\udc01\\udb40\\udc7f\u{1f1ec}\""
        );
        // A text view escapes the same ones, the same way.
        assert_eq!(visible(&text[2..]), shown[7..]);
    }

    #[test]
    fn bidirectional_formatting_characters_are_escaped() {
        // Every Bidi_Control character, which could reorder a table row.
        for c in [
            '\u{061c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}',
            '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
        ] {
            assert_eq!(
                visible(&format!("a{c}b")),
                format!("a\\u{:04x}b", u32::from(c))
            );
        }
    }
}
