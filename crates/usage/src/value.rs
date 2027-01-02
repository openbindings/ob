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
    let text = render(value.view());
    let mut limits = openbindings::JsonLimits::default();
    limits.max_bytes = usize::MAX;
    limits.max_nodes = usize::MAX;
    limits.max_depth = usize::MAX;
    JsonValue::parse_owned_with_limits(text.into_bytes(), limits)
        .expect("a value without some of its members is a value")
}

fn render(root: JsonRef<'_>) -> String {
    enum Part<'a> {
        Name(JsonRef<'a>),
        Value(JsonRef<'a>),
        Text(&'static str),
    }
    let mut text = String::new();
    let mut open = vec![Part::Value(root)];
    while let Some(part) = open.pop() {
        let value = match part {
            Part::Name(name) => {
                text.push_str(&name.text());
                continue;
            }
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
            let mut comma = false;
            let members: Vec<_> = members.collect();
            for member in members.into_iter().rev() {
                if !names.insert(member.name.utf16_units()) {
                    continue;
                }
                if comma {
                    open.push(Part::Text(","));
                }
                comma = true;
                open.extend([
                    Part::Value(member.value),
                    Part::Text(":"),
                    Part::Name(member.name),
                ]);
            }
            text.push('{');
        } else {
            text.push_str(&value.text());
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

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
