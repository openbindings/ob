//! Context belongs to the document path, source key, and exact kind/data pair.
//! Source and service commands use the same credential store.
use super::*;
use openbindings::{JsonLimits, JsonObject};
use openbindings_context::Context;
use std::{fs, io::Read};

pub(super) fn read_value(arg: &str, option: &str) -> Result<JsonValue> {
    let not_json = |e: openbindings::InputError| {
        let label = crate::values::label(option, None, arg);
        let error = Error::usage(crate::values::not_json(&label, &e, 0));
        match crate::values::hint(option, arg, crate::values::Takes::Object)
            .filter(|_| arg != "-" && !arg.starts_with('@'))
        {
            Some(hint) => error.hint(hint),
            None => error,
        }
    };
    let reader: Box<dyn Read> = if arg == "-" {
        Box::new(std::io::stdin())
    } else if let Some(path) = arg.strip_prefix('@') {
        let unreadable = |e: std::io::Error| {
            let file = text::visible(path);
            Error::usage(if e.kind() == std::io::ErrorKind::NotFound {
                format!("{option} file {file} does not exist")
            } else {
                format!("cannot read {option} file {file}: {}", obi::reason(&e))
            })
        };
        let mut file = fs::File::open(path).map_err(unreadable)?;
        let limits = JsonLimits::default();
        let mut bytes = Vec::new();
        (&mut file)
            .take(limits.max_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(unreadable)?;
        return JsonValue::parse_owned_with_limits(bytes, limits).map_err(not_json);
    } else {
        return JsonValue::parse(arg).map_err(not_json);
    };
    let limits = JsonLimits::default();
    let mut bytes = Vec::new();
    reader
        .take(limits.max_bytes as u64 + 1)
        .read_to_end(&mut bytes)?;
    JsonValue::parse_owned_with_limits(bytes, limits).map_err(not_json)
}
pub(super) fn object(v: JsonValue) -> Result<Context> {
    Context::new(
        JsonObject::try_from(v).map_err(|_| Error::usage("context must be a JSON object"))?,
    )
    .map_err(|_| Error::usage("context must be a JSON object with unique member names"))
}
pub(super) fn supplied(m: &ArgMatches) -> Result<Option<Context>> {
    arg(m, "context")
        .map(|s| read_value(s, "--context").and_then(object))
        .transpose()
}
pub(super) fn same(a: Option<JsonRef<'_>>, b: Option<JsonRef<'_>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.to_owned().semantic_eq(&b.to_owned()) == Some(true),
        _ => false,
    }
}
fn key(path: &str, id: &str, source: JsonRef<'_>) -> Result<crate::service::store::Key> {
    let kind = source
        .get("kind")
        .and_then(JsonRef::as_str)
        .ok_or_else(|| Error::refuse("source has no exact kind"))?;
    Ok(crate::service::store::Key::new(
        path,
        id,
        kind,
        source.get("data"),
    )?)
}

pub(super) fn load(path: &str, id: &str, source: JsonRef<'_>) -> Result<Option<Context>> {
    if path == "-" {
        return Ok(None);
    }
    Ok(crate::service::store::Store::configured()?.get(&key(path, id, source)?)?)
}
/// The sources whose stored context an edit from `old` to `next` ends, by
/// key, in document order: each entry `next` no longer holds under its key,
/// because the edit removed or renamed it, or holds with another kind or
/// data (choice 49). An entry with no exact kind has no stored context.
pub(super) fn ended(old: &Document, next: &Document) -> Vec<String> {
    fn entry<'a>(doc: &'a Document, key: &str) -> Option<JsonRef<'a>> {
        doc.value().get("sources").and_then(|s| s.get(key))
    }
    let mut keys: Vec<String> = Vec::new();
    let members = old.value().get("sources").and_then(JsonRef::members);
    for key in members
        .into_iter()
        .flatten()
        .filter_map(|m| m.name.as_str())
    {
        let Some(before) = entry(old, key) else {
            continue;
        };
        if keys.iter().any(|k| k == key) || before.get("kind").and_then(JsonRef::as_str).is_none() {
            continue;
        }
        let kept = entry(next, key).is_some_and(|after| {
            same(before.get("kind"), after.get("kind"))
                && same(before.get("data"), after.get("data"))
        });
        if !kept {
            keys.push(key.to_owned());
        }
    }
    keys
}
/// A dry run's warning for each source of `keys` in `old` whose stored
/// context the edit would remove, in the words every edit uses (STYLE S5).
pub(super) fn would_remove(path: &str, old: &Document, keys: &[String]) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    for key in keys {
        let source = old.value().get("sources").and_then(|s| s.get(key));
        if let Some(source) = source
            && load(path, key, source)?.is_some()
        {
            warnings.push(format!(
                "warning: the context stored for source {} would be removed; ob context show {} {} shows it",
                text::visible(key),
                hint_document(path),
                text::shell(key)
            ));
        }
    }
    Ok(warnings)
}
/// What an edit does to stored context: the sources whose context goes with
/// their old entry, a renamed source whose context moves to its new key,
/// and context acquired at a terminal to store against the entry written.
pub(super) struct Changes<'a> {
    pub forgotten: &'a [String],
    pub moved: Option<&'a (String, String)>,
    pub stored: &'a [(String, Context)],
}
/// What the store did: whether context was removed, and whether it moved.
pub(super) struct Committed {
    pub removed: bool,
    pub moved: bool,
}
pub(super) fn commit(
    path: &str,
    old: &Document,
    next: &Document,
    edit: Changes<'_>,
    publish: impl FnOnce() -> crate::error::Result<()>,
) -> Result<Committed> {
    let mut changes = Vec::new();
    let mut committed = Committed {
        removed: false,
        moved: false,
    };
    fn entry<'a>(doc: &'a Document, id: &str) -> Option<JsonRef<'a>> {
        doc.value().get("sources").and_then(|s| s.get(id))
    }
    for id in edit.forgotten {
        if let Some(source) = entry(old, id) {
            changes.push((key(path, id, source)?, None));
        }
    }
    if let Some((from, to)) = edit.moved
        && let (Some(before), Some(after)) = (entry(old, from), entry(next, to))
        && let Some(ctx) = load(path, from, before)?
    {
        changes.push((key(path, from, before)?, None));
        changes.push((key(path, to, after)?, Some(ctx)));
        committed.moved = true;
    }
    for (id, ctx) in edit.stored {
        if let Some(source) = entry(next, id) {
            changes.push((key(path, id, source)?, Some(ctx.clone())));
        }
    }
    if changes.is_empty() {
        publish()?;
        return Ok(committed);
    }
    // The document's own write failure, such as a read-only file, keeps its
    // status, as it does above and in every edit; a store failure refuses.
    let write_failed = std::cell::Cell::new(false);
    let removed = crate::service::store::Store::configured()?
        .publish(&changes, || {
            publish().inspect_err(|_| write_failed.set(true))
        })
        .map_err(|e| {
            if write_failed.get() {
                e.into()
            } else {
                Error::refuse(e.message)
            }
        })?;
    // The store reports a removal; a move removes the old key too, and is
    // reported as the move it is.
    committed.removed = removed && !edit.forgotten.is_empty();
    Ok(committed)
}
