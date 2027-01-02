//! URI Templates, as far as the examples of RFC 6570 show what they mean. What the examples leave
//! open is refused. Pure.
use crate::{
    data::{BadData, is_uri_text, text},
    request::Unplaced,
};
use openbindings::{JsonKind, JsonLimits, JsonRef};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

/// How an operator writes what its variables hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Style {
    /// What stands before the first item, and between two.
    first: &'static str,
    between: &'static str,
    /// Whether an item has the name of its variable, and what follows the name of an empty text.
    named: bool,
    empty: &'static str,
    /// Whether characters that have a meaning in a URI stay as they are.
    reserved: bool,
}

/// The style of an expression, and its variables without the operator. There is no style for an
/// operator that the grammar keeps for later.
fn operator(expression: &str) -> (Option<Style>, &str) {
    let plain = Style { first: "", between: ",", named: false, empty: "", reserved: false };
    let style = match expression.as_bytes().first() {
        Some(b'+') => Style { reserved: true, ..plain },
        Some(b'#') => Style { first: "#", reserved: true, ..plain },
        Some(b'.') => Style { first: ".", between: ".", ..plain },
        Some(b'/') => Style { first: "/", between: "/", ..plain },
        Some(b';') => Style { first: ";", between: ";", named: true, ..plain },
        Some(b'?') => Style { first: "?", between: "&", named: true, empty: "=", ..plain },
        Some(b'&') => Style { first: "&", between: "&", named: true, empty: "=", ..plain },
        Some(b'=' | b',' | b'!' | b'@' | b'|') => return (None, &expression[1..]),
        _ => return (Some(plain), expression),
    };
    (Some(style), &expression[1..])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cut {
    Whole,
    /// `:n`: so many characters.
    First(usize),
    /// `*`: each member is an item.
    Exploded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Variable {
    name: String,
    cut: Cut,
}

/// `None` for what no variable can be.
fn variable(written: &str) -> Option<Variable> {
    let (name, cut) = if let Some(name) = written.strip_suffix('*') {
        (name, Cut::Exploded)
    } else if let Some((name, length)) = written.split_once(':') {
        let is_length = (1..=4).contains(&length.len())
            && !length.starts_with('0')
            && length.bytes().all(|byte| byte.is_ascii_digit());
        (name, Cut::First(length.parse().ok().filter(|_| is_length)?))
    } else {
        (written, Cut::Whole)
    };
    let is_part = |part: &str| {
        !part.is_empty()
            && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_%".contains(&byte))
            && is_uri_text(part, b"")
    };
    name.split('.').all(is_part).then(|| Variable { name: name.to_owned(), cut })
}

/// What a defined variable holds.
#[derive(PartialEq, Eq)]
pub(crate) enum Value {
    Text(String),
    List(Vec<String>),
    Pairs(Vec<(String, String)>),
}

/// MCP-032 uses exact integer digits. The safe integer rule for
/// Mcp-Param fields does not apply to URI template variables.
fn written(given: JsonRef<'_>, remaining: &mut usize) -> Result<String, Unplaced> {
    if let Some(number) = given.as_number() {
        if !number.is_integer() {
            return Err(Unplaced::Value);
        }
        // A short exponent can name a very long numeral. Bound the total
        // digits held for this expansion, even inside lists or objects.
        let digits = number.canonical_text(*remaining).ok_or(Unplaced::Beyond)?;
        *remaining -= digits.len();
        Ok(digits.into_owned())
    } else {
        text(given).ok_or(Unplaced::Value)
    }
}

/// Undefined for null, or collections with no defined values (RFC 6570 §2.3).
fn value(given: JsonRef<'_>, remaining: &mut usize) -> Result<Option<Value>, Unplaced> {
    let is_defined = |given: JsonRef<'_>| given.kind() != JsonKind::Null;
    if !is_defined(given) {
        return Ok(None);
    }
    if let Some(items) = given.elements() {
        let items = items.filter(|item| is_defined(*item)).map(|item| written(item, remaining));
        let items = items.collect::<Result<Vec<_>, _>>()?;
        return Ok((!items.is_empty()).then_some(Value::List(items)));
    }
    let Some(members) = given.members() else {
        return written(given, remaining).map(Value::Text).map(Some);
    };
    let (mut names, mut pairs) = (BTreeSet::new(), Vec::new());
    for member in members {
        let name = text(member.name).ok_or(Unplaced::Value)?;
        if !names.insert(name.clone()) {
            return Err(Unplaced::Value);
        }
        if is_defined(member.value) {
            pairs.push((name, written(member.value, remaining)?));
        }
    }
    Ok((!pairs.is_empty()).then_some(Value::Pairs(pairs)))
}

impl Style {
    /// Text of a value as it stands in a URI. An escape that it holds already is refused where
    /// reserved characters stay: no example says whether it stays too.
    fn encoded(self, text: &str) -> Result<String, Unplaced> {
        let bytes = text.as_bytes();
        let is_digit = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_hexdigit);
        let mut written = String::with_capacity(bytes.len());
        for (at, byte) in bytes.iter().enumerate() {
            if self.reserved && *byte == b'%' && is_digit(at + 1) && is_digit(at + 2) {
                return Err(Unplaced::Beyond);
            }
            let stays = byte.is_ascii_alphanumeric()
                || b"-._~".contains(byte)
                || (self.reserved && b":/?#[]@!$&'()*+,;=".contains(byte));
            if stays {
                written.push(char::from(*byte));
            } else {
                // Writing to a string does not fail.
                let _ = write!(written, "%{byte:02X}");
            }
        }
        Ok(written)
    }

    fn pair(self, name: &str, text: &str) -> String {
        if self.named && text.is_empty() {
            format!("{name}{}", self.empty)
        } else {
            format!("{name}={text}")
        }
    }

    /// Hand each item of this variable to `put`, one after the other.
    fn items(
        self,
        variable: &Variable,
        value: &Value,
        mut put: impl FnMut(&str) -> Result<(), Unplaced>,
    ) -> Result<(), Unplaced> {
        let named = |text: String| {
            if self.named { self.pair(&variable.name, &text) } else { text }
        };
        let joined = match (value, variable.cut) {
            (Value::Text(text), Cut::First(most)) => {
                // A length could cut an escape in half, so the whole value is judged first.
                self.encoded(text)?;
                let end = text.char_indices().nth(most).map_or(text.len(), |(end, _)| end);
                self.encoded(&text[..end])?
            }
            (Value::Text(text), _) => self.encoded(text)?,
            // No example has a list or pairs with a length.
            (_, Cut::First(_)) => return Err(Unplaced::Beyond),
            (Value::List(items), Cut::Exploded) => {
                return items.iter().try_for_each(|item| put(&named(self.encoded(item)?)));
            }
            (Value::Pairs(pairs), Cut::Exploded) => {
                return pairs.iter().try_for_each(|(name, text)| {
                    put(&self.pair(&self.encoded(name)?, &self.encoded(text)?))
                });
            }
            (Value::List(items), Cut::Whole) => {
                let items: Result<Vec<_>, _> =
                    items.iter().map(|item| self.encoded(item)).collect();
                items?.join(",")
            }
            (Value::Pairs(pairs), Cut::Whole) => {
                let texts = pairs.iter().flat_map(|(name, text)| [name, text]);
                let texts: Result<Vec<_>, _> = texts.map(|text| self.encoded(text)).collect();
                texts?.join(",")
            }
        };
        put(&named(joined))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Part {
    /// Goes out as the author wrote it.
    Text(String),
    Expression(Style, Vec<Variable>),
}

/// A template that this implementation can expand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Template(Vec<Part>);

impl Template {
    /// # Errors
    /// `Binding` for what is no URI Template, and `Unsupported` for one that cannot be expanded
    /// here.
    pub(crate) fn read(template: &str) -> Result<Self, BadData> {
        // What is not ASCII may stand in the fixed part, but no example says how it goes out.
        let is_fixed = |text: &str| {
            is_uri_text(&text.replace(|character: char| !character.is_ascii(), "x"), b":/?#[]@")
        };
        let (mut parts, mut rest) = (Vec::new(), template);
        let mut is_known = true;
        while let Some((before, after)) = rest.split_once('{') {
            let (expression, after) = after.split_once('}').ok_or(BadData::Binding)?;
            let (style, variables) = operator(expression);
            let variables: Option<Vec<_>> = variables.split(',').map(variable).collect();
            let variables = variables.filter(|_| is_fixed(before)).ok_or(BadData::Binding)?;
            is_known &= before.is_ascii() && style.is_some();
            parts.push(Part::Text(before.to_owned()));
            parts.extend(style.map(|style| Part::Expression(style, variables)));
            rest = after;
        }
        if !is_fixed(rest) {
            return Err(BadData::Binding);
        }
        parts.push(Part::Text(rest.to_owned()));
        if is_known && rest.is_ascii() { Ok(Self(parts)) } else { Err(BadData::Unsupported) }
    }

    // Compare RFC 6570 values after MCP-032 converts integers to text,
    // before any prefix, escaping, joining or expansion.
    pub(crate) fn setting(
        &self,
        name: &str,
        given: JsonRef<'_>,
        remaining: &mut usize,
    ) -> Result<Option<Value>, Unplaced> {
        if !self.0.iter().any(
            |part| matches!(part, Part::Expression(_, vars) if vars.iter().any(|v| v.name == name)),
        ) {
            return Err(Unplaced::Value);
        }
        value(given, remaining)
    }

    /// The address that it stands for. Without a value no variable is supplied.
    pub(crate) fn expand(&self, given: Option<JsonRef<'_>>) -> Result<String, Unplaced> {
        let variables = self.0.iter().filter_map(|part| match part {
            Part::Expression(_, variables) => Some(variables),
            Part::Text(_) => None,
        });
        let names: BTreeSet<&str> = variables.flatten().map(|variable| &*variable.name).collect();
        let mut values = BTreeMap::new();
        let mut remaining = JsonLimits::default().max_bytes;
        let members = given.map(|given| given.members().ok_or(Unplaced::Value)).transpose()?;
        for member in members.into_iter().flatten() {
            // A member that no variable takes would be lost without a word.
            let name = text(member.name).filter(|name| names.contains(&**name));
            let held = value(member.value, &mut remaining)?;
            if values.insert(name.ok_or(Unplaced::Value)?, held).is_some() {
                return Err(Unplaced::Value);
            }
        }
        // A template may name a long value many times.
        self.render(values, JsonLimits::default().max_bytes)
    }

    fn render(&self, values: BTreeMap<String, Option<Value>>, most: usize) -> Result<String, Unplaced> {
        let mut address = String::new();
        for part in &self.0 {
            let (style, variables) = match part {
                Part::Text(text) => {
                    if text.len() > most.saturating_sub(address.len()) {
                        return Err(Unplaced::Beyond);
                    }
                    address.push_str(text);
                    continue;
                }
                Part::Expression(style, variables) => (style, variables),
            };
            let mut before = style.first;
            for variable in variables {
                let Some(Some(value)) = values.get(&variable.name) else {
                    continue;
                };
                style.items(variable, value, |item| {
                    address.push_str(before);
                    address.push_str(item);
                    before = style.between;
                    if address.len() > most { Err(Unplaced::Beyond) } else { Ok(()) }
                })?;
            }
        }
        Ok(address)
    }
}

#[cfg(test)]
mod exact_template_tests {
    use super::{Template, Unplaced};
    use openbindings::JsonValue;

    fn expand(value: &str) -> Result<String, Unplaced> {
        let template = Template::read("/find{?x*}").unwrap();
        template.expand(Some(JsonValue::parse(value).unwrap().view()))
    }

    #[test]
    fn fixed_suffix_is_part_of_the_address_limit() {
        let template = Template::read("{x}/tail").unwrap();
        let values = || std::collections::BTreeMap::from([("x".to_owned(), Some(super::Value::Text("abc".into())))]);
        assert_eq!(template.render(values(), 8).unwrap(), "abc/tail");
        assert_eq!(template.render(values(), 7), Err(Unplaced::Beyond));
    }

    #[test]
    fn precise_integer_in_every_template_position() {
        for (object, expected) in [
            (r#"{"x":9007199254740993}"#, "/find?x=9007199254740993"),
            (r#"{"x":-1.234567890123456789012345e24}"#, "/find?x=-1234567890123456789012345"),
            (r#"{"x":[3.0,9007199254740993,-0]}"#, "/find?x=3&x=9007199254740993&x=0"),
            (r#"{"x":{"key":9007199254740993}}"#, "/find?key=9007199254740993"),
        ] {
            assert_eq!(expand(object).as_deref(), Ok(expected));
        }
    }

    #[test]
    fn fractional_and_oversized_are_distinct() {
        assert_eq!(expand(r#"{"x":9007199254740993.01}"#), Err(Unplaced::Value));
        assert_eq!(expand(r#"{"x":1e1000000000}"#), Err(Unplaced::Beyond));
    }
}
