//! Check whether a source replacement removed a stored choice of a server or login.
use super::{OpenApi, Value, default_server_url, embedded};
use crate::{
    kinds::{KeptContext, LeadsTo, NotOffered, Then},
    text,
};
use dynamic_openapi_client::{Operation, inspect::ServerDescription};
use openbindings::JsonRef;
#[cfg(test)]
use std::collections::BTreeMap;
use std::collections::{BTreeSet, HashMap, HashSet};

pub(super) fn check<'a>(old: JsonRef<'a>, new: JsonRef<'a>) -> crate::kinds::KeptContextCheck<'a> {
    let [before, after] = [old, new].map(|data| {
        std::cell::LazyCell::new(move || Some((embedded(data)?, super::servers::base(data))))
    });
    Box::new(move |asked| {
        let context = asked.contexts[1];
        if context.get("server").is_none() && context.get("security").is_none() {
            return Vec::new();
        }
        let (Some(before), Some(after)) = (before.as_ref(), after.as_ref()) else {
            return Vec::new();
        };
        let [was, is] = asked.targets.map_or([None; 2], |of| of.map(Some));
        let sides = [(before, was), (after, is)];
        [
            removed_variables(context, sides),
            removed_server(context, sides),
            removed_login(asked, sides),
        ]
        .into_iter()
        .flatten()
        .collect()
    })
}

type Servers = (OpenApi, Option<reqwest::Url>);
/// A version of the description, and the bindings that are of interest in it.
type Side<'a> = (&'a Servers, Option<&'a [JsonRef<'a>]>);

/// The names and values of server variables.
type Variables = Vec<(String, String)>;
fn variables(value: JsonRef<'_>) -> Option<Variables> {
    let member = |member: openbindings::JsonMember<'_>| {
        let (name, value) = (member.name.as_str()?, member.value.as_str()?);
        Some((name.into_owned(), value.into_owned()))
    };
    value.members()?.map(member).collect()
}
/// The variables of a server that is chosen by them alone, so that its URL is
/// what the description says. None where a URL is given, or it is not read.
pub(super) fn kept_variables(server: JsonRef<'_>) -> Option<Variables> {
    let mut members = server.members()?;
    match (members.next(), members.next()) {
        (None, _) => Some(vec![]),
        (Some(one), None) if one.name.as_str().as_deref() == Some("variables") => {
            variables(one.value)
        }
        _ => None,
    }
}
pub(super) fn said_variables(all: &[(String, String)]) -> String {
    let said = |(name, value): &(String, String)| {
        format!("{} as {}", text::excerpt(name), text::excerpt(value))
    };
    let all: Vec<_> = all.iter().map(said).collect();
    let what = if all.len() == 1 {
        "variable"
    } else {
        "variables"
    };
    format!("the server {what} {}", text::series(&all, "and"))
}

/// Fill supplied variables once. A variable left in the path does not
/// prevent an absolute authority from identifying the credential origin.
pub(super) fn kept_url(server: JsonRef<'_>) -> Option<String> {
    let mut members = server.members()?;
    let alone = members.len() == 1;
    let is_read = members.all(|member| match member.name.as_str().as_deref() {
        Some("url") => true,
        Some("variables") => variables(member.value).is_some(),
        Some("baseUrl") => alone,
        _ => false,
    });
    if !is_read {
        return None;
    }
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
fn removed_login(asked: KeptContext<'_>, [was, is]: [Side<'_>; 2]) -> Option<NotOffered> {
    let [held, context] = asked.contexts;
    let names = context.get("security")?.elements()?;
    let names: Option<BTreeSet<_>> = names.map(|it| Some(it.as_str()?.into_owned())).collect();
    let chosen = names?;
    let offers = |((description, _), targets): Side<'_>| logins(description, targets);
    // What a call does. None where the login is offered.
    let then = |context: JsonRef<'_>, offered: &Logins, side: Side<'_>| {
        let without = !asked.own && without_login(context, offered) && can_be_anonymous(side);
        (!offered.contains(&chosen)).then_some(match without {
            true => Then::NoLogin,
            false => Then::Stops,
        })
    };
    let offered = offers(is)?;
    let now = then(context, &offered, is)?;
    let before = is_new(was.1) || offers(was).is_some_and(|it| then(held, &it, was) != Some(now));
    let all = [&chosen].into_iter().chain(&offered).flatten();
    let alike = text::Alike::logins(all.map(String::as_str));
    let login = |names: &BTreeSet<String>| match names.is_empty() {
        true => "no login".to_owned(),
        false => {
            let names: Vec<_> = (names.iter())
                .map(|name| super::reach::excerpt(name, &alike))
                .collect();
            text::series(&names, "and")
        }
    };
    // Another name can be a key stored in the wrong place, so it is not shown.
    let kept = match chosen.is_subset(&super::super::login_names(&was.0.0)) {
        true => login(&chosen),
        false => "one that the API description does not declare".into(),
    };
    let others = match offered.is_empty() {
        true => "no login".into(),
        false => some_of(offered.iter().map(login)),
    };
    Some(NotOffered {
        said: format!("the kept login is {kept}, but the new description offers {others}"),
        before,
        then: now,
    })
}
/// Whether one of these operations takes a call without a login, as far as its
/// parameters go. Not where a login can fill one that needs a value: whether the
/// input does is for the call to see, and it stops at the lost choice before.
fn can_be_anonymous(((description, _), targets): Side<'_>) -> bool {
    let can = |(operation, data): (Operation, Option<JsonRef<'_>>)| {
        super::super::keys::awaited(&operation, data).is_empty()
            && logins_of(&operation).is_some_and(|it| it.contains(&BTreeSet::new()))
    };
    match targets {
        Some(bindings) => (bindings.iter())
            .filter_map(|data| Some((super::reach::called(description, *data)?, Some(*data))))
            .any(can),
        None => description
            .operations()
            .any(|operation| can((operation, None))),
    }
}
/// Whether no call used the source before for what is asked about.
fn is_new(targets: Option<&[JsonRef<'_>]>) -> bool {
    targets.is_some_and(<[_]>::is_empty)
}

/// The logins that operations offer, each by its schemes. None of them is none.
pub(in crate::kinds::openapi_r3) type Logins = BTreeSet<BTreeSet<String>>;

/// Whether a call goes on without a login where the one that a person chose is
/// not among the `offered`. It does where none is needed, and `context` holds
/// nothing for another one: holding a part of one is no choice of it, and no
/// choice against it either, so then a person chooses again.
///
/// This is the policy of ob as a host, and no rule of the kind. Calls and reviews
/// both ask here. Where nothing was chosen, it has no say, and the kind elects.
pub(in crate::kinds::openapi_r3) fn without_login(context: JsonRef<'_>, offered: &Logins) -> bool {
    let origins = context.get("credentials").and_then(JsonRef::members);
    let mut held = (origins.into_iter().flatten())
        .flat_map(|origin| origin.value.members().into_iter().flatten())
        .map(|credential| credential.name.as_str());
    let of_one = |name: &str| offered.iter().any(|login| login.contains(name));
    offered.contains(&BTreeSet::new()) && !held.any(|name| name.is_none_or(|name| of_one(&name)))
}

/// The logins that these bindings can choose among, or any operation.
fn logins(description: &OpenApi, targets: Option<&[JsonRef<'_>]>) -> Option<Logins> {
    let mut found = BTreeSet::new();
    for operation in operations(description, targets)? {
        found.extend(logins_of(&operation)?);
    }
    Some(found)
}
/// The operations of these bindings, or all. None where one is not found.
fn operations(description: &OpenApi, targets: Option<&[JsonRef<'_>]>) -> Option<Vec<Operation>> {
    match targets {
        Some(bindings) => (bindings.iter())
            .map(|binding| super::reach::called(description, *binding))
            .collect(),
        None => Some(description.operations().collect()),
    }
}
/// The logins of one operation. None where a part of them cannot be read.
pub(in crate::kinds::openapi_r3) fn logins_of(operation: &Operation) -> Option<Logins> {
    let cancellation = dynamic_openapi_client::Cancellation::default();
    let (read, None) = (operation.describe_for_security_selection(&cancellation)).ok()? else {
        return None;
    };
    if read.security.is_empty() {
        return Some([BTreeSet::new()].into());
    }
    let names = |of: &dynamic_openapi_client::inspect::SecurityAlternative| {
        (of.requirements.iter()).map(|it| it.name.clone()).collect()
    };
    Some(read.security.iter().map(names).collect())
}

fn removed_server(context: JsonRef<'_>, [was, is]: [Side<'_>; 2]) -> Option<NotOffered> {
    let server = context.get("server")?;
    let (field, held) = ["baseUrl", "url"]
        .into_iter()
        .find_map(|field| Some((field, server.get(field)?.as_str()?)))?;
    let offers = |side: Side<'_>| {
        let base = &side.0.1;
        let matches = |url: &str, vars: Option<&Value>| {
            if field == "url" {
                Some(
                    // As a call compares them: with a slash more, it is another one.
                    *url == *held && admits_variables(vars, server.get("variables")),
                )
            } else {
                matches_base(url, vars, base.as_ref(), &held)
            }
        };
        server_offers(side, matches, |url, _| text::public_url(url).into_owned())
    };
    let before = is_new(was.1) || matches!(offers(was), Some(Offer::Matches));
    let Offer::Others(choices) = offers(is)? else {
        return None;
    };
    // A base URL is the person's own, and no description needs to list it.
    let own = field == "baseUrl";
    if choices.is_empty() || own && !before {
        return None;
    }
    // The address is still there, so what is gone is a value for it.
    let chosen = (server.get("variables").and_then(variables)).filter(|all| !all.is_empty());
    let of_value = chosen.filter(|_| field == "url").and_then(|chosen| {
        let now = listed(is)?;
        let now = now.iter().flat_map(|it| &it.0);
        let same: Vec<_> = now.filter(|server| server.url == *held).collect();
        (!same.is_empty()).then(|| none_takes(&same, &chosen))
    });
    let said = of_value.unwrap_or_else(|| {
        format!(
            "the kept server.{field} is {}, but the new description offers {}",
            text::public_url(&held),
            choices.into_iter().collect::<Vec<_>>().join(" or ")
        )
    });
    Some(NotOffered {
        said,
        before,
        then: if own { Then::Stays } else { Then::Stops },
    })
}

/// What a call does with server variables that a person chose, and no URL.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Filled {
    /// It goes to the server that they lead to.
    Goes,
    /// Several servers take them, so a person chooses one.
    Asks,
    /// No server that a call can use takes them.
    Refused,
    /// The only server takes them, and its URL has no place for one. A kind would
    /// go there all the same, and ob stops, as the choice has no effect.
    Unused,
}
fn filled(servers: &Listed<'_>, chosen: &[(String, String)]) -> Filled {
    // Where only one of several takes them, the choice leads to that one.
    match servers.taking(chosen)[..] {
        [] => Filled::Refused,
        [one] if chosen.iter().all(|(name, _)| is_used(one, name)) => Filled::Goes,
        [_] => Filled::Unused,
        _ => Filled::Asks,
    }
}
/// The servers of an operation, and the address that a relative one is read from.
struct Listed<'a>(Vec<ServerDescription>, Option<&'a reqwest::Url>);
impl<'a> Listed<'a> {
    /// There is no other way to list them, for a call as for a review.
    fn of(
        description: &OpenApi,
        operation: &Operation,
        base: Option<&'a reqwest::Url>,
    ) -> Option<Self> {
        Some(Self(super::servers::of(description, operation)?, base))
    }
    /// Those that a call can use with these variables, each address once.
    fn taking(&self, chosen: &[(String, String)]) -> Vec<&ServerDescription> {
        let mut found: Vec<&ServerDescription> = vec![];
        for server in &self.0 {
            if (chosen.iter()).all(|(name, value)| takes(server, name, value) == Some(true))
                && self.is_usable(server, chosen)
                && !found.iter().any(|it| it.url == server.url)
            {
                found.push(server);
            }
        }
        found
    }
    /// Whether a call can go there at all: an http or https address, whose
    /// variables are declared, and which is not listed twice in different ways.
    fn is_usable(&self, server: &ServerDescription, chosen: &[(String, String)]) -> bool {
        let variables = server.variables.as_ref();
        let mut with_chosen = server.url.clone();
        for (name, value) in chosen {
            with_chosen = with_chosen.replace(&format!("{{{name}}}"), value);
        }
        let by_default = default_server_url(server.url.clone(), variables);
        let reaches = |address: &str| {
            let address = match reqwest::Url::parse(address) {
                Err(url::ParseError::RelativeUrlWithoutBase) => self.1?.join(address).ok()?,
                address => address.ok()?,
            };
            let is_plain = address.query().is_none()
                && address.fragment().is_none()
                && address.username().is_empty()
                && address.password().is_none();
            (is_plain && matches!(address.scheme(), "http" | "https")).then_some(())
        };
        let is_same = |other: Option<&Value>| match (other, variables) {
            (Some(one), Some(other)) => {
                let read = |it: &Value| openbindings::JsonValue::parse(it.raw()).ok();
                read(one)
                    .zip(read(other))
                    .is_some_and(|(a, b)| a.semantic_eq(&b) == Some(true))
            }
            (one, other) => one.is_none() && other.is_none(),
        };
        (self.0.iter())
            .filter(|other| other.url == server.url)
            .all(|other| is_same(other.variables.as_ref()))
            && !by_default.contains(['{', '}'])
            && [by_default, default_server_url(with_chosen, variables)]
                .iter()
                .any(|address| reaches(address).is_some())
    }
}
fn is_used(server: &ServerDescription, name: &str) -> bool {
    server.url.contains(&format!("{{{name}}}"))
}
/// The server variables in `context` that a person chose and that change nothing
/// of where this binding's call goes.
///
/// A call goes to the only server without a question, so there this does not ask
/// whether that server can be used. Among several, [left_out] has the last word.
pub(in crate::kinds::openapi_r3) fn unused_choice(
    binding: &openbindings::Binding,
    context: &openbindings::JsonValue,
) -> Option<String> {
    let chosen = kept_variables(context.get("server")?).filter(|all| !all.is_empty())?;
    let base = super::servers::base(binding.source().data()?.view());
    let (description, operation) = super::bound(binding)?;
    let servers = Listed::of(&description, &operation, base.as_ref())?;
    let first = servers.0.first()?;
    let to = match servers.0.iter().all(|other| other.url == first.url) {
        true => first,
        false => match servers.taking(&chosen)[..] {
            [one] => one,
            _ => return None,
        },
    };
    // A variable that it does not declare is refused, and by its name.
    let is_idle =
        |(name, value): &(String, String)| takes(to, name, value).is_some() && !is_used(to, name);
    let idle: Vec<_> = chosen.into_iter().filter(is_idle).collect();
    (!idle.is_empty()).then(|| said_variables(&idle))
}
/// The servers that this binding's call can go to with `context`. Empty where ob cannot
/// tell, or does not know the operation.
pub(in crate::kinds::openapi_r3) fn leads_to(
    binding: &openbindings::Binding,
    context: Option<&openbindings::JsonValue>,
) -> Vec<LeadsTo> {
    let led = || {
        let base = super::servers::base(binding.source().data()?.view());
        let (description, operation) = super::bound(binding)?;
        let servers = Listed::of(&description, &operation, base.as_ref())?;
        let first = servers.0.first()?;
        let expanded = |url: &str, chosen: &[(String, String)], variables: Option<&Value>| {
            let mut url = url.to_owned();
            for (name, value) in chosen {
                url = url.replace(&format!("{{{name}}}"), value);
            }
            let url = default_server_url(url, variables);
            let whole = !url.contains(['{', '}']);
            let url = reqwest::Url::options().base_url(base.as_ref()).parse(&url);
            url.ok().filter(|_| whole)
        };
        let server = context.and_then(|it| it.get("server"));
        let Some(chosen) = server.map_or_else(|| Some(vec![]), kept_variables) else {
            // An address is named. What it leaves open is filled in as the server
            // that is written so says.
            let server = server?;
            let written = server.get("url").and_then(|url| url.as_str());
            let listed = (servers.0.iter()).find(|it| Some(&*it.url) == written.as_deref());
            let variables = listed.and_then(|it| it.variables.as_ref());
            let url = expanded(&kept_url(server)?, &[], variables);
            return Some(vec![LeadsTo { url, chosen: true }]);
        };
        let one = servers.0.iter().all(|other| other.url == first.url);
        let mut can = match one {
            true => vec![first],
            false => servers.taking(&chosen),
        };
        if can.is_empty() {
            can.extend(&servers.0);
        }
        let to = |server: &ServerDescription| {
            let variables = server.variables.as_ref();
            let url = expanded(&server.url, &chosen, variables);
            let alone = expanded(&server.url, &[], variables);
            let origin = |url: &Option<reqwest::Url>| url.as_ref().map(reqwest::Url::origin);
            let chosen = origin(&url) != origin(&alone);
            LeadsTo { url, chosen }
        };
        Some(can.into_iter().map(to).collect())
    };
    led().unwrap_or_default()
}
/// What a person chose of a server that `answer`, which ob makes by itself, does
/// not have, though it names a server. The call would go where nobody said.
pub(in crate::kinds::openapi_r3) fn left_out(
    context: &openbindings::JsonValue,
    answer: &openbindings::JsonValue,
) -> Option<String> {
    let (chosen, given) = (context.get("server")?, answer.get("server")?);
    let is_same = |one: Option<JsonRef<'_>>, other: &str| {
        one.and_then(|one| one.as_str()).as_deref() == Some(other)
    };
    // Who names an address says where the call goes, and variables only fill it in.
    for field in ["baseUrl", "url"] {
        if let Some(address) = chosen.get(field) {
            let address = address.as_str()?;
            return (!is_same(given.get(field), &address))
                .then(|| format!("server.{field} {}", text::public_url(&address)));
        }
    }
    let variables = given.get("variables");
    let is_gone =
        |(name, value): &(String, String)| !is_same(variables.and_then(|all| all.get(name)), value);
    let gone: Vec<_> = kept_variables(chosen)?
        .into_iter()
        .filter(is_gone)
        .collect();
    (!gone.is_empty()).then(|| said_variables(&gone))
}
/// Whether the server takes this value. None where it has no such variable.
fn takes(server: &ServerDescription, name: &str, value: &str) -> Option<bool> {
    let variable = server.variables.as_ref()?.get(name)?;
    let Some(values) = variable.get("enum") else {
        return Some(true);
    };
    Some((values.elements()).is_some_and(|mut all| all.any(|one| one.as_str() == Some(value))))
}

/// The servers of each operation of interest.
fn listed<'a>(((description, base), targets): Side<'a>) -> Option<Vec<Listed<'a>>> {
    let of = |operation: Operation| Listed::of(description, &operation, base.as_ref());
    operations(description, targets)?
        .into_iter()
        .map(of)
        .collect()
}
/// The chosen variables, and what there is in place of one that none of these
/// servers takes.
fn none_takes(servers: &[&ServerDescription], chosen: &[(String, String)]) -> String {
    let taken = |(name, value): &&(String, String)| {
        !(servers.iter()).any(|server| takes(server, name, value) == Some(true))
    };
    let ends = match chosen.iter().find(taken) {
        None => "but the new description has no server that a call can use with that".into(),
        Some((name, _)) => {
            let offered: BTreeSet<_> = (servers.iter())
                .filter_map(|server| server.variables.as_ref()?.get(name)?.get("enum"))
                .flat_map(|values| {
                    let values = values.elements().into_iter().flatten();
                    values
                        .filter_map(|value| value.as_str().map(text::excerpt))
                        .collect::<Vec<_>>()
                })
                .collect();
            let name = text::excerpt(name);
            match offered.is_empty() {
                true => format!("but the new description has no server variable {name}"),
                false => {
                    let offered = some_of(offered.into_iter());
                    format!("but the new description offers {offered} for {name}")
                }
            }
        }
    };
    format!("the kept choice is {}, {ends}", said_variables(chosen))
}

/// Server variables that are chosen without a URL, where a call does something
/// else with them than to fill them in.
fn removed_variables(context: JsonRef<'_>, [was, is]: [Side<'_>; 2]) -> Option<NotOffered> {
    let chosen = kept_variables(context.get("server")?).filter(|all| !all.is_empty())?;
    let now = listed(is)?;
    let all: Vec<_> = now.iter().map(|it| filled(it, &chosen)).collect();
    if all.contains(&Filled::Goes) {
        return None;
    }
    let found = *all.first()?;
    let before = is_new(was.1)
        || listed(was).is_some_and(|was| !was.iter().any(|it| filled(it, &chosen) == found));
    let now: Vec<_> = now.iter().flat_map(|it| &it.0).collect();
    let kept = said_variables(&chosen);
    let said = match found {
        Filled::Goes => return None,
        Filled::Asks => {
            format!(
                "the kept choice is {kept}, and several servers of the new description take that"
            )
        }
        Filled::Unused => format!(
            "the kept choice is {kept}, but the server of the new description does not use all of that"
        ),
        Filled::Refused => none_takes(&now, &chosen),
    };
    Some(NotOffered {
        said,
        before,
        then: Then::Stops,
    })
}
/// Some of these names, and how many more there are.
fn some_of(names: impl ExactSizeIterator<Item = String>) -> String {
    const SOME: usize = 10;
    let count = names.len();
    let mut shown: Vec<_> = names.take(SOME).collect();
    if count > SOME {
        shown.push(format!("{} more", text::grouped(count - SOME)));
    }
    text::series(&shown, "or")
}

enum Offer {
    Matches,
    Others(BTreeSet<String>),
}

/// Return the displayed alternatives when none matches. Unknown declarations
/// cannot establish that the replacement removed a choice. Only the targeted
/// operations count, and of one that is not found nothing is known.
fn server_offers(
    ((description, base), targets): Side<'_>,
    matches: impl Fn(&str, Option<&Value>) -> Option<bool>,
    display: impl Fn(&str, Option<&Value>) -> String,
) -> Option<Offer> {
    let operations: Vec<_> = match targets {
        Some(bindings) => (bindings.iter())
            .filter_map(|binding| super::reach::called(description, *binding))
            .collect(),
        None => description.operations().collect(),
    };
    let mut lists: Vec<_> = (operations.iter())
        .map(|operation| Some(Listed::of(description, operation, base.as_ref())?.0))
        .collect::<Option<_>>()?;
    // A description without operations still says where its calls would go.
    if targets.is_none() && operations.is_empty() {
        lists.push(super::servers::of_document(description)?);
    }
    let mut seen = HashSet::new();
    let mut alternatives = BTreeSet::new();
    for servers in lists {
        for server in servers {
            // Operations often inherit the same list. Match each server once.
            let variables = server.variables.as_ref();
            if !seen.insert((server.url.clone(), variables.map(|it| it.raw().to_owned()))) {
                continue;
            }
            if matches(&server.url, variables)? {
                return Some(Offer::Matches);
            }
            alternatives.insert(display(&server.url, variables));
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
            .unwrap()(KeptContext {
            contexts: [context.view(); 2],
            targets: None,
            own: false,
        })
        .into_iter()
        .find(|note| note.before)
        .map(|note| note.said)
    };
    let url = |value| json!({"url":value});
    let api = url("https://api.example/v1");
    let held = json!({"baseUrl":"https://api.example/v1"});
    let slash = url("https://api.example/v1/");
    assert_eq!(note(api.clone(), slash.clone(), held.clone()), None);
    // A call takes the address of a server only as it is written.
    assert!(note(api.clone(), slash, api.clone()).is_some());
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
    // Where only the value is gone, it says so, and not one address twice.
    let new = json!({"url":"https://{region}.example", "variables":{"region":{"default":"us","enum":["us"]}}});
    assert_eq!(
        note(
            json!({"url":"https://{region}.example", "variables":{"region":{"default":"us","enum":["us","eu"]}}}),
            new,
            json!({"url":"https://{region}.example","variables":{"region":"eu"}})
        )
        .as_deref(),
        Some(
            "the kept choice is the server variable \"region\" as \"eu\", but the new description offers \"us\" for \"region\""
        )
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
        Reader.kept_context_check(old.view(), new.view()).unwrap()(KeptContext {
            contexts: [context.view(); 2],
            targets: binding.as_ref().map(|_| [&targets[..]; 2]),
            own: false,
        })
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
        check(KeptContext {
            contexts: [context.view(); 2],
            targets: (!all).then_some([&targets[..]; 2]),
            own: false,
        })
        .pop()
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
    // A name that the description does not have can be a key in the wrong place.
    let stray = note(&user, &admin, "sk-1", false).unwrap();
    let said = "the kept login is one that the API description does not declare, but the new description offers \"admin\"";
    assert_eq!(stray.said, said);
}

/// What a call does without the login that a person chose, in each case: with
/// what is stored for another login, before and now.
#[test]
fn a_call_goes_on_without_a_login_only_where_none_is_configured() {
    use super::{DescriptionReader, Reader};
    use openbindings::JsonValue;
    use serde_json::json;
    let value = |it: serde_json::Value| JsonValue::from_serializable(&it).unwrap();
    let data = |security: &serde_json::Value| {
        let key = json!({"type": "apiKey", "in": "header", "name": "X-Key"});
        value(json!({"document": {
            "openapi": "3.1.1", "info": {"title": "t", "version": "1"},
            "components": {"securitySchemes": {"admin": key, "other": key, "user": key}},
            "paths": {"/a": {"get": {
                "responses": {"200": {"description": "ok"}}, "security": security
            }}}
        }}))
    };
    let holds = |names: &[&str]| {
        let held: BTreeMap<_, _> = names.iter().map(|name| (*name, "k")).collect();
        value(json!({"security": ["user"], "credentials": {"https://other.test": held}}))
    };
    let binding = value(json!({"path": "/a", "method": "get"}));
    let call = [binding.view()];
    let told = |[old, new]: [&serde_json::Value; 2], [was, is]: [&[&str]; 2], own, new_call| {
        let (old, new, was, is) = (data(old), data(new), holds(was), holds(is));
        let check = Reader.kept_context_check(old.view(), new.view()).unwrap();
        let before = if new_call { &[][..] } else { &call[..] };
        let found = check(KeptContext {
            contexts: [was.view(), is.view()],
            targets: Some([before, &call[..]]),
            own,
        });
        found.first().map(|one| (one.then, one.before))
    };
    let user = json!([{"user": []}]);
    let (stops, none) = (Then::Stops, Then::NoLogin);
    let both = json!([{"admin": [], "other": []}, {}]);
    for (offers, held, then) in [
        // Another login only, whether something is stored for it or not.
        (json!([{"admin": []}]), &[][..], stops),
        (json!([{"admin": []}]), &["admin"], stops),
        // One, or none: nothing is stored for it, a part of it is, or all.
        (json!([{}, {"admin": []}]), &[], none),
        (json!([{}, {"admin": []}]), &["user"], none),
        (json!([{}, {"admin": []}]), &["admin"], stops),
        (both.clone(), &["other"], stops),
        (both, &["admin", "other"], stops),
        // None is needed, whatever is stored.
        (json!([{}]), &["admin"], none),
        (json!([]), &["admin"], none),
    ] {
        let found = told([&user, &offers], [held; 2], false, false);
        assert_eq!(found, Some((then, true)), "{offers} {held:?}");
        // One for the operation alone is never set aside.
        let own = told([&user, &offers], [held; 2], true, false);
        assert_eq!(own, Some((stops, true)), "{offers} {held:?}");
        // It did so before, which is no change, unless the call is a new one.
        let same = told([&offers, &offers], [held; 2], false, false);
        assert_eq!(same, Some((then, false)), "{offers} {held:?}");
        let first = told([&offers, &offers], [held; 2], false, true);
        assert_eq!(first, Some((then, true)), "{offers} {held:?}");
    }
    // Neither offers the chosen one, and the call changes all the same.
    let one_or_none = json!([{}, {"admin": []}]);
    let with = |was, is| told([&json!([]), &one_or_none], [was, is], false, false);
    assert_eq!(with(&["admin"], &["admin"]), Some((stops, true)));
    assert_eq!(with(&["admin"], &[]), Some((none, false)));
    let kept_back = told([&one_or_none; 2], [&["admin"], &[]], false, false);
    assert_eq!(kept_back, Some((none, true)));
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
    let described = (embedded(data.view()).unwrap(), None);
    let offers = |path: &str| {
        let binding = JsonValue::from_serializable(&json!({"path":path,"method":"get"})).unwrap();
        server_offers(
            (&described, Some(&[binding.view()][..])),
            |_, _| Some(false),
            |url, _| url.to_owned(),
        )
    };
    assert!(matches!(offers("/read"), Some(Offer::Others(choices)) if !choices.is_empty()));
    assert!(offers("/gone").is_none());
    let none = server_offers(
        (&described, Some(&[][..])),
        |_, _| Some(false),
        |url, _| url.to_owned(),
    );
    assert!(none.is_none());
}
