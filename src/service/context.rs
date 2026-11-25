use super::store::{Key, Store, Stored, document_name};
use super::*;
use crate::json::Json;
use openbindings::{Evidence, JsonLimits, JsonRef, JsonValue};
use openbindings_context::Context;
use std::collections::HashMap;
use std::io::{IsTerminal, Read};

pub(super) fn parse(bytes: &[u8]) -> Result<Context> {
    object(bytes, "context")
}
/// A context object read from `label` (`<value>`, `--context`): one JSON
/// object. A problem is described without any of the bytes, which can hold
/// a secret.
fn object(bytes: &[u8], label: &str) -> Result<Context> {
    let value = JsonValue::parse(bytes).map_err(|e| {
        Error::usage(if e.kind() == openbindings::InputErrorKind::Limit {
            format!("{label} exceeds the JSON admission limit ({})", e.code())
        } else {
            format!("{label} is not JSON: {e}")
        })
    })?;
    Context::try_from(value).map_err(|e| {
        Error::usage(match e {
            openbindings_context::ContextShapeError::ExpectedObject => {
                format!("{label} is not a JSON object")
            }
            _ => format!("{label} repeats a member name in one object"),
        })
    })
}
/// The context object `arg` gives, `-` or `@FILE`, named `label` in messages.
pub(crate) async fn supplied(arg: &str, label: &'static str) -> Result<Context> {
    let typed = arg == "-" && io::stdin().is_terminal();
    let _echo = prompt::hidden(typed)?;
    if typed {
        prompt::reading("the context object", ", not echoed")?;
    }
    let arg = arg.to_owned();
    read_on_worker(move || read_context(&arg, label)).await
}
fn read_context(arg: &str, label: &str) -> Result<Context> {
    let mut data = Vec::new();
    let limit = JsonLimits::default().max_bytes as u64 + 1;
    if arg == "-" {
        io::stdin().lock().take(limit).read_to_end(&mut data)?;
    } else {
        let path = arg
            .strip_prefix('@')
            .filter(|p| !p.is_empty())
            .ok_or_else(|| Error::usage(format!("{label} takes @FILE or -")))?;
        let shown = text::visible(path);
        std::fs::File::open(path)
            .map_err(|e| {
                Error::usage(if e.kind() == io::ErrorKind::NotFound {
                    format!("{label} file {shown} does not exist")
                } else {
                    format!("cannot read {shown}: {}", obi::reason(&e))
                })
            })?
            .take(limit)
            .read_to_end(&mut data)
            .map_err(|e| Error::usage(format!("cannot read {shown}: {}", obi::reason(&e))))?;
    }
    object(&data, label)
}
/// The entry stored context belongs to. A source the document does not
/// have gets its likely correction, or else the list of the sources it has,
/// as an unknown operation gets the list of operations.
fn key(doc: &str, source: &str, warnings: &Warnings) -> Result<Key> {
    let loaded = read(doc, warnings)?;
    let entry = entry(doc, &loaded, source)?;
    let kind = entry
        .get("kind")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::usage("source entry has no readable kind"))?;
    Key::new(doc, source, kind, entry.get("data"))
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
fn entry<'a>(doc: &str, loaded: &'a Loaded, source: &str) -> Result<JsonRef<'a>> {
    let sources = sources_of(doc, loaded)?.value().get("sources");
    sources
        .and_then(|s| s.get(source))
        .ok_or_else(|| unknown_source(doc, source, sources))
}
/// When nothing is stored for what a command names, the document and, if
/// given, the source, as ob context set reads them: so a document ob cannot
/// read, or a mistyped key, is not reported as listed or removed (choice
/// 73). A stored record needs neither: it outlives its document.
fn named(doc: &str, source: Option<&str>, warnings: &Warnings) -> Result<()> {
    let loaded = read(doc, warnings)?;
    match source {
        Some(source) => entry(doc, &loaded, source).map(|_| ()),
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
            loaded.validation.report().evidence.get("OBI-01") == Some(&Evidence::Met)
                && d.value().view().members().is_some()
        })
        .ok_or_else(|| crate::findings::unreadable(loaded, &copyable(doc)).into())
}
/// The refusal of a source key the document does not have, in the one form
/// every name that identifies nothing takes (ob help documents, Names).
fn unknown_source(doc: &str, source: &str, sources: Option<JsonRef<'_>>) -> Error {
    let names: Vec<_> = sources
        .and_then(JsonRef::members)
        .into_iter()
        .flatten()
        .filter_map(|m| m.name.as_str())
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
    err.hints.extend(fallback.hint);
    err
}
/// The summary of storing context (STYLE S7): what it changed, by member
/// name, beside what was stored for the entry before, or "no change".
pub(super) fn stored_message(stored: &Stored, doc: &str, source: &str) -> Result<()> {
    if !stored.changed {
        writeln!(crate::output::stderr(), "no change")?;
        return Ok(());
    }
    let source = text::visible(source);
    let mut line = format!("stored context for {} {source}", obi::label(doc));
    if stored.earlier {
        line.push_str(&format!(
            "; replaced the context stored when {source} had a different kind or data"
        ));
    }
    for (verb, names) in [
        ("replaced", &stored.replaced),
        ("added", &stored.added),
        ("kept", &stored.kept),
        ("removed", &stored.removed),
    ] {
        if !names.is_empty() {
            let shown: Vec<_> = names.iter().map(|n| text::visible(n)).collect();
            line.push_str(&format!(
                "; {verb} {} member{}: {}",
                names.len(),
                if names.len() == 1 { "" } else { "s" },
                shown.join(", ")
            ));
        }
    }
    writeln!(crate::output::stderr(), "{line}")?;
    Ok(())
}
/// Each member's decoded name, and its name and value as spelled.
type Entry<'a> = (Option<openbindings::JsonStringRef<'a>>, &'a str, &'a str);
fn entries(c: &Context) -> Vec<Entry<'_>> {
    c.value()
        .value()
        .view()
        .members()
        .into_iter()
        .flatten()
        .map(|m| (m.name.as_string(), m.name.text(), m.value.text()))
        .collect()
}
/// `acquired`'s members added to `base`: a member both have takes
/// `acquired`'s value, in `base`'s place; the rest of `acquired` follows.
/// Every name and value keeps its exact spelling.
pub(super) fn merged(base: Option<&Context>, acquired: &Context) -> Result<Context> {
    let Some(base) = base else {
        return Ok(acquired.clone());
    };
    let (old, new) = (entries(base), entries(acquired));
    let mut parts = vec![];
    for (name, token, value) in &old {
        let value = new
            .iter()
            .find(|(n, ..)| n == name)
            .map_or(*value, |(_, _, v)| *v);
        parts.push(format!("{token}:{value}"));
    }
    for (name, token, value) in &new {
        if !old.iter().any(|(n, ..)| n == name) {
            parts.push(format!("{token}:{value}"));
        }
    }
    parse(format!("{{{}}}", parts.join(",")).as_bytes())
}
pub(super) fn run(id: CommandId, m: &ArgMatches, warnings: &Warnings) -> Result<u8> {
    let store = Store::configured()?;
    let doc = arg(m, "obi");
    let source = arg(m, "source");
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
            return list(&store, only, arg(m, "format") == "json", warnings);
        }
        CommandId::ContextSet => {
            let key = key(doc, source, warnings)?;
            let value = runtime()?.block_on(async {
                tokio::select! { biased;
                    signal = tokio::signal::ctrl_c() => { signal?; Err(Error::new(130,"","cancelled")) },
                    value = supplied(arg(m,"value"), "<value>") => value,
                }
            })?;
            stored_message(&store.set(&key, &value)?, doc, source)?;
        }
        CommandId::ContextRemove => {
            // A stored record is removed whatever the document now holds,
            // so a stale one is removed too (choice 73).
            let (shown, key) = (obi::label(doc), text::visible(source));
            if store.remove(doc, source)? {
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
/// The object stored for a document and source, every token as stored,
/// for a test that checks what was stored: ob itself never prints a stored
/// value, since the kind that asked for it is its only reader (choice 71).
#[cfg(test)]
pub(crate) fn stored_text(doc: &str, source: &str) -> Option<String> {
    let store = Store::configured().ok()?;
    let document = document_name(doc).ok()?;
    let text = |_, context: &Context| context.value().value().text().to_owned();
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
                .map(str::to_owned)
                .unwrap_or_else(|| m.name.text().into());
            (name, m.value)
        })
        .collect();
    fields.sort_by(|a, b| a.0.cmp(&b.0));
    fields
}
/// The object with each value shown as {"masked": true}, every name as spelled.
fn masked(c: &Context) -> Json {
    Json::Members(
        c.value()
            .value()
            .view()
            .members()
            .into_iter()
            .flatten()
            .map(|m| {
                (
                    m.name.text().to_owned(),
                    Json::Line(vec![("masked", Json::Bool(true))]),
                )
            })
            .collect(),
    )
}
/// Column widths for a table whose cells are shown in full: a long path
/// pushes its column out rather than its row (INVENTORY S8-2).
fn full_widths<const N: usize>(rows: &[[String; N]]) -> Vec<usize> {
    (0..N)
        .map(|i| {
            rows.iter()
                .map(|row| row[i].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect()
}
/// Whether stored context still matches its source's entry, so a call uses it.
enum Freshness {
    Current,
    /// No call uses it: the document is gone, or no longer has the source,
    /// or the source has another kind or data.
    Stale,
    /// ob cannot tell: it fetches no URL to tell, and a document it cannot
    /// read tells nothing.
    Unknown,
}
impl Freshness {
    fn stale(&self) -> Option<bool> {
        match self {
            Self::Current => Some(false),
            Self::Stale => Some(true),
            Self::Unknown => None,
        }
    }
}
fn freshness(record: &Key, documents: &mut HashMap<String, Option<Loaded>>) -> Freshness {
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
    if loaded.validation.report().evidence.get("OBI-01") != Some(&Evidence::Met) {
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
    match Key::new(&record.document, &record.source, kind, entry.get("data")) {
        Ok(current) if current.same_entry(record) => Freshness::Current,
        Ok(_) => Freshness::Stale,
        Err(_) => Freshness::Unknown,
    }
}
/// A stored document as it is typed from here, where that can be told: a
/// path under the current directory relative to it, as every other context
/// command's messages name it; any other path absolute, and a URL as stored.
/// JSON keeps the store's key, the absolute path.
pub(super) fn as_typed(document: &str) -> std::borrow::Cow<'_, str> {
    if obi::is_url(document) {
        return document.into();
    }
    let relative = std::env::current_dir().ok().and_then(|here| {
        let rest = std::path::Path::new(document).strip_prefix(here).ok()?;
        rest.to_str().filter(|r| !r.is_empty()).map(str::to_owned)
    });
    relative.map_or(document.into(), Into::into)
}
/// The stored records, every value masked: all of them, or one document's,
/// or one record, `only` giving the document as typed, its store key and
/// the source. When nothing is stored for them, the document and source
/// are read as ob context set reads them ([named]).
fn list(
    store: &Store,
    only: Option<(&str, String, Option<&str>)>,
    json: bool,
    warnings: &Warnings,
) -> Result<u8> {
    let mut documents = HashMap::new();
    let row = |record: Key, c: &Context| {
        let names: Vec<_> = members(c).into_iter().map(|(name, _)| name).collect();
        (record, names, masked(c))
    };
    let one = match &only {
        Some((_, document, Some(source))) => Some((document.as_str(), *source)),
        _ => None,
    };
    let (mut rows, mut unlisted) = store.list(one, row)?;
    if let Some((_, document, _)) = &only {
        rows.retain(|(record, ..)| &record.document == document);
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
    let rows: Vec<_> = rows
        .into_iter()
        .map(|(record, names, masked)| {
            let stale = freshness(&record, &mut documents).stale();
            (record, names, masked, stale)
        })
        .collect();
    let mut out = crate::output::stdout();
    if json {
        let entries = rows.iter().map(|(record, _, masked, stale)| {
            let mut fields = vec![
                ("document", Json::string(record.document.as_str())),
                ("source", Json::string(record.source.as_str())),
                ("context", masked.clone()),
            ];
            fields.extend(stale.map(|s| ("stale", Json::Bool(s))));
            Json::Object(fields)
        });
        crate::json::write_list(&mut out, "contexts", entries, warnings).map_err(Error::output)?;
    } else {
        let mut table = vec![[
            "DOCUMENT".to_owned(),
            "SOURCE".into(),
            "MEMBERS".into(),
            "STALE".into(),
        ]];
        for (record, names, _, stale) in &rows {
            let members = names
                .iter()
                .map(|n| text::visible(n).into_owned())
                .collect::<Vec<_>>()
                .join(", ");
            // Every record says whether it still applies, and one ob cannot
            // judge says so rather than passing for current.
            let stale = match stale {
                Some(true) => "yes",
                Some(false) => "no",
                None => "not checked",
            };
            table.push([
                text::visible(&as_typed(&record.document)).into_owned(),
                text::visible(&record.source).into_owned(),
                if members.is_empty() {
                    "-".into()
                } else {
                    members
                },
                stale.into(),
            ]);
        }
        let widths = full_widths(&table);
        for row in table {
            writeln!(out, "{}", crate::output::row(&row, &widths)).map_err(Error::output)?;
        }
    }
    warnings.print(&mut crate::output::stderr())?;
    let stale: Vec<_> = rows.iter().filter(|r| r.3 == Some(true)).collect();
    let hint = match stale.as_slice() {
        [] => None,
        [(record, ..)] => Some(format!(
            "ob context remove {} {} removes stale context, which no call uses",
            text::document_argument(&as_typed(&record.document)),
            text::shell(&record.source)
        )),
        _ => Some(
            "ob context remove <obi> <source> removes stale context, which no call uses".into(),
        ),
    };
    if let Some(hint) = hint {
        crate::output::diagnostic(&mut crate::output::stderr(), "hint", hint)?;
    }
    Ok(0)
}
