//! Advisory preflight for the bindings of a refreshed source.
use super::*;
mod shared;
use crate::service::store::{Found, Store};
use crate::service::{ContextNeed, refresh_preflight};
use openbindings::ConformantDocument;
use std::collections::{BTreeMap, BTreeSet, HashSet};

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
            .for_invoke(&new_source.kind())
            .is_some_and(Provider::preflight_sends_nothing)
        {
            return None;
        }
        let (old, mut new) = if path == "-" {
            (None, None)
        } else {
            Store::configured()
                .ok()?
                .lookup_for_refresh(path, old_source.as_ref(), &new_source)?
        };
        // The edit removes what the new entry could have had.
        if edit.forgotten.iter().any(|it| it == key) {
            new = None;
        }
        if let Some((_, keep)) = edit.kept.iter().find(|(k, _)| k == key)
            && let Some(old) = &old
        {
            new = keep.of(old).ok();
        }
        if let Some((_, acquired)) = edit.stored.iter().rev().find(|(k, _)| k == key) {
            let choices = new.map(|r| r.choices).unwrap_or_default();
            new = Some(Found {
                context: acquired.clone(),
                choices,
                renewal_places: Vec::new(),
                left: Vec::new(),
                given: None,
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
        record: Option<&Found>,
    ) -> Option<ContextNeed> {
        let binding = self.doc.binding(key)?;
        if binding.source_key() != source || binding.operation_key() != operation {
            return None;
        }
        let provider = registry
            .for_invoke(&binding.source().kind())
            // A graph is looked at with all of its steps, and that takes a real call.
            .filter(|p| p.preflight_sends_nothing() && !p.makes_calls())?;
        rt.block_on(refresh_preflight(provider, &binding, record))
    }
}

pub(super) fn report(
    loaded: &Loaded,
    (edited, after): (&Document, Option<&ConformantDocument>),
    m: &ArgMatches,
    result: &mut edit::Finish,
    io: &mut Output,
    registry: &Registry,
) -> Result<()> {
    let before = if crate::native::enabled(m) {
        Some(super::pull::by_value(
            loaded.validation.document().expect("admitted document"),
        )?)
    } else {
        loaded.validation.conformant()
    };
    let replaced: HashSet<_> = result
        .forgotten
        .iter()
        .chain(result.kept.iter().map(|(key, _)| key))
        .map(String::as_str)
        .collect();
    let mut sources = BTreeMap::<_, Vec<_>>::new();
    for (key, binding) in entries(edited.value().view(), "bindings") {
        let Some(source) = binding.get("source").and_then(JsonRef::as_str) else {
            continue;
        };
        let added = before
            .as_ref()
            .is_some_and(|doc| doc.binding(key).is_none());
        if (added || replaced.contains(&*source) || result.applied_bindings.contains(key))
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
    let rt = std::cell::LazyCell::new(|| runtime().ok());
    let source_entries = edited.value().get("sources");
    let path = one(m, "obi");
    let mut changes = Vec::new();
    let mut known_without_comparison = 0usize;
    for (source, mut bindings) in sources {
        let source: &str = &source;
        // A delegate acquires its own context. A refresh never asks it to preflight.
        let entry = source_entries.and_then(|s| s.get(source));
        let provider = entry
            .and_then(|s| s.get("kind")?.as_str())
            .and_then(|kind| registry.for_invoke(&kind).or_else(|| registry.get(&kind)));
        if provider.is_some_and(|p| p.origin() != "built-in") {
            continue;
        }
        let description = provider
            .and_then(Provider::description_reader)
            .zip(entry.and_then(|e| e.get("data")));
        let may_require_context = std::cell::LazyCell::new(|| {
            description.is_none_or(|(reader, data)| reader.may_require_context(data))
        });
        let report_unknown = std::cell::LazyCell::new(|| {
            !replaced.contains(source)
                || description.is_none_or(|(reader, data)| reader.may_require_credentials(data))
        });
        bindings.retain(|(_, _, added)| !added || *may_require_context);
        if bindings.is_empty() {
            continue;
        }
        let pair = local
            .then(|| Snapshot::pair(before.as_ref(), after, path, source, result, registry))
            .flatten();
        // Process one version at a time so the adapter can reuse its analysis
        // of the source across every binding.
        let removed = pair.as_ref().and_then(|(old, new)| {
            (result.forgotten.iter().any(|key| key == source)
                && new.stored.is_none()
                && provider.is_some_and(Provider::credentials_stay_bound)
                && old.doc.source(source)?.kind() == new.doc.source(source)?.kind())
            .then_some(old.stored.as_ref())
            .flatten()
        });
        let prior: Vec<_> = bindings
            .iter()
            .map(|(key, op, added)| {
                let (old, _) = pair.as_ref()?;
                let rt = rt.as_ref()?;
                let was = old.prediction(registry, rt, key, source, op, old.stored.as_ref())?;
                let without =
                    if !added && removed.is_some() && matches!(was, ContextNeed::NoChallenge) {
                        old.prediction(registry, rt, key, source, op, None)
                    } else {
                        None
                    };
                Some((was, without))
            })
            .collect();
        let command = context::set_command(path, source, None, "-");
        let action = |what: &str| match context::preview_profile() {
            Some(name) => format!("With OB_PROFILE set to {name}, preview {what} with"),
            None => format!("Supply {what} with"),
        };
        let supply = action("it");
        let mut needs = Vec::new();
        let mut new_needs = Vec::new();
        let mut lost = Vec::new();
        let mut commands = Supply::default();
        let mut new_commands = Supply::default();
        let mut changed = BTreeMap::<String, Vec<(&str, &str)>>::new();
        let mut details = Output::default();
        for ((binding, op, added), was) in bindings.iter().zip(prior) {
            let (binding, op, added) = (*binding, &**op, *added);
            let (was, without) = was.unzip();
            let now = pair.as_ref().and_then(|(_, new)| {
                new.prediction(
                    registry,
                    rt.as_ref()?,
                    binding,
                    source,
                    op,
                    new.stored.as_ref(),
                )
            });
            let mut fields = vec![
                ("source", Json::string(source)),
                ("binding", Json::string(binding)),
                ("operation", Json::string(op)),
            ];
            let current_only =
                !added && was.is_none() && matches!(&now, Some(ContextNeed::Required { .. }));
            match (was, now) {
                (
                    prior @ (None | Some(ContextNeed::NoChallenge)),
                    Some(ContextNeed::Required {
                        operation_choice,
                        schema,
                    }),
                ) if added || prior.is_some() => {
                    needs.push((binding, op, schema.clone()));
                    let command = if operation_choice {
                        context::set_command(path, source, Some(op), "-")
                    } else {
                        command.clone()
                    };
                    if added {
                        new_needs.push(binding);
                        if !preview(m) || operation_choice {
                            new_commands.add(schema, operation_choice, &command);
                        }
                    } else if let Some(ContextNeed::Required {
                        schema: old_schema, ..
                    }) = without.flatten()
                        && old_schema.value().semantic_eq(schema.value()) == Some(true)
                        && matches!(
                            pair.as_ref().and_then(|(_, new)| {
                                new.prediction(registry, rt.as_ref()?, binding, source, op, removed)
                            }),
                            Some(ContextNeed::NoChallenge)
                        )
                    {
                        lost.push(binding);
                        commands.add(schema, operation_choice, &command);
                    } else {
                        changed
                            .entry(command.clone())
                            .or_default()
                            .push((binding, op));
                    }
                    fields.push(("status", Json::string("newly-required")));
                    fields.push(("command", Json::string(&command)));
                }
                // A binding that will be asked for nothing needs no new context,
                // whatever was known of it before. One preflight cannot judge, such
                // as a binding whose target moved, stays unknown.
                (_, Some(ContextNeed::NoChallenge)) => continue,
                // The latest prediction is known even if a comparison is not.
                // Keep it out of new-need counts and supply commands. Preserve
                // existing per-binding details where these were already shown.
                (None, _) | (_, None) => {
                    if current_only {
                        known_without_comparison += 1;
                        fields.push(("currentContextRequired", Json::Bool(true)));
                    }
                    if !added && *report_unknown {
                        writeln!(
                            details.err(),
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
        let mut other_bindings = Vec::new();
        if !needs.is_empty() {
            let reported: HashSet<_> = needs.iter().map(|(key, _, _)| *key).collect();
            other_bindings.extend(entries(edited.value().view(), "bindings").filter_map(
                |(key, binding)| {
                    if reported.contains(key) || binding.get("source")?.as_str()? != source {
                        return None;
                    }
                    Some((key, binding.get("operation")?.as_str()?))
                },
            ));
        }
        let shared = pair.as_ref().and_then(|(_, new)| {
            shared::advice(
                &needs,
                &other_bindings,
                provider?,
                new.stored.as_ref(),
                |binding, op, record| {
                    new.prediction(registry, rt.as_ref()?, binding, source, op, record)
                },
                changed.len() > 1,
            )
        });
        if let Some(advice) = shared {
            if !lost.is_empty() {
                writeln!(
                    io.err(),
                    "{} of source {} {} context after removal of the stored record: {}.",
                    crate::documents::count(lost.len(), "binding"),
                    text::visible(source),
                    if preview(m) {
                        "would need"
                    } else if lost.len() == 1 {
                        "needs"
                    } else {
                        "need"
                    },
                    binding_names(lost.into_iter())
                )?;
            }
            let noun = if new_needs.len() == needs.len() {
                "new bindings"
            } else {
                "bindings"
            };
            let verb = if preview(m) { "would need" } else { "need" };
            writeln!(
                io.err(),
                "{} {noun} of source {} {verb} context according to preflight. {} {command}, for example {}.",
                needs.len(),
                text::visible(source),
                action("a shared choice"),
                text::visible(&advice.example)
            )?;
            if let Some(stored) = pair.as_ref().and_then(|(_, new)| new.stored.as_ref()) {
                writeln!(
                    io.err(),
                    "    {} {}.",
                    if context::preview_profile().is_some() {
                        "Saving"
                    } else {
                        "This command"
                    },
                    context::replacement_note(stored.context.value().value().view())
                )?;
            }
            if !advice.remaining.is_empty() {
                writeln!(
                    io.err(),
                    "    With that choice, {} still {} context:",
                    crate::documents::count(advice.remaining.len(), "binding"),
                    if advice.remaining.len() == 1 {
                        "needs"
                    } else {
                        "need"
                    },
                )?;
                let mut remaining = advice.remaining;
                // Show operation-specific remedies first. Credentials belong
                // to the source record, alongside the shared choice.
                remaining.sort_by_key(|(_, _, operation_choice)| !operation_choice);
                for &(binding, op, operation_choice) in remaining.iter().take(crate::output::SHOWN)
                {
                    let step = if operation_choice {
                        context::set_command(path, source, Some(op), "-")
                    } else {
                        format!("{command} (include the shared choice and other members to keep)")
                    };
                    writeln!(io.err(), "    {}: {step}", text::visible(binding))?;
                }
                if remaining.len() > crate::output::SHOWN {
                    writeln!(
                        io.err(),
                        "    and {} more; -F json lists each binding and its command before that choice",
                        remaining.len() - crate::output::SHOWN
                    )?;
                }
            }
            io.append(details);
            continue;
        }
        if !lost.is_empty() {
            let noun = crate::documents::count(lost.len(), "binding");
            let (verb, removal) = match (preview(m), lost.len()) {
                (true, _) => ("would need", "would remove"),
                (false, 1) => ("needs", "removed"),
                (false, _) => ("need", "removed"),
            };
            write!(
                io.err(),
                "{noun} of source {} {verb} context because the replacement {removal} stored context: {}. ",
                text::visible(source),
                binding_names(lost.into_iter())
            )?;
            commands.write(&mut io.err(), &command, &supply, other_bindings.is_empty())?;
        }
        for (command, bindings) in changed {
            let n = bindings.len();
            let verb = if preview(m) {
                "would newly need"
            } else if n == 1 {
                "newly needs"
            } else {
                "newly need"
            };
            if let [(binding, op)] = bindings.as_slice() {
                writeln!(
                    io.err(),
                    "{} through {} {verb} context according to preflight. {supply} {command}",
                    text::visible(op),
                    text::visible(binding)
                )?;
            } else {
                writeln!(
                    io.err(),
                    "{n} bindings of source {} {verb} context according to preflight: {}. {supply} {command}",
                    text::visible(source),
                    binding_names(bindings.iter().map(|(binding, _)| *binding))
                )?;
            }
        }
        io.append(details);
        if !new_needs.is_empty() {
            let noun = if new_needs.len() == 1 {
                "binding"
            } else {
                "bindings"
            };
            let verb = if preview(m) {
                "would need"
            } else if new_needs.len() == 1 {
                "needs"
            } else {
                "need"
            };
            write!(
                io.err(),
                "{} new {noun} of source {} {verb} context according to preflight: {}. ",
                new_needs.len(),
                text::visible(source),
                binding_names(new_needs.into_iter())
            )?;
            new_commands.write(&mut io.err(), &command, &supply, other_bindings.is_empty())?;
        }
    }
    if known_without_comparison > 0 {
        // Emit one bounded advisory without copying more identifiers or
        // challenge content into the human report.
        let verb = if preview(m) { "would ask" } else { "asks" };
        writeln!(
            io.err(),
            "Preflight {verb} for binding context for {}. We could not determine whether that is new.",
            crate::documents::count(known_without_comparison, "binding")
        )?;
    }
    if !changes.is_empty() {
        result.fields.push(("contextChanges", Json::Array(changes)));
    }
    Ok(())
}

fn binding_names<'a>(mut keys: impl ExactSizeIterator<Item = &'a str>) -> String {
    let mut names: Vec<_> = keys
        .by_ref()
        .take(crate::output::SHOWN)
        .map(|key| text::visible(key).into_owned())
        .collect();
    if keys.len() != 0 {
        names.push(format!("and {} more", keys.len()));
    }
    names.join(", ")
}

/// Ends a counted context line with the commands collected for its bindings,
/// or points to their individual entries in the JSON report.
#[derive(Default)]
struct Supply {
    commands: BTreeSet<String>,
    shared: Option<(openbindings::JsonObject, Option<String>)>,
}

impl Supply {
    fn add(&mut self, schema: openbindings::JsonObject, choice: bool, command: &str) {
        if self.commands.is_empty() {
            self.shared = Some((schema, choice.then(|| command.to_owned())));
        } else if self
            .shared
            .as_ref()
            .is_some_and(|(first, _)| first.value().semantic_eq(schema.value()) != Some(true))
        {
            self.shared = None;
        }
        self.commands.insert(command.to_owned());
    }

    fn write(
        self,
        err: &mut impl Write,
        source_command: &str,
        supply: &str,
        all_reported: bool,
    ) -> Result<()> {
        if let Some((_, example)) = self.shared
            && (example.is_none() || all_reported)
        {
            writeln!(err, "{supply} {source_command}")?;
            if let Some(example) = example {
                writeln!(err, "    or per operation, such as: {example}")?;
            }
            return Ok(());
        }
        let commands: Vec<_> = self.commands.into_iter().collect();
        match commands.as_slice() {
            [] => writeln!(err, "-F json lists each binding and its command")?,
            [command] => writeln!(err, "{supply} {command}")?,
            _ => {
                writeln!(err, "{supply} these commands:")?;
                for line in
                    crate::output::capped(&commands, |n| format!("and {n} more commands")).iter()
                {
                    writeln!(err, "    {line}")?;
                }
            }
        }
        Ok(())
    }
}
