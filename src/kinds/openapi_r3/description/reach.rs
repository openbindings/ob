//! Where the calls of a source's bindings go, and which credentials they put
//! in an address.
use super::{
    super::credential_path,
    OpenApi, Value, binding_method, default_server_url, embedded,
    kept_server::{kept_url, kept_variables, said_variables},
    servers,
};
use crate::{
    kinds::{
        Address, Destination, Given, Held, Reach, Sent, Server, Template, Variable, unread_choice,
    },
    text,
};
use dynamic_openapi_client::{
    Cancellation, Operation, ParameterLocation,
    inspect::{SecurityRequirement, SecurityScheme, ServerDescription},
};
use openbindings::JsonRef;
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::kinds::openapi_r3) fn reach(
    source: Option<JsonRef<'_>>,
    bindings: Option<&[JsonRef<'_>]>,
) -> Reach {
    let Some((source, description)) = source.and_then(|it| Some((it, embedded(it)?))) else {
        return Reach::default();
    };
    let base = servers::base(source);
    let operations: Vec<_> = match bindings {
        Some(bindings) => (bindings.iter())
            .filter_map(|binding| called(&description, *binding))
            .collect(),
        None => description.operations().collect(),
    };
    // Of an operation that ob does not find it can tell nothing.
    let found = bindings.is_none_or(|bindings| bindings.len() == operations.len());
    let (credentials, partial) = match found {
        true => credentials(&description, &operations, base.as_ref(), bindings.is_none()),
        false => (None, true),
    };
    let to = |operation: &Operation| {
        let servers = servers::of(&description, operation)?;
        Some(
            servers
                .into_iter()
                .map(|server| address(&server, base.as_ref())),
        )
    };
    let to: Option<Vec<_>> = operations.iter().map(to).collect();
    Reach {
        to: to
            .filter(|to| found || !to.is_empty())
            .map(|to| to.into_iter().flatten().collect()),
        credentials,
        partial,
        ..Reach::default()
    }
}

/// The name of a login in a sentence, with its mark.
pub(super) fn excerpt(login: &str, alike: &text::Alike<&str>) -> String {
    let shown = text::excerpt(&text::login_name(login));
    format!("{shown}{}", alike.mark(login))
}

/// A chosen login whose name is not shown.
const UNDECLARED: &str = "a login that you chose and the API description does not declare";

/// The credentials in a stored context, by origin and scheme name, and which
/// login and server it chooses. Where one of these choices is not in the kind's
/// form, that is told. A call refuses such a context.
pub(in crate::kinds::openapi_r3) fn held(
    context: JsonRef<'_>,
    data: Option<JsonRef<'_>>,
) -> Option<Held> {
    let mut held = Held::default();
    for member in context.members()? {
        let (name, value) = (member.name.as_str(), member.value);
        let words = match name.as_deref() {
            Some("security") => match logins(value) {
                Some(logins) => {
                    let alike = text::Alike::logins(logins.iter().map(String::as_str));
                    let shown: Vec<_> = (logins.iter())
                        .map(|login| excerpt(login, &alike))
                        .collect();
                    held.login = Some(logins);
                    match &shown[..] {
                        [_, ..] if !super::super::DeclaredLogins::of(data).include(value) => {
                            UNDECLARED.into()
                        }
                        [] => "no login, as you chose".into(),
                        [login] => format!("the login {login} that you chose"),
                        logins => {
                            format!("the logins {} that you chose", text::series(logins, "and"))
                        }
                    }
                }
                None => unread_choice("login"),
            },
            Some("server") => match kept_variables(value) {
                // It chooses nothing.
                Some(variables) if variables.is_empty() => continue,
                // The description says where they lead.
                Some(variables) => format!("{} that you chose", said_variables(&variables)),
                None => match kept_url(value) {
                    Some(url) => {
                        held.server = Some(origin(&url, None).map_or(Server::Untold, Server::At));
                        let url = text::address_excerpt(&text::uncredentialed(&url));
                        format!("the server {url} that you chose")
                    }
                    None => {
                        held.server = Some(Server::Untold);
                        unread_choice("server")
                    }
                },
            },
            Some("credentials") => {
                match given(value) {
                    Some(given) => held.given = given,
                    None => held.unread = true,
                }
                continue;
            }
            _ => {
                held.unread = true;
                continue;
            }
        };
        held.choices.push(format!("/{}", name?));
        held.chosen.push(words);
    }
    Some(held)
}
fn logins(value: JsonRef<'_>) -> Option<Vec<String>> {
    let mut logins = value.elements()?;
    logins.try_fold(vec![], |mut all, login| {
        all.push(login.as_str()?.into_owned());
        Some(all)
    })
}
fn given(value: JsonRef<'_>) -> Option<Vec<Given>> {
    let mut given = vec![];
    for entry in value.members()? {
        let origin = entry.name.as_str()?;
        // One that is not written as an origin applies to no request.
        let canonical = reqwest::Url::parse(&origin)
            .is_ok_and(|url| url.origin().ascii_serialization() == origin);
        for member in entry.value.members()? {
            let name = member.name.as_str()?.into_owned();
            given.push(Given {
                at: credential_path(&origin, &name),
                name,
                origin: canonical.then(|| origin.clone().into_owned()),
            });
        }
    }
    Some(given)
}

pub(super) fn called(description: &OpenApi, binding: JsonRef<'_>) -> Option<Operation> {
    let path = binding.get("path")?.as_str()?;
    description
        .operation(&path, binding_method(binding)?.1)
        .ok()
}

/// A template stays one: a caller may fill it, and the values it can take are
/// a part of what the description says.
fn address(server: &ServerDescription, base: Option<&reqwest::Url>) -> Destination {
    // The most values and variables of a template that are repeated.
    const SOME: usize = 10;
    let url = match server.url.contains('{') {
        false => resolved(&server.url, base),
        true => text::uncredentialed(&server.url).into_owned(),
    };
    let (mut exact, mut shown) = (url.clone(), text::address_excerpt(&url));
    let (mut left, mut known) = (0, vec![]);
    let variables = server.variables.as_ref().and_then(Value::members);
    let used =
        (variables.into_iter().flatten()).filter(|(name, _)| url.contains(&format!("{{{name}}}")));
    for (index, (name, variable)) in used.enumerate() {
        let default = variable.get("default");
        let default = default.as_ref().and_then(Value::as_str);
        let values = variable.get("enum");
        let values: Option<Vec<_>> = (values.as_ref().and_then(Value::elements)).map(|values| {
            values
                .filter_map(|it| it.as_str().map(str::to_owned))
                .collect()
        });
        exact.push_str(&format!(", {name:?}: {default:?} of {values:?}"));
        known.push(Variable {
            name: name.to_string(),
            default: default.map(str::to_owned),
            values: values.clone(),
        });
        if index >= SOME {
            left += 1;
            continue;
        }
        let default = default.map_or_else(|| "nothing".into(), text::excerpt);
        shown.push_str(&format!(", with {} as {default}", text::excerpt(name)));
        let Some(values) = values else {
            shown.push_str(" or another value");
            continue;
        };
        let some: Vec<_> = (values.iter().take(SOME))
            .map(|value| text::excerpt(value))
            .collect();
        shown.push_str(&format!(" of {}", some.join(", ")));
        if values.len() > SOME {
            let more = text::grouped(values.len() - SOME);
            shown.push_str(&format!(" and {more} more"));
        }
    }
    if left > 0 {
        shown.push_str(&format!(", and {} more variables", text::grouped(left)));
    }
    let origin =
        (base.filter(|_| !url.contains("://"))).map(|it| it.origin().ascii_serialization());
    if let Some(origin) = &origin {
        let at = format!(", at {origin}");
        exact.push_str(&at);
        shown.push_str(&at);
    }
    // As a call without a choice expands it.
    let used = default_server_url(server.url.clone(), server.variables.as_ref());
    let used = (reqwest::Url::options().base_url(base).parse(&used).ok())
        .filter(|_| !used.contains(['{', '}']))
        .map(|used| text::uncredentialed(used.as_str()).into_owned());
    Destination::Address(Address {
        exact,
        shown,
        url: used,
        template: server.url.contains('{').then_some(Template {
            url,
            base: origin,
            variables: known,
        }),
    })
}
/// An address without the parts that can hold a secret.
fn resolved(address: &str, base: Option<&reqwest::Url>) -> String {
    let resolved = reqwest::Url::options().base_url(base).parse(address);
    let address = resolved.map_or_else(|_| address.to_owned(), Into::into);
    text::uncredentialed(&address).into_owned()
}
/// The origin of a server's address. None where a variable may be a part of it.
fn origin(url: &str, base: Option<&reqwest::Url>) -> Option<String> {
    let start = url.find("//").map_or(0, |at| at + 2);
    let end = url[start..].find(['/', '?', '#']);
    let authority = &url[..end.map_or(url.len(), |end| start + end)];
    if authority.contains('{') {
        return None;
    }
    let origin = (reqwest::Url::options()
        .base_url(base)
        .parse(authority)
        .ok()?)
    .origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

/// The credentials of these operations, and whether some operation is left out.
/// One that cannot be read, such as for a scheme at a URI that ob was not given,
/// leaves all of it untold, or with `in_part` only its own.
fn credentials(
    description: &OpenApi,
    operations: &[Operation],
    base: Option<&reqwest::Url>,
    in_part: bool,
) -> (Option<BTreeMap<String, Sent>>, bool) {
    let mut found: BTreeMap<String, Sent> = BTreeMap::new();
    let mut partial = false;
    for operation in operations {
        let cancellation = Cancellation::default();
        let read = operation.describe_for_security_selection(&cancellation);
        let Ok((read, None)) = read else {
            if !in_part {
                return (None, false);
            }
            partial = true;
            continue;
        };
        let to = servers::of(description, operation).and_then(|servers| {
            let origins = servers.iter().map(|server| origin(&server.url, base));
            origins.collect::<Option<BTreeSet<_>>>()
        });
        for needed in read.security.iter().flat_map(|it| &it.requirements) {
            let sent = found
                .entry(needed.name.clone())
                .or_insert_with(|| sent(needed, base));
            sent.to = match (sent.to.take(), &to) {
                (Some(found), Some(to)) => Some(&found | to),
                _ => None,
            };
            sent.scopes.extend(needed.scopes.iter().cloned());
        }
    }
    (Some(found), partial)
}
/// The forms of a login whose use ob does not know.
const INCOMPLETE: &str = "an incompletely described login";
const UNKNOWN: &str = "something ob does not know";

fn sent(needed: &SecurityRequirement, base: Option<&reqwest::Url>) -> Sent {
    let scheme = &needed.scheme;
    let (form, how, in_address) = match scheme {
        SecurityScheme::ApiKey { name, location } => {
            let name = text::quoted(name);
            let (how, in_address) = match location {
                ParameterLocation::Header => (format!("in the header {name}"), false),
                ParameterLocation::Cookie => (format!("in the cookie {name}"), false),
                ParameterLocation::Path
                | ParameterLocation::Query
                | ParameterLocation::QueryString => (format!("in the address, as {name}"), true),
            };
            ("an API key", how, in_address)
        }
        SecurityScheme::Basic => (
            "a user name and password",
            "as a user name and password".into(),
            false,
        ),
        SecurityScheme::Bearer { .. }
        | SecurityScheme::OAuth2 { .. }
        | SecurityScheme::OpenIdConnect { .. } => ("a token", "as a bearer token".into(), false),
        SecurityScheme::MutualTls => ("a certificate", "as a client certificate".into(), false),
        // It lacks what a request needs, or is a reference that leads nowhere, so
        // no call sends a credential for it. No sound login has its form, so that
        // what is stored for it does not go on to one either.
        SecurityScheme::Malformed { .. } => (INCOMPLETE, "in no request".into(), false),
        // What ob does not know may be anything, such as a type of login that a
        // later edition defines.
        _ => (UNKNOWN, "in a way ob does not know".into(), true),
    };
    let places: Vec<&String> = match scheme {
        SecurityScheme::OAuth2 { flows, .. } => (flows.iter())
            .flat_map(|flow| {
                [
                    &flow.authorization_url,
                    &flow.device_authorization_url,
                    &flow.token_url,
                    &flow.refresh_url,
                ]
            })
            .flatten()
            .collect(),
        SecurityScheme::OpenIdConnect { url } => url.iter().collect(),
        _ => vec![],
    };
    let unread = match scheme {
        SecurityScheme::OAuth2 { unreadable, .. } => &unreadable[..],
        SecurityScheme::OpenIdConnect { url: Err(error) } => std::slice::from_ref(error),
        _ => &[],
    };
    // What the login says as a whole tells whether two such places are the same.
    let written = std::cell::LazyCell::new(|| {
        let raw = needed.declaration.target.raw();
        serde_json::from_str(raw)
            .map_or_else(|_| raw.into(), |it: serde_json::Value| it.to_string())
    });
    Sent {
        how,
        form,
        known: !matches!(form, INCOMPLETE | UNKNOWN),
        in_address,
        to: Some(BTreeSet::new()),
        signs_in_at: (places.into_iter())
            .map(|place| place_of(place, base))
            .collect(),
        unread_sign_ins: (unread.iter())
            .map(|flow| {
                let place = flow.location().map_or("", |at| &at.pointer);
                Address {
                    exact: format!("{place} {}", *written),
                    url: None,
                    template: None,
                    shown: text::excerpt(place),
                }
            })
            .collect(),
        scopes: BTreeSet::new(),
    }
}
/// A place to sign in is its whole address: a query can name another customer
/// there. Its values can hold a secret, so only their names are shown.
fn place_of(address: &str, base: Option<&reqwest::Url>) -> Address {
    let resolved = reqwest::Url::options().base_url(base).parse(address);
    let exact = resolved.map_or_else(|_| address.to_owned(), String::from);
    let url = text::resource_url(&exact).into_owned();
    Address {
        exact,
        shown: text::address_excerpt(&url),
        url: Some(url),
        template: None,
    }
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
        reach(Some(source.view()), Some(&bindings))
    }
    fn shown(reach: &Reach) -> Vec<&str> {
        (reach.to.iter().flatten())
            .map(|to| match to {
                Destination::Address(address) => &*address.shown,
                other => panic!("{other:?}"),
            })
            .collect()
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
        assert_eq!(
            shown(&one),
            [r#""https://a.test/v1""#, r#""https://docs.test/here""#]
        );
        let sent = |how: &str, form, in_address, to: &[&str]| Sent {
            how: how.into(),
            form,
            known: true,
            in_address,
            to: (!to.is_empty()).then(|| to.iter().map(|to| (*to).to_owned()).collect()),
            signs_in_at: BTreeSet::new(),
            unread_sign_ins: BTreeSet::new(),
            scopes: BTreeSet::new(),
        };
        let both = ["https://a.test", "https://docs.test"];
        let head = sent("in the header \"X-Key\"", "an API key", false, &both);
        let head = ("head".to_owned(), head);
        let token = sent("as a bearer token", "a token", false, &both);
        let token = ("token".to_owned(), token);
        assert_eq!(one.credentials, Some(BTreeMap::from([head, token])));
        let other = told(source.clone(), &["/b"]);
        let template = r#""https://{zone}.b.test", with "zone" as "eu" of "eu", "us""#;
        assert_eq!(shown(&other), [template]);
        // Which origin it is sent to depends on what a caller fills in.
        let query = sent("in the address, as \"key\"", "an API key", true, &[]);
        let query = ("query".to_owned(), query);
        assert_eq!(other.credentials, Some(BTreeMap::from([query])));
        // All that it describes counts where no binding is given.
        let source_value = JsonValue::from_serializable(&source).unwrap();
        let all = reach(Some(source_value.view()), None);
        assert_eq!(all.to.as_ref().unwrap().len(), 3);
        assert!(all.credentials.as_ref().unwrap().len() == 3 && !all.partial);
        // An operation that cannot be read leaves out its own, and all of it
        // is untold where a binding calls it.
        let mut broken = source.clone();
        let paths = &mut broken["document"]["paths"];
        paths["/b"]["get"]["security"] = json!([{"gone": []}, {"query": []}]);
        let schemes = &mut broken["document"]["components"]["securitySchemes"];
        schemes["gone"] = json!({"$ref": "https://docs.test/gone.json#/x"});
        let value = JsonValue::from_serializable(&broken).unwrap();
        let rest = reach(Some(value.view()), None);
        let names: Vec<_> = rest.credentials.as_ref().unwrap().keys().collect();
        assert!(names == ["head", "token"] && rest.partial, "{rest:?}");
        assert!(told(broken.clone(), &["/a"]).credentials.is_some());
        assert!(told(broken, &["/b"]).credentials.is_none());
        let unread = json!({"document": "no description"});
        for (source, paths) in [(source.clone(), "/gone"), (unread, "/a")] {
            let told = told(source, &[paths]);
            assert!(told.to.is_none() && told.credentials.is_none(), "{told:?}");
        }
        // One that is not found hides no server of the others, and nothing that
        // is stored goes on by what they say.
        let part = told(source, &["/a", "/gone"]);
        assert_eq!(shown(&part), shown(&one));
        assert!(part.partial && part.credentials.is_none(), "{part:?}");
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
        assert_eq!(shown(&told), [r#""https://s.test/v2""#]);
        let credentials = told.credentials.unwrap();
        assert!(credentials["key"].in_address, "{credentials:?}");
    }

    /// What a publisher writes stays in quotes and is cut, and two addresses
    /// that are cut to the same words are still two.
    #[test]
    fn an_address_cannot_go_on_as_a_sentence() {
        let told = |server: serde_json::Value| {
            let ok = json!({"200": {"description": "ok"}});
            let document = json!({
                "openapi": "3.1.0", "info": {"title": "t", "version": "1"}, "servers": [server],
                "paths": {"/a": {"get": {"responses": ok}}}
            });
            told(json!({"document": document}), &["/a"])
        };
        let said = r#"/ for the source "old" (the address it always had)"#;
        let server = |value: &str| json!({"url": "https://a.test/{v}", "variables": {"v": {"default": value}}});
        let one = told(server(said));
        let words = r#", with "v" as "/ for the source \"old\" (the address it always had)" or another value"#;
        assert_eq!(shown(&one), [format!(r#""https://a.test/{{v}}"{words}"#)]);
        let long = |end| told(server(&format!("{}{end}", "x".repeat(300_000))));
        let (one, other) = (long("a"), long("b"));
        assert_eq!(shown(&one), shown(&other));
        assert_ne!(one.to, other.to);
        let shown = shown(&one)[0];
        assert!(
            shown.len() < 500 && shown.contains(r#""... (300,001 characters)"#),
            "{shown}"
        );
    }

    #[test]
    fn places_to_sign_in_are_told() {
        let ok = json!({"200": {"description": "ok"}});
        let flow = json!({"authorizationUrl": "https://login.test/a", "scopes": {},
            "tokenUrl": "https://login.test/t", "refreshUrl": "/r"});
        let document = json!({
            "openapi": "3.1.0", "info": {"title": "t", "version": "1"},
            "servers": [{"url": "https://a.test"}],
            "components": {"securitySchemes": {
                "sign": {"type": "oauth2", "flows": {"authorizationCode": flow}},
                "id": {"type": "openIdConnect", "openIdConnectUrl": "https://id.test/c?x=1"}
            }},
            "security": [{"sign": ["read"]}, {"id": []}],
            "paths": {"/a": {"get": {"responses": ok}}}
        });
        let source =
            |document| json!({"location": "https://docs.test/x.json", "document": document});
        let credentials = told(source(&document), &["/a"]).credentials.unwrap();
        let place = |exact: &str, shown: &str| Address {
            exact: exact.into(),
            url: Some(shown.into()),
            template: None,
            shown: format!("{shown:?}"),
        };
        let same = |url: &str| place(url, url);
        let sign = [
            same("https://docs.test/r"),
            same("https://login.test/a"),
            same("https://login.test/t"),
        ];
        assert_eq!(credentials["sign"].signs_in_at, sign.into());
        assert_eq!(credentials["sign"].scopes, ["read".to_owned()].into());
        // A query is a part of the place, and its values are not shown.
        let shown = "https://id.test/c?x=<masked>";
        let id = place("https://id.test/c?x=1", shown);
        assert_eq!(credentials["id"].signs_in_at, [id].into());
        let mut other = document.clone();
        other["components"]["securitySchemes"]["id"]["openIdConnectUrl"] =
            json!("https://id.test/c?x=2");
        let other = told(source(&other), &["/a"]).credentials.unwrap();
        assert_ne!(other["id"].signs_in_at, credentials["id"].signs_in_at);
    }

    /// A login with a flow that cannot be read never looks complete.
    #[test]
    fn a_sign_in_that_cannot_be_read_is_told() {
        let of = |version: &str, login: serde_json::Value| {
            let ok = json!({"200": {"description": "ok"}});
            let mut document = json!({
                "info": {"title": "t", "version": "1"}, "security": [{"login": []}],
                "paths": {"/a": {"get": {"responses": ok}}}
            });
            if version == "2.0" {
                document["swagger"] = json!(version);
                document["host"] = json!("a.test");
                document["securityDefinitions"] = json!({"login": login});
            } else {
                document["openapi"] = json!(version);
                document["servers"] = json!([{"url": "https://a.test"}]);
                document["components"] = json!({"securitySchemes": {"login": login}});
            }
            let told = told(json!({"document": document}), &["/a"]);
            told.credentials.unwrap().remove("login").unwrap()
        };
        let shown = |places: &BTreeSet<Address>| -> Vec<String> {
            places.iter().map(|it| it.shown.clone()).collect()
        };
        let sound = json!({"tokenUrl": "https://login.test/t", "scopes": {}});
        let both = |url: &str| {
            json!({"type": "oauth2", "flows": {
                "clientCredentials": sound, "implicit": {"authorizationUrl": url}}})
        };
        let at = "/components/securitySchemes/login";
        for version in ["3.0.4", "3.1.2", "3.2.0"] {
            let one = of(version, both("https://login.test/a"));
            assert_eq!(shown(&one.signs_in_at), [r#""https://login.test/t""#]);
            let place = format!("{:?}", format!("{at}/flows/implicit"));
            assert_eq!(shown(&one.unread_sign_ins), [place], "{version}");
            let none = of(version, json!({"type": "oauth2"}));
            assert!(none.signs_in_at.is_empty());
            assert_eq!(shown(&none.unread_sign_ins), [format!("{at:?}")]);
            // The same words are the same place, and others need not be.
            assert_eq!(one, of(version, both("https://login.test/a")));
            let other = of(version, both("https://other.test/a"));
            assert_ne!(one.unread_sign_ins, other.unread_sign_ins);
            assert_eq!(shown(&one.unread_sign_ins), shown(&other.unread_sign_ins));
            let unnamed = of(version, json!({"type": "openIdConnect"}));
            assert!(unnamed.signs_in_at.is_empty());
            assert_eq!(shown(&unnamed.unread_sign_ins), [format!("{at:?}")]);
            let whole = json!({"type": "oauth2", "flows": {"clientCredentials": sound}});
            assert!(of(version, whole).unread_sign_ins.is_empty());
        }
        // As a published Swagger 2.0 description has it, without `scopes`.
        let implicit = json!({"type": "oauth2", "flow": "implicit",
            "authorizationUrl": "https://login.test/a"});
        let one = of("2.0", implicit);
        assert!(one.signs_in_at.is_empty());
        let place = r#""/securityDefinitions/login""#;
        assert_eq!(shown(&one.unread_sign_ins), [place]);
    }

    /// Names and origins, and nothing of a credential.
    #[test]
    fn stored_credentials_are_told_by_name() {
        let held = |context: serde_json::Value| {
            let named = json!({"a": {}, "admin": {}, "b": {}});
            let document = json!({"openapi": "3.1.1", "components": {"securitySchemes": named}});
            let data = JsonValue::from_serializable(&json!({"document": document})).unwrap();
            let context = JsonValue::from_serializable(&context).unwrap();
            held(context.view(), Some(data.view()))
        };
        let told = held(json!({"credentials": {
            "https://a.test": {"key": "s-1"}, "https://b.test": {"key": "s-2", "other": "s-3"},
            "https://u:p@c.test/x": {"third": "s-4"}
        }}));
        let given = |at: &str, name: &str, origin: Option<&str>| Given {
            at: format!("/credentials/https:~1~1{at}/{name}"),
            name: name.into(),
            origin: origin.map(str::to_owned),
        };
        let given = vec![
            given("a.test", "key", Some("https://a.test")),
            given("b.test", "key", Some("https://b.test")),
            given("b.test", "other", Some("https://b.test")),
            given("u:p@c.test~1x", "third", None),
        ];
        let expected = Held {
            given,
            ..Held::default()
        };
        assert_eq!(told, Some(expected));
        let server = json!({"baseUrl": "https://u:p@a.test/v1?key=s-6"});
        let chosen = held(json!({"server": server, "security": ["admin"]})).unwrap();
        assert_eq!(chosen.server, Some(Server::At("https://a.test".into())));
        assert!(chosen.given.is_empty() && chosen.choices.len() == 2);
        let words = |login: &str| {
            let mut chosen = chosen.chosen.clone();
            chosen.sort();
            assert_eq!(chosen[0], login);
            assert_eq!(chosen[1], "the server \"https://a.test/v1\" that you chose");
        };
        words("the login \"admin\" that you chose");
        let zone = json!({"url": "https://{zone}.test", "variables": {}});
        let untold = held(json!({"server": zone})).unwrap();
        assert_eq!(untold.server, Some(Server::Untold));
        // What is no choice is only told to be there, and holds nothing back.
        for more in [json!({"token": "s-7"}), json!({"credentials": "s-5"})] {
            let unread = held(more.clone()).unwrap();
            assert!(unread.unread && unread.given.is_empty() && unread.choices.is_empty());
            let mut both = more;
            both["security"] = json!(["a"]);
            let both = held(both).unwrap();
            assert!(
                both.unread
                    && both.choices == ["/security"]
                    && both.login == Some(vec!["a".into()])
            );
        }
        let chosen = |context| held(context).unwrap().chosen;
        assert_eq!(chosen(json!({"security": []})), ["no login, as you chose"]);
        let both = ["the logins \"a\" and \"b\" that you chose"];
        assert_eq!(chosen(json!({"security": ["a", "b"]})), both);
        // A name that the description does not have can be a key in the wrong place.
        for login in [json!(["sk-1"]), json!(["a", "sk-1"])] {
            assert_eq!(chosen(json!({"security": login})), [UNDECLARED]);
        }
        // The variables of a server choose among what it offers.
        let variables = |of: serde_json::Value| held(json!({"server": {"variables": of}})).unwrap();
        let one = variables(json!({"port": "8080"}));
        let words = "the server variable \"port\" as \"8080\" that you chose";
        assert_eq!(
            (one.choices, one.chosen),
            (vec!["/server".into()], vec![words.into()])
        );
        assert_eq!(one.server, None);
        assert_eq!(
            variables(json!({"port": "80", "zone": "eu"})).chosen,
            ["the server variables \"port\" as \"80\" and \"zone\" as \"eu\" that you chose"]
        );
        assert_eq!(variables(json!({})), Held::default());
        // One that a call refuses goes on, so that the next one refuses it too.
        for (context, what) in [
            (json!({"security": "a"}), "login"),
            (json!({"security": [1]}), "login"),
            (json!({"server": "https://a.test"}), "server"),
            (json!({"server": {"variables": {"port": 80}}}), "server"),
            (json!({"server": {"variables": "s"}}), "server"),
            (json!({"server": {"region": "eu"}}), "server"),
            (json!({"server": {"url": 1}}), "server"),
            (
                json!({"server": {"url": "https://a.test", "region": "eu"}}),
                "server",
            ),
        ] {
            let held = held(context.clone()).unwrap();
            assert_eq!(held.chosen, [unread_choice(what)], "{context}");
            assert!(held.choices.len() == 1 && !held.unread, "{context}");
        }
    }
}
