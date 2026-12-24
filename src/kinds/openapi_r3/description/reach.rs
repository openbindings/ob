//! Where the calls of a source's bindings go, and which credentials they put
//! in an address.
use super::{OpenApi, Value, binding_method, embedded};
use crate::{
    kinds::{Destination, Reach, Sent},
    text,
};
use dynamic_openapi_client::{
    Cancellation, Operation, ParameterLocation,
    inspect::{SecurityScheme, ServerDescription},
};
use openbindings::JsonRef;
use std::collections::BTreeMap;

pub(in crate::kinds::openapi_r3) fn reach(
    source: Option<JsonRef<'_>>,
    bindings: &[JsonRef<'_>],
) -> Reach {
    let Some((source, description)) = source.and_then(|it| Some((it, embedded(it)?))) else {
        return Reach::default();
    };
    let base = (source.get("location").and_then(JsonRef::as_str))
        .and_then(|location| reqwest::Url::parse(&location).ok());
    // Of an operation that ob does not find it can tell nothing.
    let operations: Option<Vec<_>> = (bindings.iter())
        .map(|binding| called(&description, *binding))
        .collect();
    let Some(operations) = operations else {
        return Reach::default();
    };
    let to = |operation: &Operation| {
        let servers = operation.servers().ok()?;
        Some(
            servers
                .into_iter()
                .map(|server| address(&server, base.as_ref())),
        )
    };
    let to: Option<Vec<_>> = operations.iter().map(to).collect();
    Reach {
        to: to.map(|to| to.into_iter().flatten().collect()),
        credentials: credentials(&operations),
        ..Reach::default()
    }
}

fn called(description: &OpenApi, binding: JsonRef<'_>) -> Option<Operation> {
    let path = binding.get("path")?.as_str()?;
    description
        .operation(&path, binding_method(binding)?.1)
        .ok()
}

/// A template stays one: a caller may fill it, and the values it can take are
/// a part of what the description says.
fn address(server: &ServerDescription, base: Option<&reqwest::Url>) -> Destination {
    let mut address = server.url.clone();
    if !address.contains('{') {
        let resolved = reqwest::Url::options().base_url(base).parse(&address);
        address = resolved.map_or(address, Into::into);
    }
    let mut address = text::uncredentialed(&address).into_owned();
    let relative = !address.contains("://");
    let variables = server.variables.as_ref().and_then(Value::members);
    for (name, variable) in variables.into_iter().flatten() {
        if !address.contains(&format!("{{{name}}}")) {
            continue;
        }
        let word = |value: &Value| value.as_str().map(str::to_owned);
        let default = (variable.get("default").as_ref()).and_then(word);
        let others: Option<Vec<_>> = (variable.get("enum").as_ref())
            .and_then(Value::elements)
            .map(|values| values.filter_map(|value| word(&value)).collect());
        address.push_str(&format!(", {name}: {}", default.unwrap_or_default()));
        match others {
            Some(others) => address.push_str(&format!(" of {}", others.join(", "))),
            None => address.push_str(" or another value"),
        }
    }
    if let Some(base) = base.filter(|_| relative) {
        address.push_str(&format!(", at {}", base.origin().ascii_serialization()));
    }
    Destination::Address(address)
}

fn credentials(operations: &[Operation]) -> Option<BTreeMap<String, Sent>> {
    let mut found = BTreeMap::new();
    for operation in operations {
        let cancellation = Cancellation::default();
        let read = operation.describe_for_security_selection(&cancellation);
        let (description, None) = read.ok()? else {
            // One scheme needs a file that is not here.
            return None;
        };
        for needed in description.security.iter().flat_map(|it| &it.requirements) {
            found.insert(needed.name.clone(), sent(&needed.scheme));
        }
    }
    Some(found)
}
fn sent(scheme: &SecurityScheme) -> Sent {
    let (how, in_address) = match scheme {
        SecurityScheme::ApiKey { name, location } => {
            let name = text::quoted(name);
            match location {
                ParameterLocation::Header => (format!("in the header {name}"), false),
                ParameterLocation::Cookie => (format!("in the cookie {name}"), false),
                ParameterLocation::Path
                | ParameterLocation::Query
                | ParameterLocation::QueryString => (format!("in the address, as {name}"), true),
            }
        }
        SecurityScheme::Basic => ("as a user name and password".into(), false),
        SecurityScheme::Bearer { .. }
        | SecurityScheme::OAuth2 { .. }
        | SecurityScheme::OpenIdConnect { .. } => ("as a bearer token".into(), false),
        SecurityScheme::MutualTls => ("as a client certificate".into(), false),
        // What ob does not know may be anything.
        _ => ("in a way ob does not know".into(), true),
    };
    Sent { how, in_address }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbindings::JsonValue;
    use serde_json::json;
    use std::collections::BTreeSet;

    fn told(source: serde_json::Value, paths: &[&str]) -> Reach {
        let source = JsonValue::from_serializable(&source).unwrap();
        let bindings: Vec<_> = (paths.iter())
            .map(|path| json!({"path": path, "method": "get"}))
            .map(|binding| JsonValue::from_serializable(&binding).unwrap())
            .collect();
        let bindings: Vec<_> = bindings.iter().map(JsonValue::view).collect();
        reach(Some(source.view()), &bindings)
    }
    fn to(addresses: &[&str]) -> Option<BTreeSet<Destination>> {
        let address = |address: &&str| Destination::Address((*address).to_owned());
        Some(addresses.iter().map(address).collect())
    }

    /// Only what a binding calls counts, and an operation's own servers do.
    #[test]
    fn a_source_leads_where_its_bindings_do() {
        let ok = json!({"200": {"description": "ok"}});
        let document = json!({
            "openapi": "3.1.0", "info": {"title": "t", "version": "1"},
            "servers": [{"url": "https://a.test/v1?key=s"}, {"url": "/here"}],
            "components": {"securitySchemes": {
                "head": {"type": "apiKey", "in": "header", "name": "X-Key"},
                "query": {"type": "apiKey", "in": "query", "name": "key"},
                "token": {"type": "http", "scheme": "bearer"}
            }},
            "paths": {
                "/a": {"get": {"responses": ok, "security": [{"head": []}, {"token": []}]}},
                "/b": {"get": {"responses": ok, "security": [{"query": []}],
                    "servers": [{"url": "https://{zone}.b.test", "variables":
                        {"zone": {"default": "eu", "enum": ["eu", "us"]}}}]}},
                "/c": {"get": {"responses": ok}}
            }
        });
        let source = json!({"location": "https://docs.test/api.json", "document": document});
        let one = told(source.clone(), &["/a"]);
        assert_eq!(one.to, to(&["https://a.test/v1", "https://docs.test/here"]));
        let sent = |how: &str, in_address| Sent {
            how: how.into(),
            in_address,
        };
        let head = ("head".to_owned(), sent("in the header \"X-Key\"", false));
        let token = ("token".to_owned(), sent("as a bearer token", false));
        assert_eq!(one.credentials, Some(BTreeMap::from([head, token])));
        let other = told(source.clone(), &["/b"]);
        assert_eq!(other.to, to(&["https://{zone}.b.test, zone: eu of eu, us"]));
        let query = ("query".to_owned(), sent("in the address, as \"key\"", true));
        assert_eq!(other.credentials, Some(BTreeMap::from([query])));
        let unread = json!({"document": "no description"});
        for (source, paths) in [(source, &["/a", "/gone"][..]), (unread, &["/a"][..])] {
            let told = told(source, paths);
            assert!(told.to.is_none() && told.credentials.is_none(), "{told:?}");
        }
    }

    #[test]
    fn a_swagger_key_is_told_apart_too() {
        let document = json!({
            "swagger": "2.0", "info": {"title": "t", "version": "1"},
            "host": "s.test", "basePath": "/v2", "schemes": ["https"],
            "securityDefinitions": {"key": {"type": "apiKey", "in": "query", "name": "k"}},
            "security": [{"key": []}],
            "paths": {"/a": {"get": {"responses": {"200": {"description": "ok"}}}}}
        });
        let told = told(json!({"document": document}), &["/a"]);
        assert_eq!(told.to, to(&["https://s.test/v2"]));
        let credentials = told.credentials.unwrap();
        assert!(credentials["key"].in_address, "{credentials:?}");
    }
}
