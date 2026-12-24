//! Where the effective OpenAPI parameters supply an API key (OA31-098).
use super::Exchange;
use super::description;
use dynamic_openapi_client::{Operation, ParameterLocation, inspect::Parameter};
use openbindings::{Binding, JsonMember, JsonRef, JsonValue};

pub(crate) fn fields(parameters: &[Parameter]) -> impl Iterator<Item = (&str, &str)> {
    parameters.iter().filter_map(|parameter| {
        if parameter.api_keys.is_empty() {
            return None;
        }
        let location = match parameter.location() {
            ParameterLocation::Query => "query",
            ParameterLocation::Header => "header",
            ParameterLocation::Cookie => "cookie",
            _ => return None,
        };
        Some((location, parameter.name()))
    })
}

pub(crate) fn same_name(location: &str, declared: &str, supplied: &str) -> bool {
    declared == supplied || location == "header" && declared.eq_ignore_ascii_case(supplied)
}

fn member<'a>(value: Option<JsonRef<'a>>, location: &str, name: &str) -> Option<JsonMember<'a>> {
    value?.get(location)?.members()?.find(|item| {
        item.name
            .as_str()
            .is_some_and(|n| same_name(location, name, &n))
    })
}

pub(crate) fn parameters(binding: &Binding) -> Option<Vec<Parameter>> {
    description::bound_operation(binding)?.parameters().ok()
}

/// The parameters that need a value and share their field with a login, each by the
/// schemes of those logins. Where the input gives none, only a credential of the
/// chosen login does, so the kind offers no login without one of these schemes. A
/// value that `data`, the binding's own, always gives is none to ask for.
pub(crate) fn awaited(operation: &Operation, data: Option<JsonRef<'_>>) -> Vec<Vec<String>> {
    (awaiting(operation, data).into_iter())
        .map(|one| one.api_keys)
        .collect()
}

/// Whether the value that a refusal asks for at `target`, as the adapter points to
/// it, is one of those parameters. No, where it points to the whole input or to an
/// expression that makes it: which parameter lacks its value is not known then.
pub(crate) fn is_awaited(operation: &Operation, data: Option<JsonRef<'_>>, target: &str) -> bool {
    let map = data.and_then(|data| data.get("input"));
    let token = super::explanation::pointer_key;
    awaiting(operation, data).iter().any(|one| {
        let Some((location, name)) = fields(std::slice::from_ref(one)).next() else {
            return false;
        };
        let slot = member(map, location, name).and_then(|slot| slot.value.as_str());
        let parent = match (map, slot) {
            (_, Some(input)) => return *target == format!("/{}", token(&input)),
            // The map has no place for it, so the binding is what lacks one.
            (Some(_), None) => format!("/input/{location}/"),
            (None, None) => format!("/{location}/"),
        };
        (target.strip_prefix(&parent)).is_some_and(|at| same_name(location, &token(name), at))
    })
}

fn awaiting(operation: &Operation, data: Option<JsonRef<'_>>) -> Vec<Parameter> {
    let map = data.and_then(|data| data.get("input"));
    let is_given = |one: &Parameter| {
        (fields(std::slice::from_ref(one)).next())
            .is_none_or(|field| supplied_values(field, map, None).is_some())
    };
    (operation.parameters().into_iter().flatten())
        .filter(|one| one.required() && !is_given(one))
        .collect()
}

pub(crate) fn supplied_values<'a>(
    field: (&str, &str),
    map: Option<JsonRef<'a>>,
    input: Option<JsonRef<'a>>,
) -> Option<JsonRef<'a>> {
    let (location, name) = field;
    match map {
        None => member(input, location, name).map(|item| item.value),
        Some(map) => {
            let slot = member(Some(map), location, name)?.value;
            slot.get("const").or_else(|| input?.get(&slot.as_str()?))
        }
    }
}

/// A literal or expression in a Paths key can supply the key before ordinary
/// query pairs. Inspect the prepared operation and target for its wire value.
pub(crate) fn wire_values(
    parameters: &[Parameter],
    request: &dynamic_openapi_client::transport::PreparedRequest,
    url: &url::Url,
) -> Vec<String> {
    let mut values = Vec::new();
    for (location, name) in fields(parameters) {
        match location {
            "query" => values.extend(
                url.query_pairs()
                    .filter(|(n, _)| n == name)
                    .map(|(_, v)| v.into_owned()),
            ),
            "header" => values.extend(
                request
                    .headers()
                    .iter()
                    .filter(|h| same_name(location, name, h.name()))
                    .map(|h| String::from_utf8_lossy(h.value()).into_owned()),
            ),
            "cookie" => {
                for field in request
                    .headers()
                    .iter()
                    .filter(|h| h.name().eq_ignore_ascii_case("cookie"))
                {
                    let field = String::from_utf8_lossy(field.value());
                    for pair in field.split(';').map(str::trim) {
                        if let Some((n, value)) = pair.split_once('=')
                            && n == name
                        {
                            values.push(value.to_owned());
                            if let Ok(value) =
                                percent_encoding::percent_decode_str(value).decode_utf8()
                            {
                                values.push(value.into_owned());
                            }
                        }
                    }
                }
            }
            _ => unreachable!("API keys have three locations"),
        }
    }
    values
}

fn supplied(parameters: &[Parameter], binding: &Binding, value: Option<&JsonValue>) -> Vec<String> {
    let mut values = Vec::new();
    for field in fields(parameters) {
        let Some(value) = supplied_values(
            field,
            binding.value().at("/data/input"),
            value.map(JsonValue::view),
        ) else {
            continue;
        };
        let mut pending = vec![value];
        while let Some(node) = pending.pop() {
            if let Some(members) = node.members() {
                for member in members {
                    pending.extend([member.name, member.value]);
                }
            } else if let Some(items) = node.elements() {
                pending.extend(items);
            } else {
                let text = node.as_str().unwrap_or_else(|| node.text());
                if !text.is_empty() {
                    values.push(text.into_owned());
                }
            }
        }
    }
    values
}

pub(super) fn protect(binding: &Binding, value: Option<&JsonValue>) {
    if let Some(parameters) = parameters(binding) {
        Exchange::withhold_input_keys(supplied(&parameters, binding, value));
    }
}

pub fn protect_prepared(
    request: &dynamic_openapi_client::transport::PreparedRequest,
    parameters: &[Parameter],
    url: &url::Url,
) {
    if let Some((binding, value)) = Exchange::take_key_input() {
        Exchange::withhold_input_keys(supplied(parameters, &binding, value.as_ref()));
    }
    Exchange::withhold_input_keys(wire_values(parameters, request, url));
}
