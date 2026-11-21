//! Context belongs to the document path, source key, and exact kind/data pair.
//! Source and service commands use the same credential store.
use super::*;
use openbindings::{JsonLimits, JsonObject};
use openbindings_context::Context;
use std::{fs, io::Read};

pub(super) fn read_value(arg: &str, option: &str) -> Result<JsonValue> {
    let not_json = |e: openbindings::InputError| Error::usage(format!("{option} is not JSON: {e}"));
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
pub(super) fn commit(
    path: &str,
    old: &Document,
    next: &Document,
    forgotten: &[String],
    stored: &[(String, Context)],
    publish: impl FnOnce() -> crate::error::Result<()>,
) -> Result<bool> {
    let mut changes = Vec::new();
    for id in forgotten {
        if let Some(source) = old.value().get("sources").and_then(|s| s.get(id)) {
            changes.push((key(path, id, source)?, None));
        }
    }
    for (id, ctx) in stored {
        if let Some(source) = next.value().get("sources").and_then(|s| s.get(id)) {
            changes.push((key(path, id, source)?, Some(ctx.clone())));
        }
    }
    if changes.is_empty() {
        publish()?;
        return Ok(false);
    }
    // The document's own write failure, such as a read-only file, keeps its
    // status, as it does above and in every edit; a store failure refuses.
    let write_failed = std::cell::Cell::new(false);
    crate::service::store::Store::configured()?
        .publish(&changes, || {
            publish().inspect_err(|_| write_failed.set(true))
        })
        .map_err(|e| {
            if write_failed.get() {
                e.into()
            } else {
                Error::refuse(e.message)
            }
        })
}
