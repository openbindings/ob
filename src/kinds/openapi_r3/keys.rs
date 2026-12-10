//! Where the effective OpenAPI parameters supply an API key (OA31-098).
use super::{description, input::member_pointer};
use dynamic_openapi_client::{ParameterLocation, inspect::Parameter};
use openbindings::{Binding, JsonMember, JsonRef};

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
            .is_some_and(|n| same_name(location, name, n))
    })
}

/// Pointers which may expose caller-supplied credentials during input validation.
pub(crate) fn input_paths(
    parameters: &[Parameter],
    map: Option<JsonRef<'_>>,
    input: Option<JsonRef<'_>>,
) -> Vec<String> {
    fields(parameters)
        .filter_map(|(location, name)| match map {
            None => {
                let name = member(input, location, name)
                    .and_then(|item| item.name.as_str())
                    .unwrap_or(name);
                Some(format!("/{location}{}", member_pointer(name)))
            }
            Some(map) if map.as_str().is_some() => Some(String::new()),
            Some(map) => member(Some(map), location, name)?
                .value
                .as_str()
                .map(member_pointer),
        })
        .collect()
}

pub(crate) fn parameters(binding: &Binding) -> Option<Vec<Parameter>> {
    description::bound_operation(binding)?.parameters().ok()
}

pub(crate) fn supplied_values<'a>(
    field: (&str, &str),
    map: Option<JsonRef<'a>>,
    input: Option<JsonRef<'a>>,
) -> Option<JsonRef<'a>> {
    let (location, name) = field;
    match map {
        None => member(input, location, name).map(|item| item.value),
        Some(map) if map.as_str().is_some() => input,
        Some(map) => {
            let slot = member(Some(map), location, name)?.value;
            slot.get("const").or_else(|| input?.get(slot.as_str()?))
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
