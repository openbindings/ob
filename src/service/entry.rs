//! The digest that names a source entry in the context store: SHA-256 over
//! the entry's kind and its data. The data is digested as the JSON value it
//! is, as ob compares two spellings of one entry (the SDK's exact value
//! equality): member order, string escapes and the spelling of a number
//! change nothing, and a number is its exact decimal value, never rounded
//! to binary64. Absent data stays distinct from null. Data whose objects
//! repeat a member name has no such value, so its exact text is digested
//! instead, and only that text matches it.
use openbindings::{JsonKind, JsonRef};
use sha2::{Digest, Sha256};

/// What every digest starts with, so a later form of it cannot collide
/// with this one.
const FORM: &[u8] = b"ob context entry 1\0";

/// The digest of the entry of kind `kind` and data `data`, in hexadecimal.
pub(super) fn digest(kind: &str, data: Option<JsonRef<'_>>) -> String {
    let mut hash = Sha256::new();
    hash.update(FORM);
    framed(&mut hash, kind.as_bytes());
    match data {
        None => hash.update([0]),
        Some(data) if data.to_owned().has_duplicate_names() => {
            hash.update([2]);
            framed(&mut hash, data.text().as_bytes());
        }
        Some(data) => {
            hash.update([1]);
            value(&mut hash, data);
        }
    }
    format!("{:x}", hash.finalize())
}

/// Digest the named parts of a binding proposal using the same exact JSON
/// encoding as context entries, under a separate versioned domain.
pub(crate) fn proposal_digest(
    parts: &std::collections::BTreeMap<String, openbindings::JsonValue>,
) -> String {
    let mut hash = Sha256::new();
    hash.update(b"ob kept binding proposal 1\0");
    for (name, part) in parts {
        framed(&mut hash, name.as_bytes());
        value(&mut hash, part.view());
    }
    format!("sha256:{:x}", hash.finalize())
}

/// Bytes after their length, so no two sequences of them run together.
fn framed(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_be_bytes());
    hash.update(bytes);
}

enum Token<'a> {
    Value(JsonRef<'a>),
    Bytes(Vec<u8>),
}

/// Each value in a form of its own, written without recursion, as ob fmt
/// --canonical writes one: an object's members ordered by their names'
/// forms, so their order in the text changes nothing.
fn value(hash: &mut Sha256, root: JsonRef<'_>) {
    let mut stack = vec![Token::Value(root)];
    while let Some(token) = stack.pop() {
        let v = match token {
            Token::Bytes(bytes) => {
                hash.update(bytes);
                continue;
            }
            Token::Value(v) => v,
        };
        match v.kind() {
            JsonKind::Null => hash.update(b"n"),
            JsonKind::Boolean if v.as_bool() == Some(true) => hash.update(b"t"),
            JsonKind::Boolean => hash.update(b"f"),
            JsonKind::Number => {
                hash.update(b"#");
                framed(hash, number(&v.text()).as_bytes());
            }
            JsonKind::String => hash.update(string(v)),
            JsonKind::Array => {
                let items: Vec<_> = v.elements().into_iter().flatten().collect();
                hash.update(b"[");
                hash.update((items.len() as u64).to_be_bytes());
                stack.extend(items.into_iter().rev().map(Token::Value));
            }
            JsonKind::Object => {
                let mut members: Vec<_> = (v.members().into_iter().flatten())
                    .map(|m| (string(m.name), m.value))
                    .collect();
                members.sort_unstable_by(|a, b| a.0.cmp(&b.0));
                hash.update(b"{");
                hash.update((members.len() as u64).to_be_bytes());
                for (name, value) in members.into_iter().rev() {
                    stack.push(Token::Value(value));
                    stack.push(Token::Bytes(name));
                }
            }
        }
    }
}

/// A string by what it decodes to: its UTF-8 text, or, for one holding an
/// unpaired surrogate, which no UTF-8 text holds, its UTF-16 code units.
fn string(v: JsonRef<'_>) -> Vec<u8> {
    let mut form = Vec::new();
    match v.as_str() {
        Some(text) => {
            form.push(b's');
            form.extend((text.len() as u64).to_be_bytes());
            form.extend(text.as_bytes());
        }
        None => {
            let units = v.utf16_units().unwrap_or_default();
            form.push(b'u');
            form.extend((units.len() as u64).to_be_bytes());
            form.extend(units.iter().flat_map(|unit| unit.to_be_bytes()));
        }
    }
    form
}

/// A JSON number token's exact decimal value in one spelling: `0`, or the
/// sign, the significant digits without leading or trailing zeros, `e` and
/// the power of ten they are scaled by. `1`, `1.0`, `10e-1` and `0.1E1`
/// are all `1e0`; `-0` is `0`.
fn number(token: &str) -> String {
    let (negative, rest) = match token.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, token),
    };
    let (mantissa, written) = match rest.split_once(['e', 'E']) {
        Some((mantissa, written)) => (mantissa, written),
        None => (rest, "0"),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{whole}{fraction}");
    let significant = digits.trim_start_matches('0');
    let kept = significant.trim_end_matches('0');
    if kept.is_empty() {
        return "0".to_owned();
    }
    // Moving the point past the fraction lowers the power by its length;
    // dropping trailing zeros raises it by theirs.
    let shift = (significant.len() - kept.len()) as i128 - fraction.len() as i128;
    let sign = if negative { "-" } else { "" };
    format!("{sign}{kept}e{}", power(written, shift))
}

/// The power `written` (an exponent as a JSON number writes it, of any
/// length) plus `shift`, which a token's own length bounds, in decimal.
fn power(written: &str, shift: i128) -> String {
    let (negative, digits) = match written.as_bytes().first() {
        Some(b'-') => (true, &written[1..]),
        Some(b'+') => (false, &written[1..]),
        _ => (false, written),
    };
    let digits = digits.trim_start_matches('0');
    // Thirty digits leave i128 room to shift by any token's length.
    if digits.len() <= 30 {
        let magnitude: i128 = digits.parse().unwrap_or(0);
        let value = if negative { -magnitude } else { magnitude };
        return (value + shift).to_string();
    }
    // At least 10^30, so far beyond any shift that the sign stays.
    let moved = shifted(digits, if negative { -shift } else { shift });
    format!("{}{moved}", if negative { "-" } else { "" })
}

/// The decimal magnitude `digits` plus `delta`, where `digits` exceeds the
/// size of `delta`, without leading zeros.
fn shifted(digits: &str, delta: i128) -> String {
    let mut places = digits.as_bytes().to_vec();
    let mut carry = delta;
    for place in places.iter_mut().rev() {
        if carry == 0 {
            break;
        }
        let sum = i128::from(*place - b'0') + carry;
        // A remainder by 10 is one digit.
        *place = b'0' + sum.rem_euclid(10) as u8;
        carry = sum.div_euclid(10);
    }
    let mut out = if carry > 0 {
        carry.to_string()
    } else {
        String::new()
    };
    out.push_str(std::str::from_utf8(&places).unwrap_or_default());
    out.trim_start_matches('0').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbindings::JsonValue;

    /// Two data digest alike exactly when the SDK finds them the same value,
    /// as ob matched an entry before it kept a digest of it, so keying by
    /// the digest stays exact.
    #[test]
    fn data_digest_alike_exactly_when_they_are_the_same_value() {
        let spellings = [
            "1",
            "1.0",
            "10e-1",
            "0.1E1",
            "100e-2",
            "1.0000000000000000001",
            "2",
            "0",
            "-0",
            "0.000e7",
            "-1",
            "-1.0",
            "9007199254740992",
            "9007199254740993",
            "9007199254740992.0",
            "12345678901234567890",
            "1.2345678901234567890e19",
            "1e400",
            "10e399",
            "1e-400",
            "1e30000000000000000000000000000001",
            "10e30000000000000000000000000000000",
            "0.1e+30000000000000000000000000000002",
            "-1e-30000000000000000000000000000001",
            "-0.1e-30000000000000000000000000000000",
            "99999999999999999999999999999999e99999999999999999999999999999999",
            "9.9999999999999999999999999999999e100000000000000000000000000000030",
            r#""A""#,
            r#""A""#,
            r#""\ud800""#,
            r#""\uD800""#,
            r#""𐀀""#,
            r#""𐀀""#,
            r#""é""#,
            r#""é""#,
            r#""1""#,
            "null",
            "true",
            "false",
            "[]",
            "{}",
            "[1,2]",
            "[2,1]",
            "[1.0,2e0]",
            r#"{"a":1,"b":[true]}"#,
            r#"{"b":[true],"a":1.0}"#,
            r#"{"a":1}"#,
            r#"{"a":1}"#,
            r#"{"a":{"b":null}}"#,
            r#"{"a":{"b":false}}"#,
        ];
        let values: Vec<_> = spellings
            .iter()
            .map(|s| JsonValue::parse(*s).unwrap())
            .collect();
        for (a, x) in spellings.iter().zip(&values) {
            for (b, y) in spellings.iter().zip(&values) {
                assert_eq!(
                    digest("k", Some(x.view())) == digest("k", Some(y.view())),
                    x.semantic_eq(y) == Some(true),
                    "{a} and {b}"
                );
            }
        }
    }

    /// The kind is part of the entry, and absent data is not null; data
    /// that repeats a member name matches only its own exact text.
    #[test]
    fn the_kind_absent_data_and_repeated_names_are_kept_apart() {
        let value = |text: &str| JsonValue::parse(text).unwrap();
        let null = value("null");
        assert_ne!(digest("k", None), digest("k", Some(null.view())));
        assert_ne!(digest("k", None), digest("l", None));
        assert_ne!(
            digest("k", Some(null.view())),
            digest("l", Some(null.view()))
        );
        let repeated = value(r#"{"a":1,"a":1}"#);
        assert_eq!(
            digest("k", Some(repeated.view())),
            digest("k", Some(value(r#"{"a":1,"a":1}"#).view()))
        );
        assert_ne!(
            digest("k", Some(repeated.view())),
            digest("k", Some(value(r#"{"a":1, "a":1}"#).view()))
        );
        assert_ne!(
            digest("k", Some(repeated.view())),
            digest("k", Some(value(r#"{"a":1}"#).view()))
        );
    }

    #[test]
    fn a_number_is_spelled_by_its_exact_value() {
        for (token, form) in [
            ("1", "1e0"),
            ("10e-1", "1e0"),
            ("-0.0", "0"),
            ("120", "12e1"),
            ("0.0012", "12e-4"),
            ("-1.50E+2", "-15e1"),
            (
                "1e99999999999999999999999999999999",
                "1e99999999999999999999999999999999",
            ),
            (
                "10e99999999999999999999999999999999",
                "1e100000000000000000000000000000000",
            ),
            (
                "0.01e-100000000000000000000000000000000",
                "1e-100000000000000000000000000000002",
            ),
        ] {
            assert_eq!(number(token), form, "{token}");
        }
    }
}
