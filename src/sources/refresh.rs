//! Advisory preflight for the bindings of a refreshed source.
use super::*;
use crate::service::store::{Found, Key, Store};
use crate::service::{ContextNeed, refresh_preflight};
use openbindings::ConformantDocument;
use std::collections::{BTreeMap, HashSet};

struct Snapshot<'a> {
    doc: &'a ConformantDocument,
    stored: Option<Found>,
}

impl<'a> Snapshot<'a> {
    fn pair(
        before: Option<&'a ConformantDocument>,
        after: Option<&'a ConformantDocument>,
        path: &str,
        key: &str,
        edit: &edit::Finish,
        registry: &Registry,
    ) -> Option<(Self, Self)> {
        let (before, after) = (before?, after?);
        let old_source = before.source(key);
        let new_source = after.source(key)?;
        if !registry
            .for_invoke(new_source.kind())
            .is_some_and(Provider::preflight_sends_nothing)
        {
            return None;
        }
        let (old, mut new) = if path == "-" {
            (None, None)
        } else {
            let new = Key::from_source(path, &new_source).ok()?;
            let old = old_source
                .as_ref()
                .map(|s| Key::from_source(path, s))
                .transpose()
                .ok()?;
            Store::configured()
                .ok()?
                .lookup_for_refresh(old.as_ref().unwrap_or(&new), &new)?
        };
        if edit.kept.iter().any(|k| k == key) && old.is_some() {
            new = old.clone();
        }
        if let Some((_, acquired)) = edit.stored.iter().rev().find(|(k, _)| k == key) {
            let choices = new.map(|r| r.choices).unwrap_or_default();
            new = Some(Found {
                context: acquired.clone(),
                choices,
            });
        }
        Some((
            Self {
                doc: before,
                stored: old,
            },
            Self {
                doc: after,
                stored: new,
            },
        ))
    }

    fn prediction(
        &self,
        registry: &Registry,
        rt: &tokio::runtime::Runtime,
        key: &str,
        source: &str,
        operation: &str,
    ) -> Option<ContextNeed> {
        let binding = self.doc.binding(key)?;
        if binding.source_key() != source || binding.operation_key() != operation {
            return None;
        }
        let provider = registry
            .for_invoke(binding.source().kind())
            .filter(|p| p.preflight_sends_nothing())?;
        rt.block_on(refresh_preflight(provider, &binding, self.stored.as_ref()))
    }
}

pub(super) fn report(
    loaded: &Loaded,
    after: &Document,
    m: &ArgMatches,
    result: &mut edit::Finish,
    io: &mut Output,
    registry: &Registry,
) -> Result<()> {
    let before = loaded.validation.conformant();
    let replaced: HashSet<_> = result
        .forgotten
        .iter()
        .chain(&result.kept)
        .map(String::as_str)
        .collect();
    let mut sources = BTreeMap::<_, Vec<_>>::new();
    for (key, binding) in entries(after.value().view(), "bindings") {
        let Some(source) = binding.get("source").and_then(JsonRef::as_str) else {
            continue;
        };
        let added = before
            .as_ref()
            .is_some_and(|doc| doc.binding(key).is_none());
        if (added || replaced.contains(source) || result.applied_bindings.contains(key))
            && let Some(operation) = binding.get("operation").and_then(JsonRef::as_str)
        {
            sources
                .entry(source)
                .or_default()
                .push((key, operation, added));
        }
    }
    if sources.is_empty() {
        return Ok(());
    }
    let local = crate::install::resolve::built_in_invocation_is_known();
    let rt = runtime().ok();
    let source_entries = after.value().get("sources");
    let after = after.validate().ok().and_then(|v| v.conformant());
    let path = one(m, "obi");
    let mut changes = Vec::new();
    for (source, bindings) in sources {
        // A delegate acquires its own context. A refresh never asks it to preflight.
        let entry = source_entries.and_then(|s| s.get(source));
        let provider = entry
            .and_then(|s| s.get("kind")?.as_str())
            .and_then(|kind| registry.for_invoke(kind).or_else(|| registry.get(kind)));
        if provider.is_some_and(|p| p.origin() != "built-in") {
            continue;
        }
        let report_unknown = std::cell::LazyCell::new(|| {
            !replaced.contains(source)
                || provider
                    .and_then(Provider::description_reader)
                    .zip(entry.and_then(|e| e.get("data")))
                    .is_none_or(|(reader, data)| reader.may_require_credentials(data))
        });
        let pair = local
            .then(|| {
                Snapshot::pair(
                    before.as_ref(),
                    after.as_ref(),
                    path,
                    source,
                    result,
                    registry,
                )
            })
            .flatten();
        // Process one version at a time so the adapter can reuse its analysis
        // of the source across every binding.
        let prior: Vec<_> = bindings
            .iter()
            .map(|(key, op, _)| {
                pair.as_ref()?
                    .0
                    .prediction(registry, rt.as_ref()?, key, source, op)
            })
            .collect();
        let command = format!(
            "ob context set {} {}",
            hint_document(path),
            text::shell(source)
        );
        let mut new_needs = 0;
        for ((binding, op, added), was) in bindings.into_iter().zip(prior) {
            let now = pair
                .as_ref()
                .and_then(|(_, new)| new.prediction(registry, rt.as_ref()?, binding, source, op));
            let mut fields = vec![
                ("source", Json::string(source)),
                ("binding", Json::string(binding)),
                ("operation", Json::string(op)),
            ];
            match (was, now) {
                (
                    prior @ (None | Some(ContextNeed::NoChallenge)),
                    Some(need @ (ContextNeed::OperationChoice | ContextNeed::Source)),
                ) if added || prior.is_some() => {
                    let command = if need == ContextNeed::OperationChoice {
                        format!("{command} --operation {} -", text::shell(op))
                    } else {
                        format!("{command} -")
                    };
                    let verb = if flag(m, "dry-run") {
                        "would newly need"
                    } else {
                        "newly needs"
                    };
                    if added {
                        new_needs += 1;
                    } else {
                        writeln!(
                            io.err(),
                            "{} through {} {verb} context according to preflight. Supply it with {command}",
                            text::visible(op),
                            text::visible(binding)
                        )?;
                    }
                    fields.push(("status", Json::string("newly-required")));
                    fields.push(("command", Json::string(&command)));
                }
                // A binding that will be asked for nothing needs no new context,
                // whatever was known of it before. One preflight cannot judge, such
                // as a binding whose target moved, stays unknown.
                (_, Some(ContextNeed::NoChallenge)) => continue,
                (None, _) | (_, None) => {
                    if !added && *report_unknown {
                        writeln!(
                            io.err(),
                            "preflight for {} through {}: unknown whether context is newly required",
                            text::visible(op),
                            text::visible(binding)
                        )?;
                    }
                    fields.push(("status", Json::string("unknown")));
                }
                _ => continue,
            }
            changes.push(Json::Object(fields));
        }
        if new_needs > 0 {
            let noun = if new_needs == 1 {
                "binding"
            } else {
                "bindings"
            };
            let verb = if flag(m, "dry-run") {
                "would need"
            } else if new_needs == 1 {
                "needs"
            } else {
                "need"
            };
            writeln!(
                io.err(),
                "{new_needs} new {noun} of source {} {verb} context according to preflight. -F json lists each binding and its command",
                text::visible(source)
            )?;
        }
    }
    if !changes.is_empty() {
        result.fields.push(("contextChanges", Json::Array(changes)));
    }
    Ok(())
}
