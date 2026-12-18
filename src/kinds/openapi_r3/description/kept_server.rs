//! Check whether a source replacement removed a stored server choice.
use super::{OpenApi, Value, default_server_url, embedded};
use crate::text;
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
        let mut warnings = Vec::new();
        if context.get("server").is_none() && context.get("credentials").is_none() {
            return warnings;
        }
        let Some(after) = after.as_ref() else {
            return warnings;
        };
        if let Some(note) = removed_server(context, targets, before.as_ref(), after) {
            warnings.push(note);
        }
        let kept = context.get("server").and_then(kept_url);
        for member in context
            .get("credentials")
            .and_then(JsonRef::members)
            .into_iter()
            .flatten()
        {
            let Some(origin) = member.name.as_str() else {
                continue;
            };
            // OA31-129 compares the exact canonical origin. Other member
            // names cannot establish a destination and may contain userinfo.
            if !url::Url::parse(&origin).is_ok_and(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.origin().ascii_serialization() == *origin
            }) {
                continue;
            }
            let kept_matches = |servers: &Servers| {
                kept.as_ref().is_some_and(|url| {
                    matches_origin(url, None, servers.1.as_ref(), &origin) == Some(true)
                })
            };
            if kept_matches(after) {
                continue;
            }
            let offers = |(description, base): &Servers| {
                server_offers(
                    description,
                    targets,
                    |url, vars| matches_origin(url, vars, base.as_ref(), &origin),
                    |url, vars| {
                        let expanded = default_server_url(url.to_owned(), vars);
                        reqwest::Url::options()
                            .base_url(base.as_ref())
                            .parse(&expanded)
                            .ok()
                            .map(|url| url.origin())
                            .filter(url::Origin::is_tuple)
                            .map(|origin| origin.ascii_serialization())
                            .unwrap_or_default()
                    },
                )
            };
            if let Some(Offer::Others(mut choices)) = offers(after)
                && !choices.is_empty()
                && (before.as_ref().is_some_and(kept_matches)
                    || matches!(before.as_ref().and_then(offers), Some(Offer::Matches)))
            {
                choices.remove("");
                let offered = if choices.is_empty() {
                    "no matching origin".to_owned()
                } else {
                    choices.into_iter().collect::<Vec<_>>().join(" or ")
                };
                let member = super::super::explanation::pointer_key(&origin);
                warnings.push(format!("the kept credentials name the origin {origin}, but the new description offers {offered}. Review /credentials/{member}"));
            }
        }
        warnings
    })
}

type Servers = (OpenApi, Option<reqwest::Url>);

/// Fill supplied variables once. A variable left in the path does not
/// prevent an absolute authority from identifying the credential origin.
fn kept_url(server: JsonRef<'_>) -> Option<String> {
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

fn removed_server(
    context: JsonRef<'_>,
    targets: Option<&[JsonRef<'_>]>,
    before: Option<&Servers>,
    after: &Servers,
) -> Option<String> {
    let server = context.get("server")?;
    let (field, held) = ["baseUrl", "url"]
        .into_iter()
        .find_map(|field| Some((field, server.get(field)?.as_str()?)))?;
    let offers = |(description, base): &Servers| {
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
    if !matches!(offers(before?)?, Offer::Matches) {
        return None;
    }
    let Offer::Others(choices) = offers(after)? else {
        return None;
    };
    if choices.is_empty() {
        return None;
    }
    Some(format!(
        "the kept server.{field} is {}, but the new description offers {}",
        text::public_url(&held),
        choices.into_iter().collect::<Vec<_>>().join(" or ")
    ))
}

fn matches_origin(
    url: &str,
    variables: Option<&Value>,
    base: Option<&reqwest::Url>,
    held: &str,
) -> Option<bool> {
    // Paths and their template variables do not change an origin.
    if !url.contains('{') {
        let resolved = reqwest::Url::options().base_url(base).parse(url).ok()?;
        return Some(resolved.origin().ascii_serialization() == held);
    }
    if let Some((scheme, rest)) = url.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next()?;
        return matches_base(&format!("{scheme}://{authority}"), variables, None, held);
    }
    if let Some(rest) = url.strip_prefix("//") {
        let authority = rest.split(['/', '?', '#']).next()?;
        return matches_base(
            &format!("{}://{authority}", base?.scheme()),
            variables,
            None,
            held,
        );
    }
    // A variable at the beginning could expand to an absolute URL.
    if url.starts_with('{') {
        return None;
    }
    Some(base?.origin().ascii_serialization() == held)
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
        .next()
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
