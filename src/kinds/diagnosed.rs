//! The diagnostics of the final response of a call that ended with its
//! kind's code for a status the binding does not map, or for a response
//! that could not become a value, as the OpenAPI kinds give them to their
//! host (OA31-134): the origin the response came from, its status, its
//! `Retry-After` field value and its content. They are ob's alone, for its
//! message about the call: never a frame or an output value. They repeat
//! what the responder chose to send, which can echo a credential the
//! request carried, so ob masks every credential the call's requests
//! carried, and every value they sent in a header, cookie or query
//! parameter, before it keeps them, and keeps no more than it shows (the
//! kinds' section 13).

use std::borrow::Cow;

/// The most bytes of a response's content ob shows: its host bound on
/// diagnostics content (OA31-112, OA31-134). A problem document fits; a
/// page of HTML is cut, and the message says so.
pub const CONTENT_SHOWN: usize = 1024;
/// The most bytes of a `Retry-After` field value ob shows. A valid one, an
/// HTTP date or a count of seconds, is far shorter.
pub const FIELD_SHOWN: usize = 64;
/// What stands in for a credential in what ob shows of a response.
pub const MASK: &str = "<masked>";
/// The fewest characters a value a request sent in a header, cookie or
/// query parameter has for ob to mask it: a key a description declares as
/// a parameter, such as Discourse's `Api-Key` header, is long, while a
/// shorter value, such as `page=1` or `order=desc`, would mask every place
/// the content holds the same characters and leave it unreadable. A
/// credential is masked at any length.
pub const SHORTEST_MASKED: usize = 8;

/// The diagnostics of the final response, as ob keeps them: masked and cut
/// when they were recorded, so no record holds more than ob shows, nor a
/// credential the call's requests carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnosed {
    /// The canonical origin of the request the final response answered:
    /// after a redirect to another origin, that origin.
    pub origin: String,
    /// The final status.
    pub status: u16,
    /// Why the kind could not use the response.
    pub reason: Option<Shown>,
    /// The `Retry-After` field value, as given, when the response has one.
    /// ob never waits on it: it does not retry.
    pub retry_after: Option<Shown>,
    /// The content, when the response has any ob was given.
    pub content: Option<Content>,
    /// The proxy whose response it is, by its host and port: a 407 that
    /// came through a proxy is the proxy's, not the origin's.
    pub proxy: Option<String>,
}

/// A response's content as ob keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    /// Text, masked and cut.
    Text(Shown),
    /// Content that is not UTF-8 text, which ob does not show: its length.
    Octets(usize),
}

/// What ob shows of a value a responder sent: masked, and cut at a bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// The text shown, each credential in it replaced by [MASK].
    pub text: String,
    /// How many bytes the whole value has.
    pub bytes: usize,
    /// How many of them `text` stands for: fewer than `bytes` when it was
    /// cut.
    pub shown: usize,
}

impl Shown {
    /// The first `bound` bytes of `value`, with every occurrence of each of
    /// `forms` that begins within them replaced by [MASK] whole, even where
    /// it runs past the bound; nothing else past the bound is kept, and no
    /// character is split. None when `value` is not UTF-8 text.
    pub fn of(value: &[u8], forms: &[Form], bound: usize) -> Option<Self> {
        let text = std::str::from_utf8(value).ok()?;
        Some(Self::masked(text, bound, |at| {
            match_length(forms, &text[at..])
        }))
    }

    /// `matched` returns how many bytes of an echo begin at each position.
    /// Merge overlapping matches before showing any of their bytes.
    pub(super) fn masked(
        text: &str,
        bound: usize,
        mut matched: impl FnMut(usize) -> usize,
    ) -> Self {
        let mut kept = String::new();
        let mut shown = 0;
        let mut covered = 0;
        for (at, c) in text.char_indices().take_while(|(at, _)| *at < bound) {
            let bytes = matched(at);
            if bytes != 0 {
                if at >= covered {
                    kept.push_str(MASK);
                }
                covered = covered.max(at + bytes);
                shown = covered;
            } else if at >= covered {
                if at + c.len_utf8() > bound {
                    break;
                }
                kept.push(c);
                shown = at + c.len_utf8();
            }
        }
        Self {
            text: kept,
            bytes: text.len(),
            shown,
        }
    }

    /// Whether ob cut it.
    pub fn cut(&self) -> bool {
        self.shown < self.bytes
    }

    /// The text on one line, as a message shows it: each run of white
    /// space holding a line break becomes one space, which is all a JSON
    /// document's layout is, and a cut is marked with `...`. The message
    /// that shows it escapes the control characters left, as it escapes
    /// any text a responder chose.
    pub fn line(&self) -> String {
        let mut line = String::with_capacity(self.text.len());
        let mut run = String::new();
        for c in self.text.chars() {
            if c.is_ascii_whitespace() {
                run.push(c);
                continue;
            }
            flush(&mut line, &mut run);
            line.push(c);
        }
        flush(&mut line, &mut run);
        if self.cut() {
            line.push_str("...");
        }
        line
    }
}

/// A run of white space, as [Shown::line] keeps it.
fn flush(line: &mut String, run: &mut String) {
    if run.contains(['\n', '\r']) {
        line.push(' ');
    } else {
        line.push_str(run);
    }
    run.clear();
}

/// The forms a response most often repeats a credential in: as it was
/// sent; inside a JSON string, escaped as JSON encoders escape it, with
/// and without `\/` and `\u` escapes for what is not ASCII;
/// URL-encoded as a server repeating a URL or form can show it; and in Base64 and Base64url
/// (RFC 4648), padded or not, as HTTP Basic carries a credential and as a
/// server that decodes one may echo it. Empty for an empty value.
pub fn forms(value: &str) -> Vec<Form> {
    use base64::{
        Engine,
        engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
    };
    if value.is_empty() {
        return Vec::new();
    }
    let mut forms = vec![value.to_owned()];
    for (solidus, ascii) in [(false, false), (true, false), (false, true), (true, true)] {
        forms.push(json_escaped(value, solidus, ascii));
    }
    for engine in [STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD] {
        forms.push(engine.encode(value));
    }
    forms.sort();
    forms.dedup();
    forms
        .into_iter()
        .map(Form::Literal)
        .chain([Form::Url(value.to_owned())])
        .collect()
}

/// `value` as a JSON string's contents: `"`, `\` and control characters
/// escaped, `/` too when `solidus`, and, when `ascii`, every character
/// outside ASCII as `\u` escapes of its UTF-16 units.
fn json_escaped(value: &str, solidus: bool, ascii: bool) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' if solidus => out.push_str("\\/"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if c < ' ' || (ascii && !c.is_ascii()) => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// One way a responder can echo a credential or another sent value.
pub enum Form {
    Literal(String),
    Url(String),
}

pub(super) fn match_length(forms: &[Form], text: &str) -> usize {
    forms
        .iter()
        .filter_map(|form| match form {
            Form::Literal(value) => text.starts_with(value).then_some(value.len()),
            Form::Url(value) => url_prefix(value, text),
        })
        .max()
        .unwrap_or(0)
}

/// Match one layer of URL or form encoding and keep the byte count in the
/// original text. Each percent escape can use either case, and a form can
/// write a space as `+`. Literal characters keep their case.
fn url_prefix(value: &str, text: &str) -> Option<usize> {
    let mut tail = text.as_bytes();
    for expected in value.bytes() {
        tail = match tail {
            [b'%', high, low, rest @ ..]
                if hex(*high)
                    .zip(hex(*low))
                    .is_some_and(|(high, low)| (high << 4 | low) == expected) =>
            {
                rest
            }
            [byte, rest @ ..] if *byte == expected || (*byte == b'+' && expected == b' ') => rest,
            _ => return None,
        };
    }
    Some(text.len() - tail.len())
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

/// The credential a header carries, beside the header's whole value: the
/// part after the scheme of an `Authorization` or `Proxy-Authorization`
/// value, such as a bearer token or the Base64 of a Basic pair.
pub fn credential_parts(value: &str) -> Vec<Cow<'_, str>> {
    let mut parts = vec![Cow::Borrowed(value)];
    if let Some((_, credential)) = value.split_once(' ') {
        let credential = credential.trim();
        if !credential.is_empty() {
            parts.push(Cow::Borrowed(credential));
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(values: &[&str]) -> Vec<Form> {
        values.iter().flat_map(|value| forms(value)).collect()
    }

    /// Every form of a credential a response repeats is masked: as sent,
    /// JSON-escaped in each way encoders escape it, percent-encoded as the
    /// client sent it in a query, and in Base64 and Base64url, with and
    /// without padding.
    #[test]
    fn a_credential_is_masked_in_each_form_a_response_repeats_it_in() {
        let secret = "a/b+c=\"é\"";
        let masked = all(&[secret]);
        for echoed in [
            r#"a/b+c="é""#,
            r#"a/b+c=\"é\""#,
            r#"a\/b+c=\"é\""#,
            r#"a/b+c=\"\u00e9\""#,
            r#"a\/b+c=\"\u00e9\""#,
            "a%2Fb%2Bc%3D%22%C3%A9%22",
            "%61%2fb%2Bc%3d%22%c3%A9%22",
            "YS9iK2M9IsOpIg==",
            "YS9iK2M9IsOpIg",
        ] {
            let content = format!(r#"{{"echo":"{echoed}","n":1}}"#);
            let shown = Shown::of(content.as_bytes(), &masked, CONTENT_SHOWN).unwrap();
            assert_eq!(shown.text, r#"{"echo":"<masked>","n":1}"#, "{echoed}");
            assert!(!shown.cut());
        }
        assert!(forms("").is_empty());
        let masked = all(&["hdr secret/Value9"]);
        for echoed in ["hdr%20secret%2fValue9", "hdr+secret%2FValue9"] {
            assert_eq!(Shown::of(echoed.as_bytes(), &masked, 4).unwrap().text, MASK);
        }
        let changed_case = "hdr+secret%2Fvalue9";
        assert_eq!(
            Shown::of(changed_case.as_bytes(), &masked, 30)
                .unwrap()
                .text,
            changed_case
        );
        // A credential whose Base64 and Base64url differ: + and / against
        // - and _.
        let masked = all(&["k3y+with/odd=chars&more?>"]);
        for echoed in [
            "azN5K3dpdGgvb2RkPWNoYXJzJm1vcmU/Pg==",
            "azN5K3dpdGgvb2RkPWNoYXJzJm1vcmU/Pg",
            "azN5K3dpdGgvb2RkPWNoYXJzJm1vcmU_Pg==",
            "azN5K3dpdGgvb2RkPWNoYXJzJm1vcmU_Pg",
        ] {
            let content = format!(r#"{{"echo":"{echoed}"}}"#);
            let shown = Shown::of(content.as_bytes(), &masked, CONTENT_SHOWN).unwrap();
            assert_eq!(shown.text, r#"{"echo":"<masked>"}"#, "{echoed}");
        }
    }

    /// A form inside a longer one never leaves the rest of the longer one
    /// shown, and a credential that begins within the bound is masked
    /// whole though it runs past it; one that begins past it is cut.
    #[test]
    fn masking_takes_the_longest_form_and_never_splits_one_at_the_bound() {
        let forms = all(&["tok", "token-123"]);
        let shown = Shown::of(b"token-123 tok", &forms, 100).unwrap();
        assert_eq!(shown.text, "<masked> <masked>");
        let shown = Shown::of(b"0123token-123 tail", &forms, 6).unwrap();
        assert_eq!((shown.text.as_str(), shown.shown), ("0123<masked>", 13));
        assert!(shown.cut());
        assert_eq!(shown.line(), "0123<masked>...");
        let shown = Shown::of(b"012345token-123", &forms, 6).unwrap();
        assert_eq!((shown.text.as_str(), shown.shown), ("012345", 6));
    }

    /// ob cuts at the bound without splitting a character, shows text on
    /// one line, a tab kept, and shows nothing of content that is not
    /// UTF-8.
    #[test]
    fn content_is_cut_on_a_character_and_shown_on_one_line() {
        let shown = Shown::of("abé".as_bytes(), &[], 3).unwrap();
        assert_eq!(
            (shown.text.as_str(), shown.shown, shown.bytes),
            ("ab", 2, 4)
        );
        let layout = "{\n  \"title\": \"Not\tFound\",\r\n  \"n\": 1\n}";
        let shown = Shown::of(layout.as_bytes(), &[], CONTENT_SHOWN).unwrap();
        assert_eq!(shown.line(), "{ \"title\": \"Not\tFound\", \"n\": 1 }");
        assert_eq!(Shown::of(&[0xff, 0x00], &[], CONTENT_SHOWN), None);
    }

    #[test]
    fn a_credential_is_found_after_the_scheme_of_an_authorization_value() {
        assert_eq!(
            credential_parts("Bearer abc.def"),
            [Cow::Borrowed("Bearer abc.def"), Cow::Borrowed("abc.def")]
        );
        assert_eq!(credential_parts("k-1"), [Cow::Borrowed("k-1")]);
    }
}
