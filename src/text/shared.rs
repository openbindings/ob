//! Text used in reports by both the CLI and its kind providers.
use std::{borrow::Cow, fmt::Write};

/// A URL without the parts that can hold a secret, as the fetcher gives a
/// URL it refuses: its userinfo (`user:password@`), its query and its
/// fragment, unescaped, for a report's exact string.
pub fn uncredentialed(url: &str) -> Cow<'_, str> {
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

/// A JSON string token: the form ob also uses to quote a name or value from a
/// document in a message, so control characters never reach the terminal raw.
pub fn quoted(value: &str) -> String {
    let mut text = String::with_capacity(value.len() + 2);
    text.push('"');
    for c in value.chars() {
        match c {
            '"' => text.push_str("\\\""),
            '\\' => text.push_str("\\\\"),
            '\n' => text.push_str("\\n"),
            '\r' => text.push_str("\\r"),
            '\t' => text.push_str("\\t"),
            c if needs_escape(c) => escape(&mut text, c),
            c => text.push(c),
        }
    }
    text.push('"');
    text
}

/// `c` as a JSON string escapes it: `\u202e`, or two surrogates.
pub fn escape(out: &mut String, c: char) {
    for unit in c.encode_utf16(&mut [0; 2]) {
        let _ = write!(out, "\\u{unit:04x}");
    }
}

/// Unicode Bidi_Control, line/paragraph separators, C0/C1 controls, tag
/// characters and the zero width space. The joiners (U+200C, U+200D) are
/// text, which Persian, Hindi and emoji use (choice 77).
pub fn needs_escape(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200b}' | '\u{200e}'..='\u{200f}' |
        '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' |
        '\u{e0000}'..='\u{e007f}')
}
