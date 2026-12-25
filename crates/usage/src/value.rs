//! JSON values as the rules see them.
use openbindings::{JsonKind, JsonRef, JsonValue};
use std::collections::HashSet;

/// What a value is, in the words of a message, which never shows the value itself.
pub fn kind(value: JsonRef<'_>) -> &'static str {
    match value.kind() {
        JsonKind::Null => "null",
        JsonKind::Boolean => "true or false",
        JsonKind::Number => "a number",
        JsonKind::String => "text",
        JsonKind::Array => "a list",
        JsonKind::Object => "an object",
    }
}

/// How many characters of an expression a message shows.
const SHOWN: usize = 120;

/// Why `member`, an expression over `value`, gave nothing. It shows the
/// expression, which the document holds, and of the value only what it is.
pub fn failed(
    member: &str,
    expression: &str,
    value: Option<&JsonValue>,
    why: &openbindings_jsonata::Error,
) -> String {
    let given = match value.map(JsonValue::view) {
        None => "no value",
        Some(value) => match value.as_str() {
            Some(text) if text.is_empty() => "an empty text",
            Some(text) if text.ends_with(['\n', '\r']) => "text that ends with a line end",
            _ => kind(value),
        },
    };
    let mut shown: String = expression.chars().take(SHOWN).collect();
    if shown.len() < expression.len() {
        shown.push_str("...");
    }
    format!("{member} failed: {why}: {shown}, given {given}")
}

/// A member's name for a message, whatever it holds.
pub fn name(name: JsonRef<'_>) -> String {
    match name.as_str() {
        Some(name) => name.into_owned(),
        None => String::from_utf16_lossy(&name.utf16_units().unwrap_or_default()),
    }
}

/// Whether every text in the value, names included, is valid Unicode.
pub fn is_unicode(value: JsonRef<'_>) -> bool {
    let mut open = vec![value];
    while let Some(value) = open.pop() {
        if value.kind() == JsonKind::String && value.as_str().is_none() {
            return false;
        }
        open.extend(value.elements().into_iter().flatten());
        for member in value.members().into_iter().flatten() {
            open.extend([member.name, member.value]);
        }
    }
    true
}

/// The value with only the last of the members that share a name (US77-070).
pub fn last_names(value: JsonValue) -> JsonValue {
    if !value.has_duplicate_names() {
        return value;
    }
    enum Part<'a> {
        Value(JsonRef<'a>),
        Text(&'static str),
    }
    let mut text = String::new();
    let mut open = vec![Part::Value(value.view())];
    while let Some(part) = open.pop() {
        let value = match part {
            Part::Text(part) => {
                text.push_str(part);
                continue;
            }
            Part::Value(value) => value,
        };
        // Everything goes on the stack from the end.
        if let Some(elements) = value.elements() {
            open.push(Part::Text("]"));
            let mut elements: Vec<_> = elements.collect();
            while let Some(element) = elements.pop() {
                open.push(Part::Value(element));
                if !elements.is_empty() {
                    open.push(Part::Text(","));
                }
            }
            text.push('[');
        } else if let Some(members) = value.members() {
            open.push(Part::Text("}"));
            let mut names = HashSet::new();
            let members: Vec<_> = members.collect();
            for member in members.into_iter().rev() {
                if !names.insert(member.name.utf16_units()) {
                    continue;
                }
                if names.len() > 1 {
                    open.push(Part::Text(","));
                }
                open.extend([
                    Part::Value(member.value),
                    Part::Text(":"),
                    Part::Value(member.name),
                ]);
            }
            text.push('{');
        } else {
            text.push_str(&value.text());
        }
    }
    let mut limits = openbindings::JsonLimits::default();
    limits.max_bytes = usize::MAX;
    limits.max_nodes = usize::MAX;
    limits.max_depth = usize::MAX;
    JsonValue::parse_owned_with_limits(text.into_bytes(), limits)
        .expect("a value without some of its members is a value")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_expression_is_shown_and_its_value_is_not() {
        let failed = |expression: &str, value: &str| {
            let value = JsonValue::parse(value).unwrap();
            let why = openbindings_jsonata::Error::Failed;
            super::failed("output", expression, Some(&value), &why)
        };
        for (value, given) in [
            (r#""s3cret\n""#, "text that ends with a line end"),
            (r#""s3cret""#, "text"),
            (r#""""#, "an empty text"),
            (r#"{"key":"s3cret"}"#, "an object"),
            (r#"["s3cret"]"#, "a list"),
            ("77", "a number"),
            ("true", "true or false"),
            ("false", "true or false"),
        ] {
            let said = failed("$number($)", value);
            let expected =
                format!("output failed: the expression failed: $number($), given {given}");
            assert_eq!(said, expected);
        }
        let long = "é".repeat(SHOWN + 1);
        let cut = format!("{}..., given a number", "é".repeat(SHOWN));
        assert!(failed(&long, "77").ends_with(&cut));
    }

    #[test]
    fn the_last_of_equal_names_counts_at_any_depth() {
        for (given, expected) in [
            (r#"{"a":1,"b":2,"a":3}"#, r#"{"b":2,"a":3}"#),
            (
                r#"{"a":1,"\u0061":[{"b":1,"b":{"c":0,"c":1.50}},2]}"#,
                r#"{"\u0061":[{"b":{"c":1.50}},2]}"#,
            ),
            (r#"[{"a":1,"a":{}},[]]"#, r#"[{"a":{}},[]]"#),
        ] {
            let value = last_names(JsonValue::parse(given).unwrap());
            assert_eq!(value.text(), expected);
        }
    }
}
