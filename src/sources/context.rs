//! Context belongs to the document path, source key, and exact kind/data pair.
//! Source and service commands use the same credential store.
use super::*;
use crate::values;
use openbindings_context::Context;

/// A profile may have been selected only for the command printing
/// this advice. A pasted command must not replace another profile's data.
pub(super) fn preview_profile() -> Option<&'static str> {
    crate::service::store::explicit_profile().unwrap_or(Some("a valid profile"))
}

pub(super) fn set_command(
    path: &str,
    source: &str,
    operation: Option<&str>,
    value: &str,
) -> String {
    let doc = hint_document(path);
    let key = text::shell(source);
    let option = operation
        .map(|op| {
            let sep = if op.starts_with('-') { "=" } else { " " };
            format!(" --operation{sep}{}", text::shell(op))
        })
        .unwrap_or_default();
    if preview_profile().is_some() {
        format!("ob context set --dry-run{option} -- {doc} {key} {value}")
    } else {
        format!("ob context set {doc} {key}{option} {value}")
    }
}

pub(super) fn set_hint(path: &str, key: &str, new_entry: bool) -> String {
    let value = if new_entry {
        "-".into()
    } else {
        text::shell("@FILE")
    };
    let command = set_command(path, key, None, &value);
    if let Some(name) = preview_profile() {
        format!("with OB_PROFILE set to {name}, preview context for this source with {command}")
    } else if new_entry {
        format!("{command} stores context for the new entry")
    } else {
        format!("{command} supplies context for this source")
    }
}

/// The kind data `arg` gives as `option`.
pub(super) fn read_value(arg: &str, option: &str) -> Result<JsonValue> {
    Ok(values::one(arg, option, values::Takes::Object)?)
}
/// The --context of this run, read as every command reads one.
pub(super) fn supplied(m: &ArgMatches) -> Result<Option<Context>> {
    let Some(given) = arg(m, "context") else {
        return Ok(None);
    };
    let read = crate::service::context::supplied(given, "--context", one(m, "obi"));
    Ok(Some(runtime()?.block_on(read)?))
}
/// Where context for this entry would be kept, as the store's question names
/// it (STYLE S4).
pub(super) fn destination(path: &str, id: &str, source: JsonRef<'_>) -> Result<String> {
    Ok(crate::service::store::Store::configured()?.destination(&key(path, id, source)?)?)
}
pub(super) fn same(a: Option<JsonRef<'_>>, b: Option<JsonRef<'_>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.to_owned().semantic_eq(&b.to_owned()) == Some(true),
        _ => false,
    }
}
fn kind<'a>(source: JsonRef<'a>, id: &str) -> Result<std::borrow::Cow<'a, str>> {
    source.get("kind").and_then(JsonRef::as_str).ok_or_else(|| {
        Error::refuse(format!("source {} has no exact kind", text::visible(id)))
            .hint("set its kind to the original kind name")
    })
}

fn key(path: &str, id: &str, source: JsonRef<'_>) -> Result<crate::service::store::Key> {
    Ok(crate::service::store::Key::new(
        path,
        id,
        &kind(source, id)?,
        source.get("data"),
    )?)
}

pub(super) fn load(path: &str, id: &str, source: JsonRef<'_>) -> Result<Option<Context>> {
    if path == "-" {
        return Ok(None);
    }
    Ok(crate::service::store::Store::configured()?.get(
        path,
        id,
        &kind(source, id)?,
        source.get("data"),
    )?)
}
pub(super) fn record(
    path: &str,
    id: &str,
    source: JsonRef<'_>,
) -> Result<Option<crate::service::store::Found>> {
    Ok(crate::service::store::Store::configured()?.get_record(
        path,
        id,
        &kind(source, id)?,
        source.get("data"),
    )?)
}
/// A dry run's warning for each source of `keys` in `old` whose stored
/// context the edit would remove, in the words every edit uses (STYLE S5).
pub(super) fn would_remove(path: &str, old: &Document, keys: &[String]) -> Result<Vec<Warning>> {
    let mut warnings = Vec::new();
    for key in keys {
        let source = old.value().get("sources").and_then(|s| s.get(key));
        if let Some(source) = source
            && load(path, key, source)?.is_some()
        {
            warnings.push(Warning::new(format!(
                "the context stored for source {} would be removed; ob context list {} {} shows it",
                text::visible(key),
                hint_document(path),
                text::shell(key)
            )));
        }
    }
    Ok(warnings)
}
/// What an edit does to stored context: the sources whose context goes with
/// their old entry, context acquired at a terminal to store against the
/// entry written, and what the new entry keeps of a replaced one's record.
pub(super) struct Changes<'a> {
    pub forgotten: &'a [String],
    pub stored: &'a [(String, Context)],
    pub kept: &'a [(String, crate::service::carry::Keep)],
}
/// Publish an edit with its context changes; whether stored context was
/// removed.
pub(super) fn commit(
    path: &str,
    old: &Document,
    next: &Document,
    edit: Changes<'_>,
    publish: impl FnOnce() -> crate::error::Result<()>,
) -> Result<bool> {
    let mut changes = Vec::new();
    fn entry<'a>(doc: &'a Document, id: &str) -> Option<JsonRef<'a>> {
        doc.value().get("sources").and_then(|s| s.get(id))
    }
    use crate::service::store::Next;
    for id in edit.forgotten {
        if let Some(source) = entry(old, id) {
            changes.push((key(path, id, source)?, Next::Removed));
        }
    }
    for (id, keep) in edit.kept {
        if let (Some(before), Some(after)) = (entry(old, id), entry(next, id)) {
            let replaced = key(path, id, before)?;
            // Only the places that were checked go on, whatever is there now.
            let rule = Box::new(|_: &_| Some(keep.clone()));
            changes.push((key(path, id, after)?, Next::Checked(replaced, rule)));
        }
    }
    for (id, ctx) in edit.stored {
        if let Some(source) = entry(next, id) {
            changes.push((key(path, id, source)?, Next::Acquired(ctx.clone())));
        }
    }
    if changes.is_empty() {
        publish()?;
        return Ok(false);
    }
    // The document's own write failure, such as a read-only file, keeps its
    // status, as it does above and in every edit; a store failure refuses.
    let write_failed = std::cell::Cell::new(false);
    let removed = crate::service::store::Store::configured()?
        .seen(next.value().view())
        .publish(&changes, || {
            publish().inspect_err(|_| write_failed.set(true))
        })
        .map_err(|e| {
            if write_failed.get() {
                e.into()
            } else {
                Error {
                    hints: e.hints,
                    ..Error::refuse(e.message)
                }
            }
        })?;
    // The store reports a removal; only a forgotten entry is one.
    Ok(removed && !edit.forgotten.is_empty())
}

pub(super) fn replacement_note(context: JsonRef<'_>) -> String {
    let mut members: Vec<_> = context
        .members()
        .into_iter()
        .flatten()
        .map(|m| {
            let name = m.name.as_str().unwrap_or_else(|| m.name.text());
            text::member_without_userinfo(&name)
                .unwrap_or_else(|| text::visible(&name).into_owned())
        })
        .collect();
    if members.is_empty() {
        return "replaces the empty stored object".into();
    }
    members.sort();
    format!(
        "replaces the stored object, which holds {} (include the members you want to keep)",
        text::series(&members, "and")
    )
}
