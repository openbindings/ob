//! Header fields: lookup without regard to case, media types, and reading the value encoding of 2026-07-28. Writing it is
//! the MCP kind's.
use base64::{Engine, engine::general_purpose::STANDARD};
use std::fmt;

/// Names with values, in order. A name may repeat.
pub type Fields = Vec<(String, String)>;

/// Only the names, for whoever prints them.
pub struct Names<'a>(pub &'a Fields);
impl fmt::Debug for Names<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.0.iter().map(|(name, _)| name)).finish()
    }
}

pub const ACCEPT: &str = "Accept";
pub const CONTENT_TYPE: &str = "Content-Type";
pub const VERSION: &str = "MCP-Protocol-Version";
pub const SESSION: &str = "MCP-Session-Id";
pub const LAST_EVENT_ID: &str = "Last-Event-ID";
pub const METHOD: &str = "Mcp-Method";
pub const NAME: &str = "Mcp-Name";
pub const PARAMETER: &str = "Mcp-Param-";

pub const JSON: &str = "application/json";
pub const EVENTS: &str = "text/event-stream";

pub fn all<'a>(fields: &'a [(String, String)], name: &str) -> impl Iterator<Item = &'a str> {
    fields.iter().filter(move |(field, _)| field.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
}

/// The field occurs more than once, so two readers could take different values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Repeated;

/// The only value of a field, without blanks around it.
pub fn one<'a>(fields: &'a [(String, String)], name: &str) -> Result<Option<&'a str>, Repeated> {
    let mut values = all(fields, name);
    let first = values.next();
    match values.next() {
        Some(_) => Err(Repeated),
        None => Ok(first.map(|value| value.trim_matches([' ', '\t']))),
    }
}

/// A media type in lower case, without its parameters.
pub fn media_type(value: &str) -> String {
    value.split(';').next().unwrap_or_default().trim().to_ascii_lowercase()
}

/// Whether the `Accept` fields list a type. Wildcards count, `q=0` excludes. Without the field nothing is listed.
pub fn accepts(fields: &[(String, String)], wanted: &str) -> bool {
    let group = wanted.split('/').next().unwrap_or_default();
    all(fields, ACCEPT).flat_map(|value| value.split(',')).any(|range| {
        let name = media_type(range);
        let refused = range.split(';').skip(1).any(|parameter| {
            let parameter = parameter.trim().to_ascii_lowercase();
            parameter
                .strip_prefix("q=")
                .is_some_and(|q| q.starts_with('0') && q.bytes().all(|b| b == b'0' || b == b'.'))
        });
        !refused && (name == wanted || name == "*/*" || name == format!("{group}/*"))
    })
}

/// A field name: `1*tchar`.
pub fn is_token(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

/// Characters that 2026-07-28 allows in a mirrored value: 0x20 to 0x7E and tab.
pub fn is_plain(value: &str) -> bool {
    value.bytes().all(|byte| byte == b'\t' || (0x20..=0x7e).contains(&byte))
}

/// Characters that 2025-11-25 allows in a session id: 0x21 to 0x7E.
pub fn is_session_id(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
}

const PREFIX: &str = "=?base64?";
const SUFFIX: &str = "?=";

fn sentinel(value: &str) -> Option<&str> {
    value.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)
}

/// The value that a mirrored field stands for. `None` for characters or Base64 that are not allowed.
pub fn decode(field: &str) -> Option<String> {
    if !is_plain(field) {
        return None;
    }
    match sentinel(field) {
        Some(encoded) => String::from_utf8(STANDARD.decode(encoded).ok()?).ok(),
        None => Some(field.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The five examples of the specification (2026-07-28, Value Encoding).
    #[test]
    fn upstream_examples() {
        for (value, field) in [
            ("us-west1", "us-west1"),
            ("Hello, 世界", "=?base64?SGVsbG8sIOS4lueVjA==?="),
            (" padded ", "=?base64?IHBhZGRlZCA=?="),
            ("line1\nline2", "=?base64?bGluZTEKbGluZTI=?="),
            ("=?base64?literal?=", "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="),
        ] {
            assert_eq!(decode(field).as_deref(), Some(value));
        }
        assert_eq!(decode("=?base64?***?="), None);
        assert_eq!(decode("Zürich"), None);
        // The markers are case-sensitive, so this is a plain value.
        assert_eq!(decode("=?BASE64?eA==?=").as_deref(), Some("=?BASE64?eA==?="));
        // A tab may come plain or encoded.
        assert_eq!(decode("a\tb").as_deref(), Some("a\tb"));
        assert_eq!(decode("=?base64?YQli?=").as_deref(), Some("a\tb"));
        assert_eq!(decode("=?base64?=").as_deref(), Some("=?base64?="));
    }

    #[test]
    fn accept_lists() {
        let accept = |value: &str| vec![("accept".to_owned(), value.to_owned())];
        assert!(accepts(&accept("application/json, text/event-stream"), EVENTS));
        assert!(accepts(&accept("Text/Event-Stream;q=0.5"), EVENTS));
        assert!(accepts(&accept("*/*"), JSON));
        assert!(accepts(&accept("text/*"), EVENTS));
        assert!(!accepts(&accept("application/json"), EVENTS));
        assert!(!accepts(&accept("text/event-stream;q=0"), EVENTS));
        assert!(!accepts(&[], JSON));
        assert_eq!(one(&[("A".into(), "1".into()), ("a".into(), "1".into())], "a"), Err(Repeated));
        assert_eq!(media_type("Application/JSON; charset=utf-8"), JSON);
    }
}
