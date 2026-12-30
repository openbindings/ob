//! What 2026-07-28 repeats from the body in header fields: a server's check. What a client writes is decided by the MCP
//! kind, which hands the fields over complete.
use crate::{
    fields, json,
    message::{Kind, Message},
};

/// An input property that is repeated as `Mcp-Param-{name}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub name: String,
    /// Member names from the arguments object down to the value.
    pub path: Vec<String>,
}

/// The marks of a schema break a constraint. A client drops the whole tool from its list and says why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadMarks(pub &'static str);

const DEPTH: usize = 64;

/// The `x-mcp-header` marks of a tool's input schema.
pub fn marks(input_schema: &str) -> Result<Vec<Mark>, BadMarks> {
    let mut found = Vec::new();
    walk(input_schema, Some(&mut Vec::new()), 0, &mut found)?;
    let mut names: Vec<String> = found.iter().map(|mark| mark.name.to_ascii_lowercase()).collect();
    names.sort_unstable();
    if names.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(BadMarks("two marks have the same name"));
    }
    Ok(found)
}

/// `path` is `None` below anything but a chain of `properties`.
fn walk(schema: &str, path: Option<&mut Vec<String>>, depth: usize, found: &mut Vec<Mark>) -> Result<(), BadMarks> {
    if depth > DEPTH {
        return Err(BadMarks("the schema is nested too deeply to be checked"));
    }
    let unreadable = BadMarks("the schema repeats a member name");
    let Some(schema) = json::object(schema).map_err(|_| unreadable.clone())? else { return Ok(()) };
    if let Some(name) = schema.get("x-mcp-header") {
        let name = json::string(name).ok_or(BadMarks("a mark is no string"))?;
        if !fields::is_token(&name) {
            return Err(BadMarks("a mark is no field name"));
        }
        if !schema.get("type").is_some_and(is_markable) {
            return Err(BadMarks("a marked property is no integer, string or boolean"));
        }
        match &path {
            Some(path) if !path.is_empty() => found.push(Mark { name, path: path.to_vec() }),
            _ => return Err(BadMarks("a mark is not reachable through properties alone")),
        }
    }
    if let Some(properties) = schema.get("properties")
        && let Some(properties) = json::object(properties).map_err(|_| unreadable.clone())?
    {
        match path {
            Some(path) => {
                for (name, property) in properties.members() {
                    path.push(name.to_owned());
                    walk(property, Some(&mut *path), depth + 1, found)?;
                    path.pop();
                }
            }
            None => {
                for (_, property) in properties.members() {
                    walk(property, None, depth + 1, found)?;
                }
            }
        }
    }
    // Every other keyword that holds schemas. Values of `const`, `default` and the like are data and hold no marks.
    for keyword in ["$defs", "definitions", "dependentSchemas", "patternProperties"] {
        if let Some(map) = schema.get(keyword)
            && let Some(map) = json::object(map).map_err(|_| unreadable.clone())?
        {
            for (_, schema) in map.members() {
                walk(schema, None, depth + 1, found)?;
            }
        }
    }
    for keyword in ["allOf", "anyOf", "items", "oneOf", "prefixItems"] {
        for schema in schema.get(keyword).and_then(json::elements).unwrap_or_default() {
            walk(schema, None, depth + 1, found)?;
        }
    }
    for keyword in [
        "additionalItems",
        "additionalProperties",
        "contains",
        "contentSchema",
        "else",
        "if",
        "items",
        "not",
        "propertyNames",
        "then",
        "unevaluatedItems",
        "unevaluatedProperties",
    ] {
        if let Some(schema) = schema.get(keyword) {
            walk(schema, None, depth + 1, found)?;
        }
    }
    Ok(())
}

/// A list of types is not accepted, as in the MCP kind. MCP names single types only.
fn is_markable(kind: &str) -> bool {
    matches!(json::string(kind).as_deref(), Some("integer" | "string" | "boolean"))
}

/// A marked argument is present and is no string, boolean or integer in the safe range.
struct Unusable;

const SAFE: i128 = (1 << 53) - 1;

/// The plain text of one marked argument, or `None` when it is absent or `null`.
fn argument(mark: &Mark, arguments: Option<&str>) -> Result<Option<String>, Unusable> {
    let Some(arguments) = arguments else { return Ok(None) };
    let path: Vec<&str> = mark.path.iter().map(String::as_str).collect();
    match json::at(arguments, &path).map_err(|_| Unusable)? {
        None | Some("null") => Ok(None),
        Some(value @ ("true" | "false")) => Ok(Some(value.to_owned())),
        Some(value) if value.starts_with('"') => json::string(value).map(Some).ok_or(Unusable),
        Some(value) => json::integer(value)
            .filter(|number| (-SAFE..=SAFE).contains(number))
            .map(|number| Some(number.to_string()))
            .ok_or(Unusable),
    }
}

/// Compare the fields of a request with its body (2026-07-28, Server Validation). The error says which field, for a human.
pub(crate) fn check_standard(message: &Message, sent: &[(String, String)]) -> Result<(), String> {
    let Kind::Request { method, .. } = &message.kind else { return Ok(()) };
    let required = |name: &str| match fields::one(sent, name) {
        Ok(Some(value)) => Ok(value.to_owned()),
        Ok(None) => Err(format!("{name} is missing")),
        Err(fields::Repeated) => Err(format!("{name} is repeated")),
    };
    let version = required(fields::VERSION)?;
    if let Ok(Some(stated)) = message.stated_version()
        && stated != version
    {
        return Err(format!("{} differs from the body", fields::VERSION));
    }
    if required(fields::METHOD)? != *method {
        return Err(format!("{} differs from the body", fields::METHOD));
    }
    let named = match method.as_str() {
        "tools/call" | "prompts/get" => Some("name"),
        "resources/read" => Some("uri"),
        // The tasks extension, SEP-2663.
        "tasks/get" | "tasks/update" | "tasks/cancel" => Some("taskId"),
        _ => None,
    };
    if let Some(member) = named {
        let decoded = fields::decode(&required(fields::NAME)?)
            .ok_or_else(|| format!("{} has characters or an encoding that are not allowed", fields::NAME))?;
        // A body without the member is wrong in itself, which the application answers.
        if let Ok(Some(name)) = message.string_at(&["params", member])
            && name != decoded
        {
            return Err(format!("{} differs from the body", fields::NAME));
        }
    }
    Ok(())
}

/// Compare the `Mcp-Param-*` fields of a call with its arguments (2026-07-28, Server Validation).
pub fn check_parameters(marks: &[Mark], arguments: Option<&str>, sent: &[(String, String)]) -> Result<(), String> {
    for mark in marks {
        let name = format!("{}{}", fields::PARAMETER, mark.name);
        let field = fields::one(sent, &name).map_err(|fields::Repeated| format!("{name} is repeated"))?;
        let field = match field {
            Some(field) => Some(fields::decode(field).ok_or_else(|| format!("{name} cannot be decoded"))?),
            None => None,
        };
        let value = match argument(mark, arguments) {
            Ok(value) => value,
            // No client could send a field for this value. The argument itself is wrong, which the application answers.
            Err(_) if field.is_none() => continue,
            Err(_) => return Err(format!("{name} is sent for an argument that cannot be repeated")),
        };
        let same = match (&value, &field) {
            (None, None) => true,
            (Some(value), Some(field)) if value == field => true,
            // Only a number in the body is compared by value, so the text "42" does not match "42.0".
            (Some(value), Some(field)) => {
                is_number(mark, arguments) && json::integer(field).is_some_and(|number| number.to_string() == *value)
            }
            _ => false,
        };
        if !same {
            return Err(format!("{name} differs from the body"));
        }
    }
    Ok(())
}

fn is_number(mark: &Mark, arguments: Option<&str>) -> bool {
    let path: Vec<&str> = mark.path.iter().map(String::as_str).collect();
    let value = arguments.and_then(|arguments| json::at(arguments, &path).ok().flatten());
    value.is_some_and(|value| value.starts_with(|first: char| first == '-' || first.is_ascii_digit()))
}
