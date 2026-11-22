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
    let _echo = prompt::hidden(arg == "-" && io::stdin().is_terminal())?;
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
fn key(doc: &str, source: &str) -> Result<Key> {
    document_name(doc)?;
    let loaded = load(doc).map_err(|mut e| {
        if e.status != 3 {
            e.status = 2;
        }
        e
    })?;
    let root = sources_of(&loaded).ok_or_else(|| {
        Error::usage(format!(
            "cannot read a source entry from {}",
            text::visible(doc)
        ))
        .hint(format!("ob validate {} lists the findings", copyable(doc)))
    })?;
    let sources = root.value().get("sources");
    let entry = sources
        .and_then(|s| s.get(source))
        .ok_or_else(|| unknown_source(doc, source, sources))?;
    let kind = entry
        .get("kind")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::usage("source entry has no readable kind"))?;
    Key::new(doc, source, kind, entry.get("data"))
}
/// The document's root, when its source entries can be read from it.
fn sources_of(loaded: &Loaded) -> Option<&openbindings::Document> {
    let valid_json = loaded.validation.report().evidence.get("OBI-01") == Some(&Evidence::Met);
    loaded.validation.document().filter(|_| valid_json)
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
        text::visible(doc)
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
        list: Some(format!("ob source list {}", copyable(doc))),
    }
    .fallback();
    err.message.push_str(&fallback.clause);
    err.details = fallback.details;
    err.hints.extend(fallback.hint);
    err
}
/// Nothing is stored for the document and source: a source the document
/// does not have gets its correction, as ob context set gives it; otherwise,
/// the command that lists what is stored. The document is read only for the
/// correction: a record outlives the document it was stored for.
fn nothing_stored(doc: &str, source: &str) -> Error {
    if let Ok(loaded) = load(doc)
        && let Some(root) = sources_of(&loaded)
    {
        let sources = root.value().get("sources");
        if sources.and_then(|s| s.get(source)).is_none() {
            return unknown_source(doc, source, sources);
        }
    }
    Error::usage(format!(
        "no context stored for {} {}",
        text::visible(doc),
        text::visible(source)
    ))
    .hint("ob context list lists the stored context")
}
/// The summary of storing context (STYLE S7): what it changed, by member
/// name, beside what was stored for the entry before, or "no change".
pub(super) fn stored_message(stored: &Stored, doc: &str, source: &str) -> Result<()> {
    if !stored.changed {
        writeln!(io::stderr(), "no change")?;
        return Ok(());
    }
    let source = text::visible(source);
    let mut line = format!("stored context for {} {source}", text::visible(doc));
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
    writeln!(io::stderr(), "{line}")?;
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
pub(super) fn run(id: CommandId, m: &ArgMatches) -> Result<u8> {
    let store = Store::configured()?;
    if id == CommandId::ContextList {
        return list(&store, arg(m, "format") == "json");
    }
    let doc = arg(m, "obi");
    let source = arg(m, "source");
    let missing = || nothing_stored(doc, source);
    match id {
        CommandId::ContextSet => {
            let key = key(doc, source)?;
            let value = runtime()?.block_on(async {
                tokio::select! { biased;
                    signal = tokio::signal::ctrl_c() => { signal?; Err(Error::new(130,"","cancelled")) },
                    value = supplied(arg(m,"value"), "<value>") => value,
                }
            })?;
            stored_message(&store.set(&key, &value)?, doc, source)?;
        }
        CommandId::ContextShow => {
            // The record for the document and source, whichever entry it was
            // stored for, as ob context list lists it.
            let Some((record, value)) = store.record(&document_name(doc)?, source)? else {
                return Err(missing());
            };
            let freshness = freshness(&record, &mut HashMap::new());
            let reveal = m.get_flag("reveal");
            let mut out = io::stdout().lock();
            if arg(m, "format") == "json" {
                let mut fields = vec![
                    ("formatVersion", Json::Number(1)),
                    ("document", Json::string(record.document.as_str())),
                    ("source", Json::string(source)),
                    (
                        "context",
                        if reveal {
                            Json::Laid(value.value().value().clone())
                        } else {
                            masked(&value)
                        },
                    ),
                ];
                fields.extend(freshness.stale().map(|s| ("stale", Json::Bool(s))));
                let report = Json::Object(fields);
                crate::json::write(&mut out, &report).map_err(Error::output)?;
            } else {
                writeln!(out, "{} {}", text::visible(doc), text::visible(source))
                    .map_err(Error::output)?;
                // Values start in one column (STYLE S9).
                let rows: Vec<_> = members(&value)
                    .into_iter()
                    .map(|(name, val)| {
                        [
                            text::visible(&name).into_owned(),
                            if reveal {
                                text::visible(&text::compact(val.text())).into_owned()
                            } else {
                                "(masked)".into()
                            },
                        ]
                    })
                    .collect();
                let widths = full_widths(&rows);
                for row in rows {
                    writeln!(out, "  {}", crate::output::row(&row, &widths))
                        .map_err(Error::output)?;
                }
            }
            drop(out);
            if let Freshness::Stale { why, kept } = freshness {
                let mut err = io::stderr().lock();
                crate::output::diagnostic(
                    &mut err,
                    "warning",
                    format_args!(
                        "the context stored for {} {} no longer applies, since {why}, so no call uses it",
                        text::visible(doc),
                        text::visible(source)
                    ),
                )?;
                let next = if kept {
                    format!(
                        "ob context set {} {} - stores an object for the source as it is now",
                        copyable(doc),
                        text::shell(source)
                    )
                } else {
                    format!(
                        "ob context remove {} {} removes it",
                        copyable(doc),
                        text::shell(source)
                    )
                };
                crate::output::diagnostic(&mut err, "hint", next)?;
            }
        }
        CommandId::ContextRemove => {
            if !store.remove(doc, source)? {
                return Err(missing());
            }
            writeln!(
                io::stderr(),
                "removed the context stored for {} {}",
                text::visible(doc),
                text::visible(source)
            )?;
        }
        _ => unreachable!("context dispatch"),
    }
    Ok(0)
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
    /// or the source has another kind or data. `kept` says whether the
    /// document still has the source.
    Stale {
        why: String,
        kept: bool,
    },
    /// ob cannot tell: it fetches no URL to tell, and a document it cannot
    /// read tells nothing.
    Unknown,
}
impl Freshness {
    fn stale(&self) -> Option<bool> {
        match self {
            Self::Current => Some(false),
            Self::Stale { .. } => Some(true),
            Self::Unknown => None,
        }
    }
}
fn freshness(record: &Key, documents: &mut HashMap<String, Option<Loaded>>) -> Freshness {
    if obi::is_url(&record.document) {
        return Freshness::Unknown;
    }
    let source = text::visible(&record.source);
    let loaded = documents
        .entry(record.document.clone())
        .or_insert_with(|| obi::Reader::default().read(&record.document).ok());
    let Some(loaded) = loaded else {
        return match std::fs::symlink_metadata(&record.document) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Freshness::Stale {
                why: "its document no longer exists".into(),
                kept: false,
            },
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
        return Freshness::Stale {
            why: format!("the document no longer has source {source}"),
            kept: false,
        };
    };
    match Key::new(&record.document, &record.source, kind, entry.get("data")) {
        Ok(current) if current.same_entry(record) => Freshness::Current,
        Ok(_) => Freshness::Stale {
            why: format!("it was acquired when {source} had a different kind or data"),
            kept: true,
        },
        Err(_) => Freshness::Unknown,
    }
}
/// A stored document as it is typed from here, where that can be told: a
/// path under the current directory relative to it, as every other context
/// command's messages name it; any other path absolute, and a URL as stored.
/// JSON keeps the store's key, the absolute path.
fn as_typed(document: &str) -> std::borrow::Cow<'_, str> {
    if obi::is_url(document) {
        return document.into();
    }
    let relative = std::env::current_dir().ok().and_then(|here| {
        let rest = std::path::Path::new(document).strip_prefix(here).ok()?;
        rest.to_str().filter(|r| !r.is_empty()).map(str::to_owned)
    });
    relative.map_or(document.into(), Into::into)
}
fn list(store: &Store, json: bool) -> Result<u8> {
    let mut documents = HashMap::new();
    let mut rows = store.list(|record, c| {
        let names: Vec<_> = members(c).into_iter().map(|(name, _)| name).collect();
        (record, names, masked(c))
    })?;
    rows.sort_by(|a, b| (&a.0.document, &a.0.source).cmp(&(&b.0.document, &b.0.source)));
    let rows: Vec<_> = rows
        .into_iter()
        .map(|(record, names, masked)| {
            let stale = freshness(&record, &mut documents).stale();
            (record, names, masked, stale)
        })
        .collect();
    let mut out = io::stdout().lock();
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
        crate::json::write_list(&mut out, "contexts", entries).map_err(Error::output)?;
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
        crate::output::diagnostic(&mut io::stderr().lock(), "hint", hint)?;
    }
    Ok(0)
}
