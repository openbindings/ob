use super::store::{Key, Lookup, Store, Stored, document_name};
use super::*;
use openbindings::{Evidence, JsonLimits, JsonRef, JsonValue};
use openbindings_context::Context;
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
/// The entry stored context belongs to. Setting context for a source the
/// document does not have yet points to ob source add, which takes it for
/// the source it adds; a likely misspelling gets only its correction.
fn key(doc: &str, source: &str, setting: bool) -> Result<Key> {
    document_name(doc)?;
    let loaded = load(doc).map_err(|mut e| {
        if e.status != 3 {
            e.status = 2;
        }
        e
    })?;
    let valid_json = loaded.validation.report().evidence.get("OBI-01") == Some(&Evidence::Met);
    let root = loaded
        .validation
        .document()
        .filter(|_| valid_json)
        .ok_or_else(|| {
            Error::usage(format!(
                "cannot read a source entry from {}",
                text::visible(doc)
            ))
            .hint(format!(
                "ob validate {} lists the findings",
                text::shell(doc)
            ))
        })?;
    let sources = root.value().get("sources");
    let entry = sources.and_then(|s| s.get(source)).ok_or_else(|| {
        let names = sources
            .and_then(JsonRef::members)
            .into_iter()
            .flatten()
            .filter_map(|m| m.name.as_str());
        let mut err = Error::usage(format!(
            "no source named {} in {}",
            quoted(source),
            text::visible(doc)
        ));
        if let Some(name) = suggestion(source, names) {
            err.hints
                .push(format!("did you mean {}?", text::visible(name)));
        } else if setting {
            err.hints.push(format!(
                "ob source add {} {} --context @FILE",
                text::shell(doc),
                text::shell(source)
            ));
        }
        err
    })?;
    let kind = entry
        .get("kind")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::usage("source entry has no readable kind"))?;
    Key::new(doc, source, kind, entry.get("data"))
}
/// The summary of storing context (STYLE S7): what it changed, by member
/// name, or "no change".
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
    let missing = || {
        Error::usage(format!(
            "no context stored for {} {}",
            text::visible(doc),
            text::visible(source)
        ))
    };
    match id {
        CommandId::ContextSet => {
            let key = key(doc, source, true)?;
            let value = runtime()?.block_on(async {
                tokio::select! { biased;
                    signal = tokio::signal::ctrl_c() => { signal?; Err(Error::new(130,"","cancelled")) },
                    value = supplied(arg(m,"value"), "<value>") => value,
                }
            })?;
            stored_message(&store.set(&key, &value)?, doc, source)?;
        }
        CommandId::ContextShow => {
            let key = key(doc, source, false)?;
            let value = match store.lookup(&key)? {
                Lookup::Found(value) => value,
                Lookup::OtherEntry => {
                    return Err(Error::usage(format!(
                        "the context stored for {} {} was acquired when {} had a different kind or data",
                        text::visible(doc),
                        text::visible(source),
                        text::visible(source)
                    ))
                    .hint(format!(
                        "ob context set {} {} - stores it again for the source as it is now",
                        text::shell(doc),
                        text::shell(source)
                    )));
                }
                Lookup::Absent => return Err(missing()),
            };
            let reveal = m.get_flag("reveal");
            if arg(m, "format") == "json" {
                report_one(
                    &mut io::stdout().lock(),
                    &key.document,
                    source,
                    &value,
                    reveal,
                )
                .map_err(Error::output)?;
            } else {
                let mut out = io::stdout().lock();
                writeln!(out, "{} {}", text::visible(doc), text::visible(source))
                    .map_err(Error::output)?;
                for (name, val) in members(&value) {
                    writeln!(
                        out,
                        "  {}   {}",
                        text::visible(&name),
                        if reveal {
                            text::compact(val.text())
                        } else {
                            "(masked)".into()
                        }
                    )
                    .map_err(Error::output)?;
                }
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
fn masked(c: &Context) -> String {
    let fields = c
        .value()
        .value()
        .view()
        .members()
        .into_iter()
        .flatten()
        .map(|m| format!("{}: {{\"masked\": true}}", m.name.text()))
        .collect::<Vec<_>>();
    format!("{{{}}}", fields.join(", "))
}
fn report_fields(doc: &str, source: &str, context: &str, indent: &str) -> String {
    format!(
        "{indent}\"document\": {},\n{indent}\"source\": {},\n{indent}\"context\": {context}",
        quoted(doc),
        quoted(source)
    )
}
fn report_one(
    out: &mut impl Write,
    doc: &str,
    source: &str,
    c: &Context,
    reveal: bool,
) -> io::Result<()> {
    writeln!(
        out,
        "{{\n  \"formatVersion\": 1,\n{}\n}}",
        report_fields(
            doc,
            source,
            &if reveal {
                text::compact(c.value().value().text())
            } else {
                masked(c)
            },
            "  "
        )
    )
}
fn list(store: &Store, json: bool) -> Result<u8> {
    let mut out = io::stdout().lock();
    if json {
        let mut rows = store.list(|doc, source, c| (doc, source, masked(c)))?;
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        let rows = rows
            .into_iter()
            .map(|(doc, source, masked)| {
                format!(
                    "    {{\n{}\n    }}",
                    report_fields(&doc, &source, &masked, "      ")
                )
            })
            .collect::<Vec<_>>();
        let content = if rows.is_empty() {
            String::new()
        } else {
            format!("\n{}\n  ", rows.join(",\n"))
        };
        writeln!(
            out,
            "{{\n  \"formatVersion\": 1,\n  \"contexts\": [{content}]\n}}"
        )
        .map_err(Error::output)?;
    } else {
        let mut rows = store.list(|doc, source, c| {
            (
                text::visible(&doc).into_owned(),
                text::visible(&source).into_owned(),
                members(c)
                    .into_iter()
                    .map(|(k, _)| text::visible(&k).into_owned())
                    .collect::<Vec<_>>()
                    .join(", "),
            )
        })?;
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        rows.insert(0, ("DOCUMENT".into(), "SOURCE".into(), "MEMBERS".into()));
        let rows: Vec<_> = rows
            .into_iter()
            .map(|(doc, source, members)| [doc, source, members])
            .collect();
        let widths = crate::output::widths(rows.iter().map(|row| row.as_slice()));
        for row in rows {
            writeln!(out, "{}", crate::output::row(&row, &widths)).map_err(Error::output)?;
        }
    }
    Ok(0)
}
