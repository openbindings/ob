//! Reading a few members of a JSON text without changing the rest of it.
use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;
use std::{collections::BTreeMap, fmt};

/// An object repeats a member name, or a name or string cannot be read. Two readers could see different values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ambiguous;

/// The members of one object, each value as its exact text.
pub(crate) struct Object<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for Object<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Members;
        impl<'de> Visitor<'de> for Members {
            type Value = Object<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut members: Vec<(String, &'de RawValue)> = Vec::new();
                let mut names = std::collections::BTreeSet::new();
                while let Some((name, value)) = map.next_entry::<String, &'de RawValue>()? {
                    if !names.insert(name.clone()) {
                        return Err(A::Error::custom("a repeated member name"));
                    }
                    members.push((name, value));
                }
                Ok(Object(members))
            }
        }
        deserializer.deserialize_map(Members)
    }
}

impl<'a> Object<'a> {
    pub(crate) fn get(&self, name: &str) -> Option<&'a str> {
        self.0.iter().find(|(member, _)| member == name).map(|(_, value)| value.get())
    }
    pub(crate) fn members(&self) -> impl Iterator<Item = (&str, &'a str)> {
        self.0.iter().map(|(name, value)| (name.as_str(), value.get()))
    }
}

struct Items<'a>(Vec<&'a RawValue>);
impl<'de> Deserialize<'de> for Items<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Elements;
        impl<'de> Visitor<'de> for Elements {
            type Value = Items<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an array")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element::<&'de RawValue>()? {
                    items.push(item);
                }
                Ok(Items(items))
            }
        }
        deserializer.deserialize_seq(Elements)
    }
}

pub(crate) fn is_json(text: &str) -> bool {
    serde_json::from_str::<&RawValue>(text).is_ok()
}

/// The object that this JSON text is. `None` when it is another kind of value.
pub(crate) fn object(text: &str) -> Result<Option<Object<'_>>, Ambiguous> {
    if !text.trim_start().starts_with('{') {
        return Ok(None);
    }
    serde_json::from_str(text).map(Some).map_err(|_| Ambiguous)
}

/// Whether two JSON texts say the same. The order of members does not matter, nor how a string or an integer is written. Any other number has
/// to be written alike, because rounding could make two of them equal. An object that repeats a name equals nothing. **Both can come from a
/// stranger**, so the work stays bounded: below [`DEPTH`] levels the two have to be written alike.
pub(crate) fn same(one: &str, other: &str) -> bool {
    same_within(DEPTH, one, other)
}

const DEPTH: usize = 64;

fn same_within(depth: usize, one: &str, other: &str) -> bool {
    let (one, other) = (one.trim(), other.trim());
    let Some(depth) = depth.checked_sub(1) else { return one == other };
    if one.starts_with('{') || other.starts_with('{') {
        let (Ok(Some(one)), Ok(Some(other))) = (object(one), object(other)) else { return false };
        // `get` looks at every member, which takes too long for a hundred thousand of them.
        let others: BTreeMap<&str, &str> = other.members().collect();
        return one.0.len() == others.len()
            && one
                .members()
                .all(|(name, value)| others.get(name).is_some_and(|other| same_within(depth, value, other)));
    }
    if let (Some(one), Some(other)) = (elements(one), elements(other)) {
        return one.len() == other.len() && one.iter().zip(other).all(|(one, other)| same_within(depth, one, other));
    }
    if let (Some(one), Some(other)) = (string(one), string(other)) {
        return one == other;
    }
    one == other || integer(one).is_some_and(|one| Some(one) == integer(other))
}

/// One way to write a value: two texts that [`same`] calls equal give the same text here, and any other two do not. What it cannot read, such as
/// an object that repeats a name, stays as it is, and so does what is nested more deeply than [`DEPTH`].
#[cfg(feature = "rounds")]
pub(crate) fn canonical(text: &str) -> String {
    canonical_within(DEPTH, text)
}

#[cfg(feature = "rounds")]
fn canonical_within(depth: usize, text: &str) -> String {
    let text = text.trim();
    let Some(depth) = depth.checked_sub(1) else { return text.to_owned() };
    if let Ok(Some(object)) = object(text) {
        let mut members: Vec<(&str, &str)> = object.members().collect();
        members.sort_unstable();
        let write = |(name, value): (&str, &str)| format!("{}:{}", quote(name), canonical_within(depth, value));
        return format!("{{{}}}", members.into_iter().map(write).collect::<Vec<_>>().join(","));
    }
    if let Some(items) = elements(text) {
        let items: Vec<String> = items.into_iter().map(|item| canonical_within(depth, item)).collect();
        return format!("[{}]", items.join(","));
    }
    if let Some(string) = string(text) {
        return quote(&string);
    }
    integer(text).map_or_else(|| text.to_owned(), |number| number.to_string())
}

pub(crate) fn elements(text: &str) -> Option<Vec<&str>> {
    let items: Items<'_> = serde_json::from_str(text).ok()?;
    Some(items.0.into_iter().map(RawValue::get).collect())
}

/// The value at a path of member names, or `None` when there is none.
pub(crate) fn at<'a>(text: &'a str, path: &[&str]) -> Result<Option<&'a str>, Ambiguous> {
    let mut current = text;
    for name in path {
        let Some(object) = object(current)? else { return Ok(None) };
        let Some(next) = object.get(name) else { return Ok(None) };
        current = next;
    }
    Ok(Some(current))
}

pub(crate) fn string(text: &str) -> Option<String> {
    if !text.trim_start().starts_with('"') {
        return None;
    }
    serde_json::from_str(text).ok()
}

pub(crate) fn quote(text: &str) -> String {
    serde_json::to_string(text).expect("a string is always JSON")
}

/// The integer that a JSON number equals, however it is written: `42`, `42.0` and `4.2e1` are one. No rounding.
pub(crate) fn integer(text: &str) -> Option<i128> {
    let (negative, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (mantissa, exponent) = match rest.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i32>().ok()?),
        None => (rest, 0),
    };
    let (whole, fraction) = match mantissa.split_once('.') {
        Some((_, "")) => return None,
        Some(parts) => parts,
        None => (mantissa, ""),
    };
    let digits_only = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if whole.is_empty() || !digits_only(whole) || !digits_only(fraction) || (whole.len() > 1 && whole.starts_with('0'))
    {
        return None;
    }
    let mut digits = format!("{whole}{fraction}");
    if digits.bytes().all(|byte| byte == b'0') {
        return Some(0);
    }
    // How many places the point stands left of the end of `digits`.
    let places = i64::try_from(fraction.len()).ok()? - i64::from(exponent);
    if places > 0 {
        let places = usize::try_from(places).ok()?;
        let keep = digits.len().checked_sub(places)?;
        if digits[keep..].bytes().any(|byte| byte != b'0') {
            return None;
        }
        digits.truncate(keep);
    } else {
        let zeros = usize::try_from(-places).ok()?;
        if zeros > 40 {
            return None;
        }
        digits.push_str(&"0".repeat(zeros));
    }
    let value: i128 = digits.parse().ok()?;
    Some(if negative { -value } else { value })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_are_judged_by_value() {
        for (text, value) in [
            ("42", Some(42)),
            ("42.0", Some(42)),
            ("4.2e1", Some(42)),
            ("420E-1", Some(42)),
            ("-0", Some(0)),
            ("0.000", Some(0)),
            ("9007199254740993", Some(9_007_199_254_740_993)),
            ("9007199254740991.4", None),
            ("42.5", None),
            ("1e99", None),
            ("042", None),
            ("42.", None),
            (".5", None),
            ("", None),
            ("+1", None),
        ] {
            assert_eq!(integer(text), value, "{text}");
        }
    }

    #[test]
    fn values_are_compared_and_not_texts() {
        for (one, other, expected) in [
            (r#"{"a":1,"b":[true,null]}"#, r#"{ "b" : [true, null], "\u0061":1.0 }"#, true),
            (r#"{"a":1}"#, r#"{"a":1,"b":2}"#, false),
            (r#"{"a":1,"a":1}"#, r#"{"a":1,"a":1}"#, false),
            (r#"[1,2]"#, "[2,1]", false),
            (r#""\u00e9""#, "\"é\"", true),
            ("9007199254740993", "9007199254740992", false),
            ("0.1", "0.10", false),
            ("0.1", "0.1", true),
            ("1", "\"1\"", false),
            ("null", "{}", false),
            ("[]", "{}", false),
            ("false", "null", false),
        ] {
            assert_eq!(same(one, other), expected, "{one} {other}");
            assert_eq!(same(other, one), expected, "{other} {one}");
            #[cfg(feature = "rounds")]
            if !one.contains(r#""a":1,"a":1"#) {
                assert_eq!(canonical(one) == canonical(other), expected, "{one} {other}");
            }
        }
        // A stranger sends these. The first pair would need more stack than there is, and the second more time.
        let deep = |inner: &str| format!("{}{inner}{}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(same(&deep("1"), &deep("1")));
        assert!(!same(&deep("1"), &deep("2")));
        #[cfg(feature = "rounds")]
        assert_ne!(canonical(&deep("1")), canonical(&deep("2")));
        let wide = |last: u32| {
            let members: Vec<String> = (0..200_000).map(|number| format!(r#""{number}":{last}"#)).collect();
            format!("{{{}}}", members.join(","))
        };
        assert!(same(&wide(1), &wide(1)));
        assert!(!same(&wide(1), &wide(2)));
    }

    #[test]
    fn members_keep_their_exact_text() {
        let text = r#"{ "a" : {"n": 9007199254740993 , "e":1.0e+2}, "b":null }"#;
        assert_eq!(at(text, &["a", "n"]), Ok(Some("9007199254740993")));
        assert_eq!(at(text, &["a", "e"]), Ok(Some("1.0e+2")));
        assert_eq!(at(text, &["b"]), Ok(Some("null")));
        assert_eq!(at(text, &["b", "x"]), Ok(None));
        assert_eq!(at(r#"{"a":1,"\u0061":2}"#, &["a"]), Err(Ambiguous));
    }
}
