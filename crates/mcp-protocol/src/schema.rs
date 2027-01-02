//! Reading a tool's input schema for MCP's HTTP parameter fields.
use exact_json_value::{JsonKind, JsonRef};
use std::collections::BTreeSet;
/// Whether a value is a JSON object.
pub fn is_object(value: JsonRef<'_>) -> bool {
    value.kind() == JsonKind::Object
}

pub const MARK: &str = "x-mcp-header";

/// A limit of this implementation, so that recursion stays within an ordinary stack.
pub const MAX_DEPTH: usize = 128;

/// Where 2020-12 places subschemas, under each keyword.
pub enum Holds {
    Schema,
    List,
    Map,
}
pub fn holds(keyword: &str) -> Option<Holds> {
    Some(match keyword {
        "additionalProperties"
        | "propertyNames"
        | "items"
        | "contains"
        | "not"
        | "if"
        | "then"
        | "else"
        | "unevaluatedItems"
        | "unevaluatedProperties"
        | "contentSchema" => Holds::Schema,
        "prefixItems" | "allOf" | "anyOf" | "oneOf" => Holds::List,
        // `definitions` has no meaning in 2020-12, but pointers still reach into it.
        "properties" | "patternProperties" | "dependentSchemas" | "$defs" | "definitions" => {
            Holds::Map
        }
        _ => return None,
    })
}

/// Escape one name as a JSON Pointer token.
pub fn pointer_token(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

/// Whether the root says `"type": "<wanted>"` in so many words.
pub fn root_type_is(schema: JsonRef<'_>, wanted: &str) -> bool {
    schema.get("type").and_then(|kind| kind.as_str()).as_deref() == Some(wanted)
}

/// HTTP field-name token syntax, `1*tchar`.
pub fn is_token(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

/// No two names are equal when compared without case.
pub fn distinct_without_case<'a>(names: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = BTreeSet::new();
    names.map(str::to_ascii_lowercase).all(|name| seen.insert(name))
}

/// Locations shared with code that translates draft-07 schemas.
pub mod draft07 {
    use super::JsonRef;
    const DRAFT_07: &str = "http://json-schema.org/draft-07/schema";

    /// Whether the root names draft-07.
    pub fn is_named(schema: JsonRef<'_>) -> bool {
        let dialect = schema.get("$schema").and_then(|dialect| dialect.as_str());
        dialect.is_some_and(|dialect| dialect.strip_suffix('#').unwrap_or(&dialect) == DRAFT_07)
    }

    /// Whether `items` gives each place a schema of its own.
    pub fn has_places(schema: JsonRef<'_>) -> bool {
        schema.get("items").is_some_and(|items| items.elements().is_some())
    }

    /// The name in 2020-12 of a keyword that holds schemas in draft-07, also where it is ignored.
    pub fn renamed(keyword: &str, has_places: bool) -> &str {
        match keyword {
            "definitions" => "$defs",
            "dependencies" => "dependentSchemas",
            "items" if has_places => "prefixItems",
            "additionalItems" => "items",
            other => other,
        }
    }
}

/// An unusable set of parameter marks. The declaration can be invalid, or
/// traversing it can exceed the reader's depth limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadMarks;

/// Every mark as a name and a pointer into the arguments. The places are those of draft-07 when the
/// schema names it, also the ones that it ignores, and otherwise those of 2020-12.
///
/// # Errors
/// Returns [`BadMarks`] for an invalid or duplicate mark or when a nested
/// schema object lies deeper than [`MAX_DEPTH`].
pub fn marks(input: JsonRef<'_>) -> Result<Vec<(String, String)>, BadMarks> {
    let mut found = Vec::new();
    find_marks(input, draft07::is_named(input), Some(String::new()), &mut found, 0)?;
    if distinct_without_case(found.iter().map(|(name, _)| &**name)) {
        Ok(found)
    } else {
        Err(BadMarks)
    }
}

/// `pointer` is `None` once anything other than `properties` led here.
fn find_marks(
    schema: JsonRef<'_>,
    is_draft_07: bool,
    pointer: Option<String>,
    found: &mut Vec<(String, String)>,
    depth: usize,
) -> Result<(), BadMarks> {
    let Some(members) = schema.members() else {
        return Ok(());
    };
    if depth > MAX_DEPTH {
        return Err(BadMarks);
    }
    if let Some(mark) = schema.get(MARK) {
        let name = mark.as_str().filter(|name| is_token(name)).ok_or(BadMarks)?;
        let pointer = pointer.clone().filter(|pointer| !pointer.is_empty()).ok_or(BadMarks)?;
        // A list of types is not accepted. Upstream names single types only.
        if !["string", "integer", "boolean"].iter().any(|kind| root_type_is(schema, kind)) {
            return Err(BadMarks);
        }
        found.push((name.into_owned(), pointer));
    }
    let has_places = draft07::has_places(schema);
    for member in members {
        let name = member.name.as_str().unwrap_or_default();
        let value = member.value;
        let place = if is_draft_07 { draft07::renamed(&name, has_places) } else { &*name };
        match holds(place) {
            Some(Holds::Schema) => find_marks(value, is_draft_07, None, found, depth + 1)?,
            Some(Holds::List) => {
                for item in value.elements().into_iter().flatten() {
                    find_marks(item, is_draft_07, None, found, depth + 1)?;
                }
            }
            Some(Holds::Map) => {
                for entry in value.members().into_iter().flatten() {
                    let next = match (&*name, &pointer, entry.name.as_str()) {
                        ("properties", Some(pointer), Some(property)) => {
                            Some(format!("{pointer}/{}", pointer_token(&property)))
                        }
                        _ => None,
                    };
                    find_marks(entry.value, is_draft_07, next, found, depth + 1)?;
                }
            }
            None => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{BadMarks, marks};
    use crate::{JsonValue, wire::parameter_fields};

    fn read(schema: &str) -> Result<Vec<(String, String)>, BadMarks> {
        marks(JsonValue::parse(schema).unwrap().view())
    }

    #[test]
    fn listed_marks_supply_the_request_fields() {
        let listing = JsonValue::parse(
            r#"{"tools":[{"name":"probe","inputSchema":{
          "properties":{"a/b":{"properties":{
            "~zone":{"type":"string","x-mcp-header":"Region"},
            "count":{"type":"integer","x-mcp-header":"Count"},
            "ok":{"type":"boolean","x-mcp-header":"Enabled"}
          }}}
        }}]}"#,
        )
        .unwrap();
        let found = marks(listing.at("/tools/0/inputSchema").unwrap()).unwrap();
        assert_eq!(found[0], ("Region".to_owned(), "/a~1b/~0zone".to_owned()));
        let args = JsonValue::parse(r#"{"a/b":{"~zone":"eu","count":3.0,"ok":false}}"#).unwrap();
        assert_eq!(
            parameter_fields(&found, Some(&args)).unwrap(),
            vec![
                ("Mcp-Param-Region".to_owned(), "eu".to_owned()),
                ("Mcp-Param-Count".to_owned(), "3".to_owned()),
                ("Mcp-Param-Enabled".to_owned(), "false".to_owned()),
            ]
        );
        let unsafe_integer = JsonValue::parse(r#"{"a/b":{"count":9007199254740993}}"#).unwrap();
        assert!(parameter_fields(&found, Some(&unsafe_integer)).is_err());
    }

    #[test]
    fn one_bad_mark_rejects_the_declaration() {
        for schema in [
            r#"{"type":"integer","x-mcp-header":"root"}"#,
            r#"{"properties":{"a":{"type":"string","x-mcp-header":"bad name"}}}"#,
            r#"{"properties":{"a":{"type":["string"],"x-mcp-header":"A"}}}"#,
            r#"{"properties":{"a":{"type":"number","x-mcp-header":"A"}}}"#,
            r#"{"allOf":[{"properties":{"a":{"type":"boolean","x-mcp-header":"A"}}}]}"#,
            r#"{"properties":{"a":{"type":"string","x-mcp-header":"A"},"b":{"type":"integer","x-mcp-header":"a"}}}"#,
        ] {
            assert_eq!(read(schema), Err(BadMarks), "{schema}");
        }
        assert_eq!(read(r#"{"const":{"x-mcp-header":"data"}}"#), Ok(vec![]));
    }

    #[test]
    fn named_draft_seven_visits_tuple_and_dependency_subschemas() {
        for keyword in [
            r#""items":[{"type":"boolean","x-mcp-header":"A"}]"#,
            r#""dependencies":{"n":{"type":"integer","x-mcp-header":"A"}}"#,
        ] {
            let named =
                format!(r##"{{"$schema":"http://json-schema.org/draft-07/schema#",{keyword}}}"##);
            assert_eq!(read(&named), Err(BadMarks));
            assert_eq!(read(&format!("{{{keyword}}}")), Ok(vec![]));
        }
    }
}
