//! Check whether a source replacement removed a stored choice of a server or login.
use super::{OpenApi, Value, default_server_url, embedded};
use crate::{
    kinds::{NotOffered, Then},
    text,
};
use openbindings::JsonRef;
use std::collections::{BTreeSet, HashMap};

pub(super) fn check<'a>(old: JsonRef<'a>, new: JsonRef<'a>) -> crate::kinds::KeptContextCheck<'a> {
    let [before, after] = [old, new].map(|data| {
        std::cell::LazyCell::new(move || {
            let base = data
                .get("location")
                .and_then(JsonRef::as_str)
                .and_then(|s| reqwest::Url::parse(&s).ok());
            Some((embedded(data)?, base))
        })
    });
    Box::new(move |context, targets| {
        if context.get("server").is_none() && context.get("security").is_none() {
            return Vec::new();
        }
        let (Some(before), Some(after)) = (before.as_ref(), after.as_ref()) else {
            return Vec::new();
        };
        let [was, is] = targets.map_or([None; 2], |of| of.map(Some));
        let sides = [(before, was), (after, is)];
        [
            removed_server(context, sides),
            removed_login(context, sides),
        ]
        .into_iter()
        .flatten()
        .collect()
    })
}

type Servers = (OpenApi, Option<reqwest::Url>);
/// A version of the description, and the bindings that are of interest in it.
type Side<'a> = (&'a Servers, Option<&'a [JsonRef<'a>]>);

/// Fill supplied variables once. A variable left in the path does not
/// prevent an absolute authority from identifying the credential origin.
pub(super) fn kept_url(server: JsonRef<'_>) -> Option<String> {
    if let Some(base) = server.get("baseUrl") {
        return Some(reqwest::Url::parse(&base.as_str()?).ok()?.to_string());
    }
    let url = server.get("url")?.as_str()?;
    let mut rest: &str = &url;
    let mut expanded = String::new();
    while let Some((literal, tail)) = rest.split_once('{') {
        let (name, after) = tail.split_once('}')?;
        expanded.push_str(literal);
        if let Some(value) = server.get("variables").and_then(|vars| vars.get(name)) {
            expanded.push_str(&value.as_str()?);
        } else {
            expanded.push('{');
            expanded.push_str(name);
            expanded.push('}');
        }
        rest = after;
    }
    expanded.push_str(rest);
    Some(expanded)
}

/// A chosen login that is not offered. ob asks again for one then, and never
/// uses another in its place.
fn removed_login(context: JsonRef<'_>, [was, is]: [Side<'_>; 2]) -> Option<NotOffered> {
    let names = context.get("security")?.elements()?;
    let names: Option<BTreeSet<_>> = names.map(|it| Some(it.as_str()?.into_owned())).collect();
    let chosen = names?;
    let offers = |((description, _), targets): Side<'_>| logins(description, targets);
    let offered = offers(is)?;
    if offered.contains(&chosen) {
        return None;
    }
    let before = offers(was).is_some_and(|offered| offered.contains(&chosen));
    let login = |names: &BTreeSet<String>| match names.is_empty() {
        true => "no login".to_owned(),
        false => {
            let names: Vec<_> = names.iter().map(|name| text::excerpt(name)).collect();
            text::series(&names, "and")
        }
    };
    // The most logins that are named.
    const SOME: usize = 10;
    let mut others: Vec<_> = offered.iter().take(SOME).map(login).collect();
    if others.is_empty() {
        others.push("no login".into());
    }
    if offered.len() > SOME {
        others.push(format!("{} more", text::grouped(offered.len() - SOME)));
    }
    Some(NotOffered {
        said: format!(
            "the kept login is {}, but the new description offers {}",
            login(&chosen),
            text::series(&others, "or")
        ),
        before,
        then: match offered.contains(&BTreeSet::new()) {
            true => Then::NoLogin,
            false => Then::Stops,
        },
    })
}

/// The logins that these bindings can choose among, or any operation.
fn logins(
    description: &OpenApi,
    targets: Option<&[JsonRef<'_>]>,
) -> Option<BTreeSet<BTreeSet<String>>> {
    let operations: Vec<_> = match targets {
        Some(bindings) => (bindings.iter())
            .map(|binding| {
                let path = binding.get("path")?.as_str()?;
                let method = super::binding_method(*binding)?.1;
                description.operation(&path, method).ok()
            })
            .collect::<Option<_>>()?,
        None => description.operations().collect(),
    };
    let mut found = BTreeSet::new();
    for operation in operations {
        let cancellation = dynamic_openapi_client::Cancellation::default();
        let (read, None) = (operation.describe_for_security_selection(&cancellation)).ok()? else {
            return None;
        };
        let names = |needs: Vec<&String>| needs.into_iter().cloned().collect::<BTreeSet<_>>();
        if read.security.is_empty() {
            found.insert(BTreeSet::new());
        }
        found.extend((read.security.iter()).map(|alternative| {
            names(alternative.requirements.iter().map(|it| &it.name).collect())
        }));
    }
    Some(found)
}

fn removed_server(context: JsonRef<'_>, [was, is]: [Side<'_>; 2]) -> Option<NotOffered> {
    let server = context.get("server")?;
    let (field, held) = ["baseUrl", "url"]
        .into_iter()
        .find_map(|field| Some((field, server.get(field)?.as_str()?)))?;
    let offers = |((description, base), targets): Side<'_>| {
        let matches = |url: &str, vars: Option<&Value>| {
            if field == "url" {
                Some(
                    without_slash(url) == without_slash(&held)
                        && admits_variables(vars, server.get("variables")),
                )
            } else {
                matches_base(url, vars, base.as_ref(), &held)
            }
        };
        server_offers(description, targets, matches, |url, _| {
            text::public_url(url).into_owned()
        })
    };
    let before = matches!(offers(was), Some(Offer::Matches));
    let Offer::Others(choices) = offers(is)? else {
        return None;
    };
    // A base URL is the person's own, and no description needs to list it.
    let own = field == "baseUrl";
    if choices.is_empty() || own && !before {
        return None;
    }
    Some(NotOffered {
        said: format!(
            "the kept server.{field} is {}, but the new description offers {}",
            text::public_url(&held),
            choices.into_iter().collect::<Vec<_>>().join(" or ")
        ),
        before,
        then: if own { Then::Stays } else { Then::Stops },
    })
}

enum Offer {
    Matches,
    Others(BTreeSet<String>),
}

/// Return the displayed alternatives when none matches. Unknown declarations
/// cannot establish that the replacement removed a choice.
fn server_offers(
    description: &OpenApi,
    targets: Option<&[JsonRef<'_>]>,
    matches: impl Fn(&str, Option<&Value>) -> Option<bool>,
    display: impl Fn(&str, Option<&Value>) -> String,
) -> Option<Offer> {
    if super::swagger(description) {
        return effective_offers(description, targets, matches, display);
    }
    let root = description.root();
    let inherited = |op: dynamic_openapi_client::Operation| {
        let servers = op.inspect().servers;
        if servers
            .as_ref()
            .is_some_and(|list| list.elements().is_some_and(|items| items.len() == 0))
        {
            // Empty lists defer to the Path Item, then the description.
            let item = root.get("paths")?.get(op.path())?.get("servers");
            item.filter(|list| list.elements().is_none_or(|items| items.len() != 0))
                .or_else(|| root.get("servers"))
        } else {
            servers
        }
    };
    let mut lists: Vec<_> = match targets {
        Some(bindings) => bindings
            .iter()
            .filter_map(|binding| {
                let path = binding.get("path")?.as_str()?;
                let method = super::binding_method(*binding)?.1;
                Some(inherited(description.operation(&path, method).ok()?))
            })
            .collect(),
        None => description.operations().map(inherited).collect(),
    };
    if targets.is_none() && lists.is_empty() {
        lists.push(description.root().get("servers"));
    }
    let mut seen = std::collections::HashSet::new();
    let mut alternatives = BTreeSet::new();
    for list in lists {
        // Operations often inherit the same list. Read and match it once.
        if !seen.insert(
            list.as_ref()
                .map(|v| (v.source_context().id, v.location().start)),
        ) {
            continue;
        }
        let servers = match list.as_ref() {
            Some(list) => Some(list.elements()?),
            None => None,
        };
        if servers.as_ref().is_none_or(|items| items.len() == 0) {
            if matches("/", None)? {
                return Some(Offer::Matches);
            }
            alternatives.insert(display("/", None));
        }
        for server in servers.into_iter().flatten() {
            let url = server.get("url")?;
            let url = url.as_str()?;
            let variables = server.get("variables");
            if matches(url, variables.as_ref())? {
                return Some(Offer::Matches);
            }
            alternatives.insert(display(url, variables.as_ref()));
        }
    }
    Some(Offer::Others(alternatives))
}

/// A Swagger 2.0 operation's servers as the client derives them, each from
/// that operation's own schemes or the document's, host and basePath. Only
/// the targeted operations count, and one the client cannot place leaves
/// the replacement unjudged. So does finding no server at all, such as when
/// the description has none of the targets: that is not a removed choice.
fn effective_offers(
    description: &OpenApi,
    targets: Option<&[JsonRef<'_>]>,
    matches: impl Fn(&str, Option<&Value>) -> Option<bool>,
    display: impl Fn(&str, Option<&Value>) -> String,
) -> Option<Offer> {
    let operations: Vec<_> = match targets {
        Some(bindings) => bindings
            .iter()
            .filter_map(|binding| {
                let path = binding.get("path")?.as_str()?;
                let method = super::binding_method(*binding)?.1;
                description.operation(&path, method).ok()
            })
            .collect(),
        None => description.operations().collect(),
    };
    let mut alternatives = BTreeSet::new();
    for operation in operations {
        for server in operation.servers().ok()? {
            if matches(&server.url, None)? {
                return Some(Offer::Matches);
            }
            alternatives.insert(display(&server.url, None));
        }
    }
    (!alternatives.is_empty()).then_some(Offer::Others(alternatives))
}

fn without_slash(url: &str) -> &str {
    url.strip_suffix('/').unwrap_or(url)
}

fn admits_variables(declared: Option<&Value>, supplied: Option<JsonRef<'_>>) -> bool {
    supplied
        .into_iter()
        .flat_map(|s| s.members().into_iter().flatten())
        .all(|member| {
            let variable = member.name.as_str().and_then(|name| declared?.get(&name));
            variable.is_some_and(|v| {
                v.get("enum").is_none_or(|values| {
                    let supplied = member.value.as_str();
                    values.elements().is_some_and(|mut values| {
                        values.any(|value| value.as_str() == supplied.as_deref())
                    })
                })
            })
        })
}

fn matches_base(
    url: &str,
    variables: Option<&Value>,
    base: Option<&reqwest::Url>,
    held: &str,
) -> Option<bool> {
    let held = reqwest::Url::parse(held).ok()?;
    if !matches!(held.scheme(), "http" | "https")
        || !held.username().is_empty()
        || held.password().is_some()
        || held.query().is_some()
        || held.fragment().is_some()
    {
        return Some(false);
    }
    let target = without_slash(held.as_str());
    let defaults = default_server_url(url.to_owned(), variables);
    if reqwest::Url::options()
        .base_url(base)
        .parse(&defaults)
        .is_ok_and(|u| without_slash(u.as_str()) == target)
    {
        return Some(true);
    }
    if !url.contains('{') {
        return Some(false);
    }

    // Resolve a relative template's literal directory without passing its
    // variable names to a URL parser (which would escape the braces).
    let absolute = if url.contains("://") {
        url.to_owned()
    } else if url.starts_with("//") {
        match base {
            Some(base) => format!("{}:{url}", base.scheme()),
            None => return Some(false),
        }
    } else {
        let Some(base) = base else { return Some(false) };
        let prefix = url.split_once('{')?.0;
        let directory = prefix.rfind('/').map_or(0, |at| at + 1);
        let base = base
            .join(if directory == 0 {
                "."
            } else {
                &url[..directory]
            })
            .ok()?;
        format!("{base}{}", &url[directory..])
    };
    // Match the template directly. Enumerating its expansions would grow
    // with the product of the enum sizes. Repeated names take one value.
    let (_, host_path) = absolute.split_once("://")?;
    let path_at = absolute.len() - host_path.len() + host_path.find('/').unwrap_or(host_path.len());
    let (origin, path) = absolute.split_at(path_at);
    let mut pattern = String::from(r"\A(?i:");
    let mut names = HashMap::new();
    append_template(&mut pattern, origin, variables, &mut names)?;
    pattern.push(')');
    append_template(&mut pattern, path, variables, &mut names)?;
    pattern.push_str(r"\z");
    let pattern = fancy_regex::Regex::new(&pattern).ok()?;
    let matches = |target: &str| {
        if !target.ends_with('/') && pattern.is_match(target).ok()? {
            return Some(true);
        }
        pattern.is_match(&format!("{target}/")).ok()
    };
    if matches(target)? {
        return Some(true);
    }
    // The URL parser omits the scheme's default port. A template may
    // have written it explicitly or supplied it through a variable.
    if held.port().is_none()
        && let Some(port) = held.port_or_known_default()
    {
        let host = &held[..url::Position::BeforePort];
        let path = without_slash(&held[url::Position::BeforePath..]);
        return matches(&format!("{host}:{port}{path}"));
    }
    Some(false)
}

fn append_template<'a>(
    pattern: &mut String,
    mut rest: &'a str,
    variables: Option<&Value>,
    names: &mut HashMap<&'a str, usize>,
) -> Option<()> {
    while let Some((literal, tail)) = rest.split_once('{') {
        pattern.push_str(&fancy_regex::escape(literal));
        let (name, tail) = tail.split_once('}')?;
        let next = names.len();
        match names.entry(name) {
            std::collections::hash_map::Entry::Occupied(entry) => {
                pattern.push_str(&format!(r"\k<v{}>", entry.get()));
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(next);
                let variable = variables?.get(name)?;
                pattern.push_str(&format!("(?<v{next}>"));
                if let Some(values) = variable.get("enum") {
                    let choices = values
                        .elements()?
                        .map(|v| Some(fancy_regex::escape(v.as_str()?).into_owned()))
                        .collect::<Option<Vec<_>>>()?;
                    if choices.is_empty() {
                        return None;
                    }
                    pattern.push_str(&choices.join("|"));
                } else {
                    pattern.push_str(".*");
                }
                pattern.push(')');
            }
        }
        rest = tail;
    }
    pattern.push_str(&fancy_regex::escape(rest));
    Some(())
}

#[test]
fn kept_server_warns_only_for_a_choice_the_replacement_removed() {
    use super::{DescriptionReader, Reader};
    use openbindings::JsonValue;
    use serde_json::json;
    let note = |old, new, server| {
        let data = |version, servers| {
            JsonValue::from_serializable(&json!({
            "location":"https://spec.example/schema.json",
            "document":{"openapi":"3.1.1","info":{"title":"Example","version":version},
                "servers":[servers],"paths":{"/read":{"get":{"responses":{"200":{"description":"ok"}}}}}}
        })).unwrap()
        };
        let before = data("1", old);
        let after = data("2", new);
        let context = JsonValue::from_serializable(&json!({"server":server})).unwrap();
        Reader
            .kept_context_check(before.view(), after.view())
            .unwrap()(context.view(), None)
        .into_iter()
        .find(|note| note.before)
        .map(|note| note.said)
    };
    let url = |value| json!({"url":value});
    let api = url("https://api.example/v1");
    let held = json!({"baseUrl":"https://api.example/v1"});
    assert_eq!(
        note(api.clone(), url("https://api.example/v1/"), held.clone()),
        None
    );
    assert_eq!(
        note(
            api.clone(),
            api.clone(),
            json!({"baseUrl":"http://localhost:4010"})
        ),
        None
    );
    let template = json!({"url":"https://{region}.example", "variables":{"region":{"default":"us","enum":["us","eu"]}}});
    let eu = json!({"baseUrl":"https://eu.example"});
    assert_eq!(
        note(url("https://eu.example"), template.clone(), eu.clone()),
        None
    );
    assert_eq!(note(template.clone(), template.clone(), eu.clone()), None);
    let removed = json!({"url":"https://{zone}.example", "variables":{"zone":{"default":"uk","enum":["uk"]}}});
    assert_eq!(
        note(template.clone(), removed.clone(), eu).as_deref(),
        Some(
            "the kept server.baseUrl is https://eu.example, but the new description offers https://{zone}.example"
        )
    );
    assert_eq!(
        note(
            template,
            removed,
            json!({"baseUrl":"https://other.example"})
        ),
        None
    );
    assert_eq!(
        note(api.clone(), url("https://api.example/v1//"), held).as_deref(),
        Some(
            "the kept server.baseUrl is https://api.example/v1, but the new description offers https://api.example/v1//"
        )
    );
    let old = json!({"url":"https://{region}.example", "variables":{"region":{"default":"us","enum":["us","eu"]}}});
    let new = json!({"url":"https://{region}.example", "variables":{"region":{"default":"us","enum":["us"]}}});
    assert!(note(old.clone(), new, json!({"baseUrl":"https://eu.example"})).is_some());
    assert!(
        note(
            old,
            api.clone(),
            json!({"url":"https://{region}.example","variables":{"region":"eu"}})
        )
        .is_some()
    );
    let repeated = json!({"url":"/{name}/{name}", "variables":{"name":{"default":"uk"}}});
    assert!(
        note(
            repeated.clone(),
            api.clone(),
            json!({"baseUrl":"https://spec.example/eu/eu"})
        )
        .is_some()
    );
    assert_eq!(
        note(
            repeated,
            api,
            json!({"baseUrl":"https://spec.example/eu/us"})
        ),
        None
    );
}

/// A Swagger 2.0 replacement is judged by each operation's servers as the
/// client derives them, never a servers member, and a choice stored for one
/// operation only by that operation's own schemes.
#[test]
fn a_swagger_kept_choice_follows_each_operations_destination() {
    use super::{DescriptionReader, Reader};
    use openbindings::JsonValue;
    use serde_json::json;
    let data = |host: &str, write: &str| {
        JsonValue::from_serializable(&json!({
            "location":"https://spec.example/swagger.json",
            "document":{"swagger":"2.0","info":{"title":"Example","version":"1"},
                "host":host,"basePath":"/v1","schemes":["https"],
                "servers":[{"url":"https://a.example/v1"}],
                "paths":{"/read":{"get":{"responses":{"200":{"description":"ok"}}}},
                    "/write":{"post":{"schemes":[write],"responses":{"200":{"description":"ok"}}}}}}
        }))
        .unwrap()
    };
    let warnings = |old: &JsonValue,
                    new: &JsonValue,
                    context: serde_json::Value,
                    target: Option<(&str, &str)>| {
        let context = JsonValue::from_serializable(&context).unwrap();
        let binding = target.map(|(path, method)| {
            JsonValue::from_serializable(&json!({"path":path,"method":method})).unwrap()
        });
        let targets: Vec<_> = binding.iter().map(JsonValue::view).collect();
        Reader.kept_context_check(old.view(), new.view()).unwrap()(
            context.view(),
            binding.as_ref().map(|_| [&targets[..]; 2]),
        )
        .into_iter()
        .map(|note| {
            // The person's own address stays in use.
            assert_eq!((note.before, note.then), (true, Then::Stays));
            note.said
        })
        .collect::<Vec<_>>()
    };
    let before = data("a.example", "https");
    let server = json!({"server":{"baseUrl":"https://a.example/v1"}});
    assert!(warnings(&before, &data("a.example", "https"), server.clone(), None).is_empty());
    // The host moved, though the servers member, which 2.0 does not read, did not.
    let moved = warnings(&before, &data("b.example", "https"), server, None);
    assert!(
        moved.iter().any(|w| w.starts_with(
            "the kept server.baseUrl is https://a.example/v1, but the new description offers "
        ) && w.contains("b.example")),
        "{moved:?}"
    );
    // Only /write moved to http, which says nothing of another operation.
    let server = json!({"server":{"baseUrl":"https://a.example/v1"}});
    let after = data("a.example", "http");
    let read = warnings(&before, &after, server.clone(), Some(("/read", "get")));
    assert!(read.is_empty(), "{read:?}");
    let write = warnings(&before, &after, server, Some(("/write", "post")));
    assert!(
        write.iter().any(|w| w.contains("http://a.example")),
        "{write:?}"
    );
}

/// A login that is gone is told, for all of the source or for one operation.
#[test]
fn a_kept_login_that_is_not_offered_is_told() {
    use super::{DescriptionReader, Reader};
    use openbindings::JsonValue;
    use serde_json::json;
    let data = |security: serde_json::Value| {
        let ok = json!({"200": {"description": "ok"}});
        let key = json!({"type": "apiKey", "in": "header", "name": "X-Key"});
        JsonValue::from_serializable(&json!({"document": {
            "openapi": "3.1.1", "info": {"title": "t", "version": "1"},
            "components": {"securitySchemes": {"admin": key, "user": key}},
            "paths": {
                "/a": {"get": {"responses": ok, "security": security}},
                "/b": {"get": {"responses": ok, "security": [{"admin": []}]}}
            }
        }}))
        .unwrap()
    };
    let (user, admin) = (json!([{"user": []}]), json!([{"admin": []}]));
    let note = |old: &serde_json::Value, new: &serde_json::Value, chosen: &str, all: bool| {
        let (old, new) = (data(old.clone()), data(new.clone()));
        let context = JsonValue::from_serializable(&json!({"security": [chosen]})).unwrap();
        let binding = JsonValue::from_serializable(&json!({"path": "/a", "method": "get"}));
        let binding = binding.unwrap();
        let targets = [binding.view()];
        let check = Reader.kept_context_check(old.view(), new.view()).unwrap();
        check(context.view(), (!all).then_some([&targets[..]; 2])).pop()
    };
    let gone = NotOffered {
        said: "the kept login is \"user\", but the new description offers \"admin\"".into(),
        before: true,
        then: Then::Stops,
    };
    assert_eq!(note(&user, &admin, "user", true).as_ref(), Some(&gone));
    assert_eq!(note(&user, &admin, "user", false).as_ref(), Some(&gone));
    // Another operation still takes this one.
    assert_eq!(note(&admin, &user, "admin", true), None);
    assert!(note(&admin, &user, "admin", false).is_some());
    let none = note(&user, &json!([{}]), "user", false).unwrap();
    assert!(none.said.ends_with("offers no login"), "{none:?}");
    assert_eq!(none.then, Then::NoLogin);
    // One that was not offered before is the person's own, and stops as well.
    let own = note(&admin, &admin, "user", false).unwrap();
    assert_eq!((own.before, own.then), (false, Then::Stops));
}

/// A Swagger 2.0 target the description lacks offers no servers to judge,
/// which leaves the replacement unjudged rather than offering nothing.
#[test]
fn a_swagger_target_the_description_lacks_is_unjudged() {
    use openbindings::JsonValue;
    use serde_json::json;
    let data = JsonValue::from_serializable(&json!({
        "location":"https://spec.example/swagger.json",
        "document":{"swagger":"2.0","info":{"title":"Example","version":"1"},
            "host":"a.example","schemes":["https"],
            "paths":{"/read":{"get":{"responses":{"200":{"description":"ok"}}}}}}
    }))
    .unwrap();
    let description = embedded(data.view()).unwrap();
    let offers = |path: &str| {
        let binding = JsonValue::from_serializable(&json!({"path":path,"method":"get"})).unwrap();
        server_offers(
            &description,
            Some(&[binding.view()][..]),
            |_, _| Some(false),
            |url, _| url.to_owned(),
        )
    };
    assert!(matches!(offers("/read"), Some(Offer::Others(choices)) if !choices.is_empty()));
    assert!(offers("/gone").is_none());
    let none = server_offers(
        &description,
        Some(&[][..]),
        |_, _| Some(false),
        |url, _| url.to_owned(),
    );
    assert!(none.is_none());
}
