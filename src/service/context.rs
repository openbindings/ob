use super::store::{Choices, Found, Key, Store, Stored, document_name};
use super::*;
use crate::{
    json::Json,
    kinds::{Provider, Registry, ShownChoice},
    values,
};
use openbindings::{JsonMember, JsonRef, JsonValue, RuleStatus};
use openbindings_context::Context;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

pub(super) fn parse(bytes: &[u8]) -> Result<Context> {
    let label = "context";
    object(values::parse(bytes.into(), label)?, label)
}
/// A context object, named `label` in messages: one JSON object. A problem
/// is described without any of its text, which can hold a secret.
fn object(value: JsonValue, label: &str) -> Result<Context> {
    Context::try_from(value).map_err(|e| match e.kind() {
        openbindings_context::CarrierErrorKind::ExpectedObject => {
            Error::usage(format!("{label} is not a JSON object"))
                .hint("supply the context members in one object")
        }
        _ => Error::usage(format!("{label} repeats a member name in one object"))
            .hint("keep one value for each context member"),
    })
}
/// The context object `arg` gives, `-` or `@FILE`, as `option` (`--context`,
/// or `<value>`). Pasted at a terminal it is not echoed, and one line says
/// what is read (R10; choice 77, item 22), after where `doc`, which gets it,
/// was registered from.
pub(crate) async fn supplied(arg: &str, option: &'static str, doc: &str) -> Result<Context> {
    let typed = arg == "-" && super::prompt::stdin_is_terminal();
    let _echo = prompt::hidden(typed)?;
    if typed {
        let from = obi::behind_shortcut(doc);
        if let Some(from) = from {
            writeln!(crate::output::stderr(), "{from}")?;
        }
        prompt::reading("the context object", ", not echoed")?;
    }
    let arg = arg.to_owned();
    let read = move || {
        let text = values::referenced(&arg, option, openbindings::JsonLimits::default().max_bytes)?
            .ok_or_else(|| Error::usage(format!("{option} takes @FILE or -")))?;
        let label = values::label(option, None, &arg);
        object(values::parse(text, &label)?, &label)
    };
    #[cfg(windows)]
    let read = super::windows::counted(typed, read);
    read_on_worker(read).await
}
/// The document `doc`, read as every context command reads one, each
/// failure keeping its own status and code, as every other command's read
/// does (R1, R8): a document ob cannot read is exit 2, an origin that
/// publishes no OBI the definite answer 1, a refusal 3, a cancellation 130.
fn read(doc: &str, warnings: &Warnings) -> Result<Loaded> {
    document_name(doc)?;
    load(doc, warnings)
}
/// The source entry `source` of the document `doc` read as `loaded`: a key
/// the document does not have is an error, with its likely correction or
/// the list of the sources it has.
fn entry<'a>(doc: &str, loaded: &'a Loaded, source: &str, setting: bool) -> Result<JsonRef<'a>> {
    let sources = sources_of(doc, loaded)?.value().get("sources");
    sources
        .and_then(|s| s.get(source))
        .ok_or_else(|| unknown_source(doc, source, sources, setting))
}
/// When nothing is stored for what a command names, the document and, if
/// given, the source, as ob context set reads them: so a document ob cannot
/// read, or a mistyped key, is not reported as listed or removed (choice
/// 73). A stored record needs neither: it outlives its document.
fn named(doc: &str, source: Option<&str>, warnings: &Warnings) -> Result<()> {
    let loaded = read(doc, warnings)?;
    match source {
        Some(source) => entry(doc, &loaded, source, false).map(|_| ()),
        None => sources_of(doc, &loaded).map(|_| ()),
    }
}
/// The document's root, a JSON object meeting OBI-01, from which its source
/// entries are read; otherwise the failure of a document ob could not read,
/// in the sentence every command gives it (ERR_DOCUMENT_UNREADABLE).
fn sources_of<'a>(doc: &str, loaded: &'a Loaded) -> Result<&'a openbindings::Document> {
    loaded
        .validation
        .document()
        .filter(|d| {
            loaded.validation.report().rules.get("OBI-01") == Some(&RuleStatus::Met)
                && d.value().view().members().is_some()
        })
        .ok_or_else(|| crate::findings::unreadable(loaded, &copyable(doc)).into())
}
/// The refusal of a source key the document does not have, in the one form
/// every name that identifies nothing takes (ob help documents, Names).
fn unknown_source(doc: &str, source: &str, sources: Option<JsonRef<'_>>, setting: bool) -> Error {
    let names: Vec<_> = sources
        .and_then(JsonRef::members)
        .into_iter()
        .flatten()
        // A source key is a member name, never byte-backed, so it borrows.
        .filter_map(|m| match m.name.as_str()? {
            Cow::Borrowed(name) => Some(name),
            Cow::Owned(_) => None,
        })
        .collect();
    let mut err = Error::usage(format!(
        "no source named {} in {}",
        quoted(source),
        obi::label(doc)
    ));
    if let Some(close) = crate::names::closest(source, names.iter().copied()) {
        err.hints
            .push(format!("did you mean {}?", text::visible(close)));
        return err;
    }
    let fallback = crate::names::There {
        holder: "it",
        noun: ("source", "sources"),
        names: &names,
        list: Some(format!("ob show {}", copyable(doc))),
    }
    .fallback();
    err.message.push_str(&fallback.clause);
    err.details = fallback.details;
    if !setting {
        err.hints.extend(fallback.hint);
    }
    if setting {
        let (prefix, target) = if obi::read_only(doc) {
            ("with a local copy, ", "<obi>".into())
        } else {
            ("", copyable(doc))
        };
        err.hints.push(format!(
            "{prefix}ob source add {target} {} --from <description> adds the source before you set its context",
            text::shell(source)
        ));
    }
    err
}
/// The summary of storing context (STYLE S7): what it changed, by member
/// name, beside what was stored for the entry before, or "no change".
pub(super) fn stored_message(
    stored: &Stored,
    doc: &str,
    source: &str,
    dry_run: bool,
    provider: Option<&Provider>,
) -> Result<()> {
    let own = own_choices(&stored.own_choices);
    if !stored.changed {
        writeln!(crate::output::stderr(), "no change{own}")?;
        return Ok(());
    }
    let source = text::visible(source);
    let verb = if dry_run { "would store" } else { "stored" };
    let mut line = format!("{verb} context for {} {source}", obi::label(doc));
    if stored.earlier {
        line.push_str(&format!(
            "; replaced the context stored when {source} had a different kind or data"
        ));
    }
    if !stored.left.is_empty() {
        let names: Vec<_> = (stored.left.iter())
            .map(|(name, _)| name.as_deref().unwrap_or("each sign-in"))
            .collect();
        line.push_str(&format!(
            "; removed what does not go with {source} as it is now: {}",
            text::series(&names, "and")
        ));
    }
    let group = provider.and_then(Provider::context_summary_group);
    for clause in changes(stored, group) {
        line.push_str(&format!("; {clause}"));
    }
    // A choice among an operation's alternatives is stored for the
    // operation alone, and said apart.
    if let Some((operation, chosen)) = &stored.choice
        && chosen.changed
    {
        let said = match chosen.first {
            // Nothing was stored for the operation before.
            true => (chosen.added.iter())
                .map(|name| text::visible(name).into_owned())
                .collect::<Vec<_>>(),
            false => changes(chosen, None),
        };
        line.push_str(&format!(
            "; for operation {}: {}",
            text::visible(operation),
            said.join(", ")
        ));
    }
    writeln!(crate::output::stderr(), "{line}{own}")?;
    Ok(())
}
/// A choice for every operation leaves the ones stored for single
/// operations, which still win there: the clause that names those.
fn own_choices(operations: &[String]) -> String {
    let names = || operations.iter().map(|name| text::visible(name));
    match operations.len() {
        0 => String::new(),
        1 => format!(
            "; operation {} keeps its own choice",
            names().next().unwrap()
        ),
        n => format!(
            "; {n} operations keep their own choices: {}",
            names().collect::<Vec<_>>().join(", ")
        ),
    }
}
/// What storing changed of members, a clause each, as the summary says
/// them: `replaced 1 member: security`.
fn changes(stored: &Stored, group: Option<(&str, usize, &str)>) -> Vec<String> {
    let mut clauses = Vec::new();
    for (verb, names) in [
        ("replaced", &stored.replaced),
        ("updated", &stored.updated),
        ("added", &stored.added),
        ("kept", &stored.kept),
    ] {
        if !names.is_empty() {
            clauses.push(change(verb, "member", names.iter().map(String::as_str)));
        }
    }
    let mut removed: Vec<_> = stored.removed.iter().map(String::as_str).collect();
    let mut whole: Vec<_> = stored.removed_whole.iter().map(String::as_str).collect();
    if let Some((member, depth, noun)) = group {
        let prefix = format!("/{}", super::challenge::token(member));
        let prefix_slash = format!("{prefix}/");
        let grouped: std::collections::BTreeSet<_> = removed
            .iter()
            .filter_map(|path| {
                path.strip_prefix(&prefix_slash)?;
                let end = path
                    .match_indices('/')
                    .nth(depth)
                    .map_or(path.len(), |(at, _)| at);
                (path.matches('/').count() >= depth).then_some(&path[..end])
            })
            .collect();
        if !grouped.is_empty() {
            removed.retain(|path| *path != prefix && !path.starts_with(&prefix_slash));
            whole.retain(|name| *name != member);
            clauses.push(change("removed", noun, grouped.into_iter()));
        }
    }
    for name in &whole {
        let prefix = format!("/{}/", super::challenge::token(name));
        removed.retain(|path| !path.starts_with(&prefix));
    }
    let paths: std::collections::HashSet<_> = removed.iter().copied().collect();
    removed.retain(|path| {
        !path
            .match_indices('/')
            .skip(1)
            .any(|(at, _)| paths.contains(&path[..at]))
    });
    removed.extend(whole);
    if !removed.is_empty() {
        clauses.push(change("removed", "member", removed.into_iter()));
    }
    clauses
}

fn change<'a>(verb: &str, noun: &str, names: impl Iterator<Item = &'a str>) -> String {
    let names: Vec<_> = names.collect();
    let alike = text::Alike::of(names.iter().map(|name| (*name, shown_path(name))));
    let shown: Vec<_> = (names.iter())
        .map(|name| shown_path(name) + alike.mark(name))
        .collect();
    let suffix = if shown.len() == 1 { "" } else { "s" };
    format!(
        "{verb} {} {noun}{suffix}: {}",
        shown.len(),
        shown.join(", ")
    )
}

/// A removed member may be named by a JSON Pointer with a URL as one
/// of its tokens. That is shown as the name of a login is.
fn shown_path(name: &str) -> String {
    if let Some(public) = text::member_without_userinfo(name) {
        return text::visible(&public).into_owned();
    }
    if !name.starts_with('/') {
        return text::visible(name).into_owned();
    }
    let mut shown = String::new();
    for token in name.split('/').skip(1) {
        shown.push('/');
        let decoded = token.replace("~1", "/").replace("~0", "~");
        shown.push_str(&super::challenge::token(&text::login_name(&decoded)));
    }
    text::visible(&shown).into_owned()
}
/// The members of `choice`, a choice made for an operation, that the
/// operation needs stored for it: each that `source`, the context stored
/// for the source, lacks or holds another value for, and each the choices
/// already stored for the operation, `own`, hold. None when none is left.
pub(super) fn beside(
    choice: &Context,
    source: &Context,
    own: Option<&Context>,
) -> Result<Option<Context>> {
    let source = source.value().value();
    let own = own.map(|own| own.value().value());
    let mut kept = vec![];
    for (name, token, value) in entries(choice.value().value().view()) {
        let named = |object: &openbindings::JsonValue| {
            name.and_then(|n| n.as_str())
                .and_then(|n| object.get(&n))
                .map(|v| v.to_owned())
        };
        let same =
            named(source).is_some_and(|held| held.semantic_eq(&value.to_owned()) == Some(true));
        if !same || own.and_then(named).is_some() {
            kept.push(format!("{token}:{}", value.text()));
        }
    }
    if kept.is_empty() {
        return Ok(None);
    }
    parse(format!("{{{}}}", kept.join(",")).as_bytes()).map(Some)
}
/// `answer` apart: the members `choices` names ([crate::kinds::Provider::choices]),
/// the choices a person made among an operation's alternatives, if it has
/// any, and the rest. Every name and value keeps its exact spelling.
pub(super) fn split(answer: &Context, choices: &[&str]) -> Result<(Context, Option<Context>)> {
    if choices.is_empty() {
        return Ok((answer.clone(), None));
    }
    let (mut rest, mut chosen) = (vec![], vec![]);
    for (name, token, value) in entries(answer.value().value().view()) {
        let part = format!("{token}:{}", value.text());
        match name.and_then(|n| n.as_str()).as_deref() {
            Some(name) if choices.contains(&name) => chosen.push(part),
            _ => rest.push(part),
        }
    }
    let object = |parts: Vec<String>| parse(format!("{{{}}}", parts.join(",")).as_bytes());
    let chosen = (!chosen.is_empty()).then(|| object(chosen)).transpose()?;
    Ok((object(rest)?, chosen))
}
/// Each member's decoded name, its name as spelled, and its value.
type Entry<'a> = (
    Option<openbindings::JsonStringRef<'a>>,
    Cow<'a, str>,
    JsonRef<'a>,
);
fn entries(object: JsonRef<'_>) -> Vec<Entry<'_>> {
    (object.members().into_iter().flatten())
        .map(|m| (m.name.as_string(), m.name.text(), m.value))
        .collect()
}
/// `acquired`'s members added to `base` (C2): a member both have takes
/// `acquired`'s value, in `base`'s place, unless the challenge `acquired`
/// answers describes the member as an object open to other members, which
/// `open` names by its JSON Pointer ([prompt::Answer]): what `base` holds
/// there is then added to the same way, so credentials accumulate by
/// origin and scheme while a closed server or an exact security set is
/// replaced whole. The rest of `acquired` follows. Every name and value
/// keeps its exact spelling.
pub(super) fn merged(
    base: Option<&Context>,
    acquired: &Context,
    open: &[String],
) -> Result<Context> {
    let Some(base) = base else {
        return Ok(acquired.clone());
    };
    let (base, acquired) = (base.value().value(), acquired.value().value());
    parse(joined(base.view(), acquired.view(), "", open).as_bytes())
}
/// Could a proposed save include a member of `temporary` still held
/// when ob asked? Compare the same units as [merged]. Different members
/// of an open object (e.g. different origins or schemes) are independent.
/// A closed object, an array or an uncertain match stays one unit.
pub(super) fn reuses(
    temporary: &Context,
    held: &Context,
    proposed: &Context,
    open: &[String],
) -> bool {
    fn overlaps(
        temporary: JsonRef<'_>,
        held: JsonRef<'_>,
        proposed: JsonRef<'_>,
        at: &str,
        open: &[String],
    ) -> bool {
        let Some(members) = proposed.members() else {
            return true;
        };
        // Even an empty object can mean something by its presence.
        let mut empty = !at.is_empty();
        for member in members {
            empty = false;
            let Some(name) = member.name.as_str() else {
                return true;
            };
            let (Some(before), Some(now)) = (temporary.get(&name), held.get(&name)) else {
                continue;
            };
            let place = format!("{at}/{}", super::challenge::token(&name));
            if !open.contains(&place)
                || before.members().is_none()
                || now.members().is_none()
                || overlaps(before, now, member.value, &place, open)
            {
                return true;
            }
        }
        empty
    }
    overlaps(
        temporary.value().value().view(),
        held.value().value().view(),
        proposed.value().value().view(),
        "",
        open,
    )
}
/// `context` without the values at `places`, JSON Pointers into it, such as
/// credentials a server rejected. Every other name and value keeps its
/// exact spelling.
pub(crate) fn without(context: &Context, places: &[String]) -> Result<Context> {
    parse(pruned(context.value().value().view(), "", places).as_bytes())
}
/// `context` with only the values at `places`, JSON Pointers into it. Each
/// keeps its exact spelling.
pub(super) fn only(context: &Context, places: &[String]) -> Result<Context> {
    fn at(object: JsonRef<'_>, above: &str, places: &[String]) -> String {
        let mut parts = vec![];
        for (name, token, value) in entries(object) {
            let Some(name) = name.and_then(|n| n.as_str()) else {
                continue;
            };
            let place = format!("{above}/{}", super::challenge::token(&name));
            let value = match places.contains(&place) {
                true => value.text().into_owned(),
                false if value.members().is_none() => continue,
                false => match &*at(value, &place, places) {
                    "{}" => continue,
                    some => some.to_owned(),
                },
            };
            parts.push(format!("{token}:{value}"));
        }
        format!("{{{}}}", parts.join(","))
    }
    // The empty pointer is all of it.
    if places.iter().any(String::is_empty) {
        return Ok(context.clone());
    }
    parse(at(context.value().value().view(), "", places).as_bytes())
}
/// The members of `context` that `other` holds with the same value.
pub(super) fn shared(context: &Context, other: &Context) -> Result<Context> {
    let differs = |(name, value): &(String, JsonRef<'_>)| {
        let same = (other.value().value().get(name))
            .and_then(|held| held.to_owned().semantic_eq(&(*value).to_owned()));
        (same != Some(true)).then(|| format!("/{}", super::challenge::token(name)))
    };
    let places: Vec<_> = members(context).iter().filter_map(differs).collect();
    without(context, &places)
}
/// Whether `context` holds every member of `part` with the same value.
pub(super) fn holds(context: &Context, part: &Context) -> bool {
    shared(part, context).is_ok_and(|same| members(&same).len() == members(part).len())
}
/// Replace the string at a credential's pointer, preserving every other value.
pub(super) fn renewed(context: &Context, place: &str, access: &str) -> Option<Context> {
    let root = context.value().value();
    let old = root.at(place).filter(|v| v.as_str().is_some())?;
    let offset = old.location().byte_offset - root.location().byte_offset;
    let mut text = root.text().into_owned();
    text.replace_range(offset..offset + old.encoded_len(), &quoted(access));
    parse(text.as_bytes()).ok()
}
/// The object at `at` in a context without the values at `places`.
fn pruned(object: JsonRef<'_>, at: &str, places: &[String]) -> String {
    let mut parts = vec![];
    for (name, token, value) in entries(object) {
        let place = name
            .and_then(|n| n.as_str())
            .map(|n| format!("{at}/{}", super::challenge::token(&n)));
        let value = match place {
            Some(place) if places.contains(&place) => continue,
            Some(place)
                if value.members().is_some()
                    && places.iter().any(|p| p.starts_with(&format!("{place}/"))) =>
            {
                pruned(value, &place, places)
            }
            _ => value.text().into_owned(),
        };
        parts.push(format!("{token}:{value}"));
    }
    format!("{{{}}}", parts.join(","))
}
/// The object `acquired` added to the object `base`, both at `at` in the
/// context, as [merged] adds them.
fn joined(base: JsonRef<'_>, acquired: JsonRef<'_>, at: &str, open: &[String]) -> String {
    let (old, new) = (entries(base), entries(acquired));
    let mut parts = vec![];
    for (name, token, value) in &old {
        let value = match new.iter().find(|(n, ..)| n == name) {
            None => value.text().into_owned(),
            Some((_, _, given)) => {
                let place = name
                    .and_then(|n| n.as_str())
                    .map(|n| format!("{at}/{}", super::challenge::token(&n)))
                    .filter(|place| open.contains(place));
                match place {
                    Some(place) if value.members().is_some() && given.members().is_some() => {
                        joined(*value, *given, &place, open)
                    }
                    _ => given.text().into_owned(),
                }
            }
        };
        parts.push(format!("{token}:{value}"));
    }
    for (name, token, value) in &new {
        if !old.iter().any(|(n, ..)| n == name) {
            parts.push(format!("{token}:{}", value.text()));
        }
    }
    format!("{{{}}}", parts.join(","))
}
pub(super) fn run(
    id: CommandId,
    m: &ArgMatches,
    registry: impl FnOnce() -> crate::kinds::Registry,
    warnings: &Warnings,
) -> Result<u8> {
    let store = Store::configured()?;
    let preview =
        matches!(id, CommandId::ContextSet | CommandId::ContextRemove) && m.get_flag("dry-run");
    if preview || store.named_profile().is_some() {
        let name = store.named_profile().unwrap_or("default");
        writeln!(crate::output::stderr(), "context profile {name}")?;
    }
    let doc = arg(m, "obi");
    let source = arg(m, "source");
    // ob context set and remove take --operation; list does not.
    let operation_arg = || m.get_one::<String>("operation").map(String::as_str);
    match id {
        CommandId::ContextList => {
            // Given a document, its records; given a source too, that one
            // record (choice 71). The document is the store's key for it,
            // read from nothing: a record outlives its document.
            let only = if doc.is_empty() {
                None
            } else {
                let source = (!source.is_empty()).then_some(source);
                Some((doc, document_name(doc)?, source))
            };
            return list(
                &store,
                only,
                arg(m, "format") == "json",
                &registry(),
                warnings,
            );
        }
        CommandId::ContextSet => {
            let registry = registry();
            let loaded = read(doc, warnings)?;
            let entry = entry(doc, &loaded, source, true)?;
            let kind = entry.get("kind").and_then(JsonRef::as_str).ok_or_else(|| {
                Error::usage(format!(
                    "source {} has no readable kind",
                    text::visible(source)
                ))
                .hint("set its kind to a name listed by ob kind")
            })?;
            let data = entry.get("data");
            let key = Key::new(doc, source, &kind, data)?;
            // A call uses what is stored here.
            let provider = (registry.for_invoke(&kind)).or_else(|| registry.get(&kind));
            let scope = match operation_arg() {
                Some(name) => Some(Scope::Operation(operation(doc, &loaded, name, source)?)),
                None if m.get_flag("all-operations") => Some(Scope::All),
                None => None,
            };
            let choices = provider.map(Provider::choices).unwrap_or_default();
            if let Some(scope) = &scope
                && choices.is_empty()
            {
                let option = scope.option();
                return Err(Error::usage(format!(
                    "kind {} of source {} names no choice ob stores for an operation, so {option} stores nothing for it",
                    text::visible(&kind),
                    text::visible(source)
                )).hint(format!("omit {option} to set source context")));
            }
            let value = runtime()?.block_on(async {
                tokio::select! { biased;
                    signal = tokio::signal::ctrl_c() => { signal?; Err(Error::new(130,"","context set was interrupted while reading the value. Nothing was stored").hint("run ob context set again with @FILE")) },
                    value = supplied(arg(m,"value"), "<value>", doc) => value,
                }
            })?;
            if document_name(doc)? != key.document {
                return Err(Error::new(
                    3,
                    "ERR_REFUSED",
                    "the document location changed before the value was given. Nothing was stored",
                )
                .hint("check the location and run ob context set again"));
            }
            let dry_run = m.get_flag("dry-run");
            let store = store.seen(sources_of(doc, &loaded)?.value().view());
            if let Some(scope) = &scope {
                only_choices(&value, choices, scope, doc, source)?;
            }
            let stored = match scope {
                Some(Scope::Operation(operation)) => {
                    store.set_choice(&key, &operation, &value, dry_run)?
                }
                Some(Scope::All) => store.set_choice_for_all(&key, &value, dry_run)?,
                None => {
                    let stored = store.set(&key, &value, dry_run)?;
                    if let Some(provider) = provider {
                        for message in provider.context_warnings(data, value.value().value()) {
                            warnings.warn(message);
                        }
                    }
                    stored
                }
            };
            stored_message(&stored, doc, source, dry_run, provider)?;
            if let Some(counts) = &stored.counts {
                writeln!(crate::output::stderr(), "{counts}")?;
            }
            if let Some(unnoted) = stored.unnoted {
                warnings.warn(unnoted);
            }
        }
        CommandId::ContextRemove if let Some(name) = operation_arg() => {
            remove_choice(&store, doc, source, name, m.get_flag("dry-run"), warnings)?;
        }
        CommandId::ContextRemove => {
            // A stored record is removed whatever the document now holds,
            // so a stale one is removed too (choice 73).
            let (shown, key) = (obi::label(doc), text::visible(source));
            let dry_run = m.get_flag("dry-run");
            let found = if dry_run {
                store.preview_removal(doc, source, None)?
            } else {
                store.remove(doc, source)?
            };
            if found && dry_run {
                writeln!(
                    crate::output::stderr(),
                    "would remove the context stored for {shown} {key}, including any operation choices and renewal tokens"
                )?;
            } else if found {
                writeln!(
                    crate::output::stderr(),
                    "removed the context stored for {shown} {key}"
                )?;
            } else {
                named(doc, Some(source), warnings)?;
                writeln!(
                    crate::output::stderr(),
                    "already absent: context for {shown} {key}"
                )?;
            }
        }
        _ => unreachable!("context dispatch"),
    }
    Ok(0)
}
/// The operations ob context set stores choices for.
enum Scope {
    /// One, by its key.
    Operation(String),
    /// Every operation of the source.
    All,
}
impl Scope {
    fn option(&self) -> &'static str {
        match self {
            Self::Operation(_) => "--operation",
            Self::All => "--all-operations",
        }
    }
}
/// A one-command profile selection may be gone when someone copies the
/// hint. Offer a preview there, even if run in a different shell.
pub(crate) fn removal_hint(
    doc: &str,
    source: &str,
    operation: Option<&str>,
    subject: &str,
) -> String {
    let source = text::shell(source);
    let option = operation
        .map(|op| {
            let separator = if op.starts_with('-') { "=" } else { " " };
            format!(" --operation{separator}{}", text::shell(op))
        })
        .unwrap_or_default();
    match store::explicit_profile() {
        Ok(Some(name)) => format!(
            "with OB_PROFILE set to {name}, ob context remove --dry-run{option} -- {doc} {source} previews removal of {subject}"
        ),
        Ok(None) => format!("ob context remove {doc} {source}{option} removes {subject}"),
        Err(_) => "check OB_PROFILE before removing context".into(),
    }
}
/// Refuse an object ob context set --operation or --all-operations would
/// store that has a member that is no choice its kind makes per operation,
/// `choices`, since credentials and the rest of a source's context are
/// stored for the source; or that has no member, which chooses nothing.
fn only_choices(
    value: &Context,
    choices: &[&str],
    scope: &Scope,
    doc: &str,
    source: &str,
) -> Result<()> {
    let names: Vec<String> = members(value).into_iter().map(|(name, _)| name).collect();
    if names.is_empty() {
        let Scope::Operation(operation) = scope else {
            return Err(Error::usage(
                "the object has no members, so it chooses nothing for the source's operations",
            ));
        };
        return Err(Error::usage(format!(
            "the object has no members, so it chooses nothing for operation {}",
            text::visible(operation)
        ))
        .hint(removal_hint(
            &copyable(doc),
            source,
            Some(operation),
            "the choices stored for it",
        )));
    }
    let others: Vec<String> = (names.iter())
        .filter(|name| !choices.contains(&name.as_str()))
        .map(|name| text::visible(name).into_owned())
        .collect();
    if others.is_empty() {
        return Ok(());
    }
    Err(Error::usage(format!(
        "the object has {}, which {} does not store: it stores only {}, and the rest of a source's context is stored for the source",
        text::series(&others, "and"),
        scope.option(),
        text::series(
            &choices.iter().map(|c| (*c).to_owned()).collect::<Vec<_>>(),
            "and"
        )
    )))
}
/// ob context remove --operation: the choices stored for the operation
/// `name` identifies go, and the rest of the record stays. When none are
/// stored under `name` as given, the document is read as ob context set
/// reads it, so a mistyped name is not reported as removed (choice 73),
/// and the operation's key, when `name` is an alias, is tried.
fn remove_choice(
    store: &Store,
    doc: &str,
    source: &str,
    name: &str,
    dry_run: bool,
    warnings: &Warnings,
) -> Result<()> {
    let (shown, key) = (obi::label(doc), text::visible(source));
    let apply = |operation: &str| {
        if dry_run {
            store.preview_removal(doc, source, Some(operation))
        } else {
            store.remove_choice(doc, source, operation)
        }
    };
    let mut operation = name.to_owned();
    let mut found = apply(name)?;
    if !found {
        let loaded = read(doc, warnings)?;
        entry(doc, &loaded, source, false)?;
        operation = self::operation(doc, &loaded, name, source)?;
        if operation != name {
            found = apply(&operation)?;
        }
    }
    let operation = text::visible(&operation);
    let line = if found {
        let action = if dry_run { "would remove" } else { "removed" };
        format!("{action} the choices stored for operation {operation} of {shown} {key}")
    } else {
        format!("already absent: choices for operation {operation} of {shown} {key}")
    };
    writeln!(crate::output::stderr(), "{line}")?;
    Ok(())
}
/// The key of the operation `name` identifies in the document, by its key
/// or an alias (spine, R4), when a binding of it reads the source `source`:
/// a choice stored for an operation is what a call through that source
/// gets, so one with no such binding would never be used.
fn operation(doc: &str, loaded: &Loaded, name: &str, source: &str) -> Result<String> {
    let root = sources_of(doc, loaded)?.value();
    let operations: Vec<(&str, JsonRef<'_>)> = (root.get("operations"))
        .and_then(JsonRef::members)
        .into_iter()
        .flatten()
        // An operation key is a member name, never byte-backed, so it borrows.
        .filter_map(|m| match m.name.as_str()? {
            Cow::Borrowed(key) => Some((key, m.value)),
            Cow::Owned(_) => None,
        })
        .collect();
    let aliases = |entry: JsonRef<'_>| -> Vec<String> {
        (entry.get("aliases"))
            .and_then(|a| a.elements())
            .into_iter()
            .flatten()
            .filter_map(|a| a.as_str().map(Cow::into_owned))
            .collect()
    };
    let named: Vec<&str> = (operations.iter())
        .filter(|(key, entry)| *key == name || aliases(*entry).iter().any(|a| a == name))
        .map(|(key, _)| *key)
        .collect();
    let key = match named[..] {
        [key] => key,
        [] => {
            let mut err = Error::from(crate::validate::not_found(name, &loaded.name));
            let names: Vec<String> = (operations.iter())
                .flat_map(|(key, entry)| std::iter::once((*key).to_owned()).chain(aliases(*entry)))
                .collect();
            if let Some(close) = crate::names::closest(name, names.iter().map(String::as_str)) {
                err.hints
                    .push(format!("did you mean {}?", text::visible(close)));
                return Err(err);
            }
            let keys: Vec<&str> = operations.iter().map(|(key, _)| *key).collect();
            let fallback = crate::names::There {
                holder: "it",
                noun: ("operation", "operations"),
                names: &keys,
                list: Some(format!("ob show {}", copyable(doc))),
            }
            .fallback();
            err.message.push_str(&fallback.clause);
            err.details = fallback.details;
            err.hints.extend(fallback.hint);
            return Err(err);
        }
        _ => {
            return Err(Error::new(3, "", crate::names::ambiguous(name, &named))
                .hint(crate::names::AMBIGUOUS_OPERATION));
        }
    };
    let bound = (root.get("bindings"))
        .and_then(JsonRef::members)
        .into_iter()
        .flatten()
        .any(|b| {
            b.value.get("operation").and_then(|o| o.as_str()).as_deref() == Some(key)
                && b.value.get("source").and_then(|s| s.as_str()).as_deref() == Some(source)
        });
    if !bound {
        return Err(Error::usage(format!(
            "operation {} has no binding to source {} in {}, so no call uses a choice stored for it",
            text::visible(key),
            text::visible(source),
            obi::label(doc)
        )).hint("choose an operation bound through that source or omit --operation"));
    }
    Ok(key.to_owned())
}
/// The object stored for a document and source, every token as stored,
/// for a test that checks what was stored: ob itself never prints a stored
/// value, since the kind that asked for it is its only reader (choice 71).
#[cfg(test)]
pub(crate) fn stored_text(doc: &str, source: &str) -> Option<String> {
    let store = Store::configured().ok()?;
    let document = document_name(doc).ok()?;
    let text = |_, context: &Context, _: &_, _| context.value().value().text().into_owned();
    let (found, _) = store.list(Some((&document, source)), text).ok()?;
    found.into_iter().next()
}
pub(super) fn members(context: &Context) -> Vec<(String, openbindings::JsonRef<'_>)> {
    let mut fields: Vec<_> = context
        .value()
        .value()
        .view()
        .members()
        .into_iter()
        .flatten()
        .map(|m| {
            let name = m
                .name
                .as_str()
                .map_or_else(|| m.name.text().into_owned(), Cow::into_owned);
            (name, m.value)
        })
        .collect();
    fields.sort_by(|a, b| a.0.cmp(&b.0));
    fields
}
/// Reserve original names before labeling redacted ones so a report can
/// identify every member even when several URL names share one origin. JSON has
/// these names too: the listing is there to look at what is stored, and shows
/// none of it as a program would have to send it.
fn listed_members(object: JsonRef<'_>) -> impl Iterator<Item = (JsonMember<'_>, Option<String>)> {
    let members: Vec<_> = object.members().into_iter().flatten().collect();
    let mut used: HashSet<Cow<'_, str>> = members.iter().filter_map(|m| m.name.as_str()).collect();
    let mut suffix = 2;
    members.into_iter().map(move |member| {
        let decoded = member.name.as_str().unwrap_or_else(|| {
            let units: Vec<_> = member
                .name
                .as_string()
                .expect("member name")
                .utf16_units()
                .collect();
            Cow::Owned(String::from_utf16_lossy(&units))
        });
        let public = match (
            text::member_without_userinfo(&decoded),
            text::login_name(&decoded),
        ) {
            (Some(public), _) => Some((public, "userinfo removed")),
            (None, Cow::Owned(public)) => Some((public, "query masked")),
            (None, Cow::Borrowed(_)) => None,
        };
        let shown = public.map(|(public, what)| {
            let mut name = format!("{public} [{what}]");
            while used.contains(name.as_str()) {
                name = format!("{public} [{what} {suffix}]");
                suffix += 1;
            }
            used.insert(Cow::Owned(name.clone()));
            name
        });
        (member, shown)
    })
}

/// Public choices can carry member names too, such as server variables.
/// Rewrite those name tokens while preserving the public values and layout.
fn redact_choice(choice: JsonValue, removed_userinfo: &mut bool) -> Option<JsonValue> {
    let mut pending = vec![choice.view()];
    let mut edits = Vec::new();
    let source = choice.text();
    let base = choice.view().location().byte_offset;
    while let Some(value) = pending.pop() {
        pending.extend(value.elements().into_iter().flatten());
        for (member, name) in listed_members(value) {
            pending.push(member.value);
            if let Some(name) = name {
                edits.push((
                    member.name.location().byte_offset - base,
                    member.name.encoded_len(),
                    quoted(&name),
                ));
            }
        }
    }
    if edits.is_empty() {
        return Some(choice);
    }
    *removed_userinfo = true;
    edits.sort_unstable_by_key(|edit| edit.0);
    let mut shown = String::new();
    let mut start = 0;
    for (offset, len, token) in edits {
        shown.push_str(&source[start..offset]);
        shown.push_str(&token);
        start = offset + len;
    }
    shown.push_str(&source[start..]);
    let mut limits = openbindings::JsonLimits::default();
    limits.max_bytes = shown.len();
    JsonValue::parse_owned_with_limits(shown.into_bytes(), limits).ok()
}

/// `choices` shows those of the kind, for the source that this is stored for.
fn listed_context(
    object: JsonRef<'_>,
    choices: Option<&ShownChoice<'_>>,
    removed_userinfo: &mut bool,
) -> (String, Json) {
    let mut names = Vec::new();
    let mut entries = Vec::new();
    for (member, redacted) in listed_members(object) {
        *removed_userinfo |= redacted.is_some();
        let token = redacted
            .as_deref()
            .map_or_else(|| member.name.text().into_owned(), quoted);
        let name = redacted
            .as_deref()
            .map(Cow::Borrowed)
            .or_else(|| member.name.as_str())
            .unwrap_or_else(|| member.name.text());
        let shown = text::visible(&name);
        let choice = choices
            .and_then(|public| public(&member.name.as_str()?, member.value))
            .and_then(|choice| redact_choice(choice, removed_userinfo));
        let (description, value) = if let Some(choice) = choice {
            let public = text::compact(&choice.text());
            (
                format!("{shown} {}", text::visible(&public)),
                Json::Laid(choice),
            )
        } else if member.value.members().is_some() {
            let (nested, value) = listed_context(member.value, None, removed_userinfo);
            let description = if nested.is_empty() {
                shown.into_owned()
            } else {
                format!("{shown} ({nested})")
            };
            (description, value)
        } else {
            (
                shown.into_owned(),
                Json::Line(vec![("masked", Json::Bool(true))]),
            )
        };
        names.push((name.to_string(), description));
        entries.push((token, value));
    }
    names.sort_by(|a, b| a.0.cmp(&b.0));
    let names = names
        .into_iter()
        .map(|(_, description)| description)
        .collect::<Vec<_>>();
    (names.join(", "), Json::Members(entries))
}
/// Whether a call uses stored context, for the source as it is.
pub(super) enum Freshness<'a> {
    Current {
        document: &'a openbindings::Document,
        kind: Cow<'a, str>,
    },
    /// No call uses it: the document is gone, or no longer has the source,
    /// or the source has another kind or data that none of it is for.
    Stale,
    /// ob cannot tell: it fetches no URL to tell, and a document it cannot
    /// read tells nothing.
    Unknown,
}
impl Freshness<'_> {
    fn stale(&self) -> Option<bool> {
        match self {
            Self::Current { .. } => Some(false),
            Self::Stale => Some(true),
            Self::Unknown => None,
        }
    }
}
/// `found` is what the record holds. Without it, only the very entry that it was
/// stored for is current.
pub(super) fn freshness<'a>(
    (record, found): (&Key, Option<&Found>),
    documents: &'a mut HashMap<String, Option<Loaded>>,
) -> Freshness<'a> {
    if obi::is_url(&record.document) {
        return Freshness::Unknown;
    }
    let loaded = documents.entry(record.document.clone()).or_insert_with(|| {
        obi::local(&record.document)
            .ok()?
            .loaded(&record.document)
            .ok()
    });
    let Some(loaded) = loaded else {
        return match std::fs::symlink_metadata(&record.document) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Freshness::Stale,
            _ => Freshness::Unknown,
        };
    };
    if loaded.validation.report().rules.get("OBI-01") != Some(&RuleStatus::Met) {
        return Freshness::Unknown;
    }
    let Some(root) = loaded.validation.document() else {
        return Freshness::Unknown;
    };
    let entry = root
        .value()
        .get("sources")
        .and_then(|s| s.get(&record.source));
    let Some((entry, kind)) = entry.and_then(|e| Some((e, e.get("kind")?.as_str()?))) else {
        return Freshness::Stale;
    };
    match Key::new(&record.document, &record.source, &kind, entry.get("data")) {
        Ok(current) if current.takes(record, found) => Freshness::Current {
            document: root,
            kind,
        },
        Ok(_) => Freshness::Stale,
        Err(_) => Freshness::Unknown,
    }
}
/// A stored document as it is typed from here, where that can be told: a
/// path under the current directory relative to it, as every other context
/// command's messages name it; any other path absolute, and a URL as stored, or as
/// the shortcut that it was given as.
/// JSON keeps the store's key, the absolute path.
pub(super) fn as_typed(document: &str) -> std::borrow::Cow<'_, str> {
    if let Some(word) = obi::word(document) {
        return word.into();
    }
    if obi::is_url(document) {
        return document.into();
    }
    let relative = std::env::current_dir().ok().and_then(|here| {
        let rest = std::path::Path::new(document).strip_prefix(here).ok()?;
        let rest = rest.to_str().filter(|r| !r.is_empty())?;
        Some(rest.to_owned())
    });
    relative.map_or(document.into(), Into::into)
}
/// Wrap at a space when possible. A name longer than the column still
/// appears in full, split between characters. Widths count characters, as
/// ob's other tables do.
fn wrapped_cell(mut cell: &str, width: usize) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        let mut used = 0;
        let mut space = None;
        for (at, character) in cell.char_indices() {
            if character == ' ' && at > 0 {
                space = Some(at);
            }
            used += 1;
            if used > width && at > 0 {
                let (line, rest) = cell.split_at(space.unwrap_or(at));
                cell = rest.strip_prefix(' ').unwrap_or(rest);
                return Some(line);
            }
        }
        (!cell.is_empty()).then(|| std::mem::take(&mut cell))
    })
}

fn write_context_table(out: &mut impl Write, table: &[[String; 4]]) -> io::Result<()> {
    let columns = crate::output::constrained_columns().unwrap_or(160);
    if columns < 8 {
        for cell in table.iter().flatten() {
            for line in wrapped_cell(cell, columns) {
                writeln!(out, "{line}")?;
            }
        }
        return Ok(());
    }
    let gap = 3.min((columns - 8) / 3);
    let available = columns - 3 * gap;
    // A long document path can use the space left after reserving up to
    // half the table for members. Short cells use only what they need.
    let mut widths = [0, 1, 2, 3].map(|i| {
        table
            .iter()
            .map(|row| row[i].chars().count())
            .max()
            .unwrap_or(0)
    });
    let mut remaining = available - (available / 2).min(widths[3]);
    let mut leading = [0, 1, 2];
    leading.sort_by_key(|&i| widths[i]);
    for (index, i) in leading.into_iter().enumerate() {
        widths[i] = widths[i].min(remaining / (3 - index));
        remaining -= widths[i];
    }
    widths[3] = available - widths[..3].iter().sum::<usize>();
    for row in table {
        let mut cells = [0, 1, 2, 3].map(|i| wrapped_cell(&row[i], widths[i]));
        loop {
            let parts = cells.each_mut().map(Iterator::next);
            let Some(last) = parts.iter().rposition(Option::is_some) else {
                break;
            };
            for (i, part) in parts[..=last].iter().enumerate() {
                let part = part.unwrap_or("");
                if i == last {
                    writeln!(out, "{part}")?;
                } else {
                    let pad = widths[i].saturating_sub(part.chars().count()) + gap;
                    write!(out, "{part}{:pad$}", "")?;
                }
            }
        }
    }
    Ok(())
}

/// The stored records, with credentials masked: all of them, or one document's,
/// or one record, `only` giving the document as typed, its store key and
/// the source. When nothing is stored for them, the document and source
/// are read as ob context set reads them ([named]).
fn list(
    store: &Store,
    only: Option<(&str, String, Option<&str>)>,
    json: bool,
    registry: &Registry,
    warnings: &Warnings,
) -> Result<u8> {
    let mut documents = HashMap::new();
    let row = |record: Key, c: &Context, choices: &Choices, renewal: bool| {
        if only
            .as_ref()
            .is_some_and(|(_, document, _)| *document != record.document)
        {
            return None;
        }
        let found = Found {
            context: c.clone(),
            choices: choices.clone(),
            renewal_places: vec![],
            left: vec![],
            given: None,
        };
        let freshness = freshness((&record, Some(&found)), &mut documents);
        let mut gone = Vec::new();
        let mut public = None;
        if let Freshness::Current { document, kind } = &freshness {
            let sources = document.value().get("sources");
            let source = sources.and_then(|all| all.get(&record.source));
            public = (registry.get(kind).zip(source))
                .map(|(provider, source)| provider.public_choices(Some(source)));
            let ops = document.value().get("operations");
            gone.extend(
                choices
                    .keys()
                    .filter(|op| ops.and_then(|m| m.get(op)).is_none())
                    .cloned(),
            );
        }
        let mut removed_userinfo = false;
        let (mut names, context) = listed_context(
            c.value().value().view(),
            public.as_ref(),
            &mut removed_userinfo,
        );
        let mut shown_choices = Vec::new();
        for (operation, choice) in choices {
            if !names.is_empty() {
                names.push_str("; ");
            }
            let (members, choice) = listed_context(
                choice.value().value().view(),
                public.as_ref(),
                &mut removed_userinfo,
            );
            names.push_str(&format!(
                "for operation {}: {members}",
                text::visible(operation)
            ));
            shown_choices.push((operation.clone(), choice));
        }
        Some((
            record,
            names,
            context,
            shown_choices,
            freshness.stale(),
            gone,
            removed_userinfo,
            renewal,
        ))
    };
    let one = match &only {
        Some((_, document, Some(source))) => Some((document.as_str(), *source)),
        _ => None,
    };
    let (rows, mut unlisted) = store.list(one, row)?;
    let mut rows: Vec<_> = rows.into_iter().flatten().collect();
    if let Some((_, document, _)) = &only {
        unlisted.retain(|record| record.may_be_of(document));
    }
    if let Some((doc, _, source)) = only
        && rows.is_empty()
        && unlisted.is_empty()
    {
        named(doc, source, warnings)?;
    }
    // Each is a warning after the report, which holds it too.
    for record in unlisted {
        warnings.add(record.warning());
    }
    rows.sort_by(|a, b| (&a.0.document, &a.0.source).cmp(&(&b.0.document, &b.0.source)));
    let mut out = crate::output::stdout();
    if json {
        let entries = rows
            .iter()
            .map(|(record, _, masked, choices, stale, gone, _, renewal)| {
                let mut fields = vec![
                    (
                        "document",
                        match obi::word(&record.document) {
                            Some(_) => Json::string(obi::reported(&record.document)),
                            None => Json::string(record.document.as_str()),
                        },
                    ),
                    ("source", Json::string(record.source.as_str())),
                    ("context", masked.clone()),
                ];
                if !choices.is_empty() {
                    fields.push((
                        "choices",
                        Json::Members(
                            choices
                                .iter()
                                .map(|(op, value)| (quoted(op), value.clone()))
                                .collect(),
                        ),
                    ));
                }
                if *renewal {
                    fields.push(("renewalTokenKept", Json::Bool(true)));
                }
                if !gone.is_empty() {
                    fields.push((
                        "staleChoices",
                        Json::Array(gone.iter().map(Json::string).collect()),
                    ));
                }
                fields.extend(stale.map(|s| ("stale", Json::Bool(s))));
                Json::Object(fields)
            });
        crate::json::write_context_list(
            &mut out,
            store.named_profile().unwrap_or("default"),
            entries,
            warnings,
        )
        .map_err(Error::output)?;
    } else {
        let mut table = vec![[
            "DOCUMENT".to_owned(),
            "SOURCE".into(),
            "STALE".into(),
            "MEMBERS".into(),
        ]];
        for (record, members, _, _, stale, gone, _, renewal) in &rows {
            let mut members = members.clone();
            if *renewal {
                if !members.is_empty() {
                    members.push_str("; ");
                }
                members.push_str("a renewal token is kept");
            }
            // Every record says whether it still applies, and one ob cannot
            // judge says so rather than passing for current.
            let stale = match stale {
                Some(false) if !gone.is_empty() => format!(
                    "choices for {}",
                    text::series(
                        &gone
                            .iter()
                            .map(|op| text::visible(op).into_owned())
                            .collect::<Vec<_>>(),
                        "and"
                    )
                ),
                Some(true) => "yes".into(),
                Some(false) => "no".into(),
                None => "not checked".into(),
            };
            table.push([
                text::visible(&as_typed(&record.document)).into_owned(),
                text::visible(&record.source).into_owned(),
                stale,
                if members.is_empty() {
                    "-".into()
                } else {
                    members
                },
            ]);
        }
        write_context_table(&mut out, &table).map_err(Error::output)?;
    }
    warnings.print(&mut crate::output::stderr())?;
    // A record is addressed by its document and source, even when the
    // listing has removed userinfo from its member names.
    for (record, _, _, _, stale, _, removed_userinfo, _) in &rows {
        let reason = if *stale == Some(true) {
            "stale context, which no call uses"
        } else if *removed_userinfo {
            "the stored context with redacted member names"
        } else {
            continue;
        };
        // A bare word can resolve to a shortcut once the file disappears.
        // Include the file operand explicitly, also for a file named "-".
        let operand = as_typed(&record.document);
        let operand = if !obi::is_url(&record.document)
            && (crate::install::interfaces::is_word(&operand) || operand == "-")
        {
            format!("./{operand}").into()
        } else {
            operand
        };
        // A directory in place of a former link can make a parent
        // component select another row. Check the suggested operand.
        if !obi::is_url(&record.document)
            && document_name(&operand).as_deref().ok() != Some(record.document.as_str())
        {
            crate::output::diagnostic(
                &mut crate::output::stderr(),
                "hint",
                format!(
                    "the stored path {} no longer selects this record. Check the path before removing any context",
                    text::name(&record.document)
                ),
            )?;
            continue;
        }
        let hint = removal_hint(
            &text::document_argument(&operand),
            &record.source,
            None,
            reason,
        );
        crate::output::diagnostic(&mut crate::output::stderr(), "hint", hint)?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(text: &str) -> Context {
        parse(text.as_bytes()).ok().unwrap()
    }
    fn json(context: &Context) -> serde_json::Value {
        serde_json::from_str(&context.value().value().text()).unwrap()
    }
    #[test]
    fn temporary_members_follow_open_objects_and_withholding() {
        let earlier = context(r#"{"a/b":{"~name":"one"}}"#);
        let open = ["/a~1b".to_owned()];
        let same = context(r#"{"a\/b":{"~n\u0061me":"one","other":2}}"#);
        assert!(reuses(&earlier, &earlier, &same, &open));
        let other = context(r#"{"a/b":{"other":2}}"#);
        assert!(reuses(&earlier, &earlier, &other, &[]));
        assert!(!reuses(&earlier, &earlier, &other, &open));
        let withheld = without(&earlier, &["/a~1b/~0name".to_owned()])
            .ok()
            .unwrap();
        assert!(!reuses(&earlier, &withheld, &same, &open));
        assert!(reuses(&withheld, &withheld, &withheld, &open));
    }

    /// C2: what a challenge's schema leaves open, named by the walk that
    /// answered it, is added to member by member, so credentials accumulate
    /// by origin and by scheme; every other member an answer gives replaces
    /// what is held whole, such as a closed server or an exact security
    /// set; a member the answer does not give is kept, every name and
    /// value spelled as it was.
    #[test]
    fn an_answer_is_added_where_its_schema_leaves_an_object_open() {
        let held = context(
            r#"{"server":{"url":"https://a.test"},"security":["api_key"],"credentials":{"https://a.test":{"api_key":"k","basic":{"username":"u","password":"p"}}},"z\u006fne":1.50}"#,
        );
        let answer = context(
            r#"{"server":{"baseUrl":"https://b.test"},"security":["basic"],"credentials":{"https://a.test":{"basic":{"username":"v","password":"q"}},"https://b.test":{"api_key":"l"}}}"#,
        );
        let open = [
            "/credentials".to_owned(),
            "/credentials/https:~1~1a.test".to_owned(),
        ];
        let both = merged(Some(&held), &answer, &open).ok().unwrap();
        assert_eq!(
            json(&both),
            serde_json::json!({
                "server": {"baseUrl": "https://b.test"},
                "security": ["basic"],
                "credentials": {
                    "https://a.test": {"api_key": "k", "basic": {"username": "v", "password": "q"}},
                    "https://b.test": {"api_key": "l"}
                },
                "zone": serde_json::from_str::<serde_json::Value>("1.50").unwrap()
            })
        );
        assert!(both.value().value().text().contains(r#""z\u006fne":1.50"#));
        // With nothing open, each member is replaced whole, as before.
        assert_eq!(
            json(&merged(Some(&held), &answer, &[]).ok().unwrap())["credentials"],
            json(&answer)["credentials"]
        );
    }
    /// I08: what ob holds, less the credentials a server rejected, named by
    /// where the context held them; everything else, an empty object left
    /// behind included, as it was spelled.
    #[test]
    fn rejected_credentials_are_withheld_and_nothing_else() {
        let held = context(
            r#"{"note":"x","credentials":{"https://a.test":{"api_key":"k","bearer":"t"},"https://b.test":{"api_key":"l"}},"z\u006fne":1.50}"#,
        );
        let places = [
            "/credentials/https:~1~1a.test/api_key".to_owned(),
            "/credentials/https:~1~1b.test/api_key".to_owned(),
            "/absent/member".to_owned(),
        ];
        let kept = without(&held, &places).ok().unwrap();
        assert_eq!(
            json(&kept),
            serde_json::json!({
                "note": "x",
                "credentials": {"https://a.test": {"bearer": "t"}, "https://b.test": {}},
                "zone": serde_json::from_str::<serde_json::Value>("1.50").unwrap()
            })
        );
        assert!(kept.value().value().text().contains(r#""z\u006fne":1.50"#));
    }
}
