//! Text used in reports by both the CLI and its kind providers.
use std::{borrow::Cow, fmt::Write};

/// The help topic that gives ob's document admission limits.
pub const DOCUMENT_LIMIT_HINT: &str = "ob help documents gives the limits";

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

/// Display a URL as every message and hint ob prints gives it:
/// [uncredentialed], with control characters escaped.
pub fn public_url(url: &str) -> Cow<'_, str> {
    match uncredentialed(url) {
        Cow::Borrowed(url) => visible(url),
        Cow::Owned(url) => Cow::Owned(visible(&url).into_owned()),
    }
}

/// A URL in a command a hint gives: quoted for the shell, or the
/// placeholder `'<url>'` for one whose query or fragment messages hide, as
/// every hint that repeats a URL has it.
pub fn hint_url(url: &str) -> Cow<'_, str> {
    if public_url(url) == url {
        shell(url)
    } else {
        Cow::Borrowed("'<url>'")
    }
}

/// An argument quoted where it needs it, for the shell a person types ob's
/// suggestions into: a POSIX shell, and on Windows PowerShell, the shell
/// it opens and one `ob completion` serves.
pub fn shell(argument: &str) -> Cow<'_, str> {
    if cfg!(windows) {
        powershell(argument)
    } else {
        posix(argument)
    }
}

/// An argument quoted for a POSIX shell where it needs it.
pub fn posix(argument: &str) -> Cow<'_, str> {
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
pub fn powershell(argument: &str) -> Cow<'_, str> {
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

/// Text from a document, with control characters escaped so one finding stays
/// one line and nothing reaches the terminal raw.
pub fn visible(text: &str) -> Cow<'_, str> {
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

/// A count with its thousands grouped: 1,000,000.
pub fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

pub fn is_url(argument: &str) -> bool {
    let lower = argument.get(..8).unwrap_or(argument).to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// A public label for a member name containing URL userinfo.
pub fn member_without_userinfo(name: &str) -> Option<String> {
    if !name.contains('@') {
        return None;
    }
    let name = name.trim();
    let relative = name.starts_with("//");
    let url = if relative {
        url::Url::parse(&format!("https:{name}"))
    } else {
        url::Url::parse(name)
    };
    if let Ok(url) = url
        && (!url.username().is_empty() || url.password().is_some())
    {
        let origin = url.origin();
        return Some(if relative {
            format!(
                "//{}",
                &url[url::Position::BeforeHost..url::Position::AfterPort]
            )
        } else if origin.is_tuple() {
            origin.ascii_serialization()
        } else {
            format!(
                "{}://{}",
                url.scheme(),
                &url[url::Position::BeforeHost..url::Position::AfterPort]
            )
        });
    }
    // A name can contain a URL with userinfo even when it is not itself a URL.
    let authority_has_userinfo = |rest: &str| {
        rest.split(['/', '?', '#'])
            .next()
            .is_some_and(|authority| authority.contains('@'))
    };
    (name.strip_prefix("//").is_some_and(authority_has_userinfo)
        || name
            .match_indices("://")
            .any(|(at, separator)| authority_has_userinfo(&name[at + separator.len()..])))
    .then(|| "<URL>".into())
}
