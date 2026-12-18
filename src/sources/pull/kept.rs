//! ob's record of the source's proposal accepted for an adapted entry.
mod schemas;
use super::*;
use std::collections::{BTreeMap, BTreeSet};

const OBSERVATION: &str = "observation:";

#[derive(Clone, Copy)]
pub(super) enum Entry {
    Binding,
    Schema,
}

impl Entry {
    pub fn parse(value: &str) -> (Self, &str) {
        value.strip_prefix("schemas/").map_or_else(
            || {
                (
                    Self::Binding,
                    value.strip_prefix("bindings/").unwrap_or(value),
                )
            },
            |name| (Self::Schema, name),
        )
    }

    pub fn map(self) -> &'static str {
        match self {
            Self::Binding => "bindings",
            Self::Schema => "schemas",
        }
    }

    pub fn namespace(self) -> &'static str {
        match self {
            Self::Binding => "kept",
            Self::Schema => "keptSchemas",
        }
    }

    pub fn noun(self) -> &'static str {
        match self {
            Self::Binding => "binding",
            Self::Schema => "schema",
        }
    }
}

#[derive(Default)]
pub(super) struct Requests {
    pub bindings: BTreeSet<String>,
    // Each reporting source can keep a shared schema. Remember whether at
    // least one reported it without consuming the request for later sources.
    pub schemas: BTreeMap<String, bool>,
}

pub(super) enum Comparison {
    Known(bool),
    Observation(bool),
    Unknown(String),
}

#[derive(Default)]
pub(super) struct Records {
    bindings: BTreeMap<String, String>,
    schemas: BTreeMap<String, String>,
    pub orphaned: Vec<(Entry, String)>,
    pub unreported_schemas: Vec<String>,
    pub current: Vec<(Entry, String)>,
    pub cleared: usize,
}

impl Records {
    pub fn contains(&self, binding: &str) -> bool {
        self.bindings.contains_key(binding)
    }

    fn saved(&mut self, entry: Entry) -> &mut BTreeMap<String, String> {
        match entry {
            Entry::Binding => &mut self.bindings,
            Entry::Schema => &mut self.schemas,
        }
    }

    pub fn read(source: JsonRef<'_>, key: &str, doc: &Document) -> Result<Self> {
        let mut records = Self::default();
        let Some(settings) = source.get(PULL_SETTINGS) else {
            return Ok(records);
        };
        for entry in [Entry::Binding, Entry::Schema] {
            let namespace = entry.namespace();
            let Some(kept) = settings.get(namespace) else {
                continue;
            };
            let path = format!("{}/{PULL_SETTINGS}/{namespace}", label("sources", key));
            let members = kept
                .members()
                .ok_or_else(|| Error::usage(format!("{path} must be an object of strings")))?;
            for m in members {
                let name = m.name.as_str().ok_or_else(|| {
                    Error::usage(format!(
                        "{path} contains a key that is not a {} name",
                        entry.noun()
                    ))
                })?;
                let digest = m.value.as_str().ok_or_else(|| {
                    Error::usage(format!("{path}/{} must be a string", segment(&name)))
                })?;
                let value = doc.value().get(entry.map()).and_then(|map| map.get(&name));
                let exists = match entry {
                    Entry::Binding => {
                        value
                            .and_then(|b| b.get("source"))
                            .and_then(JsonRef::as_str)
                            .as_deref()
                            == Some(key)
                    }
                    Entry::Schema => value.is_some(),
                };
                if exists {
                    records.saved(entry).insert(name.into(), digest.into());
                } else {
                    records.orphaned.push((entry, name.into()));
                }
            }
        }
        Ok(records)
    }
}

impl Row<'_> {
    /// Compare the projection as returned, before applying any document edits.
    pub(super) fn compare_kept(
        &mut self,
        pending: &mut Requests,
        pull: &Pulled,
        full: &Document,
        m: &ArgMatches,
    ) -> Result<BTreeMap<String, Comparison>> {
        let report = &pull.report;
        let proposals = &pull.proposals;
        let mut kept = BTreeMap::new();
        if pending.bindings.is_empty()
            && pending.schemas.is_empty()
            && self.records.bindings.is_empty()
            && self.records.schemas.is_empty()
        {
            return Ok(kept);
        }
        let by_label: BTreeMap<_, _> = proposals.iter().map(|p| (p.label.as_str(), p)).collect();
        let mut offers = None;
        let source_digest = std::cell::LazyCell::new(|| {
            let source = self.data.as_ref().expect("review requires source data");
            let digest = crate::service::proposal_digest(&BTreeMap::from([(
                "source".into(),
                source.clone(),
            )]));
            JsonValue::string(&digest).expect("ASCII digest")
        });
        let mut review = self
            .provider
            .zip(self.data.as_ref())
            .map(|(provider, data)| provider.binding_review(data.view()));
        for e in report.existing().into_iter().flatten() {
            let (map, name) = proposal::target(&e);
            let (entry, requested) = match map {
                "bindings" => (Entry::Binding, pending.bindings.remove(&name)),
                "schemas" => (
                    Entry::Schema,
                    pending.schemas.get_mut(&name).is_some_and(|matched| {
                        *matched = true;
                        true
                    }),
                ),
                _ => continue,
            };
            let saved = self.records.saved(entry);
            if !requested && !saved.contains_key(&name) {
                continue;
            }
            let label = format!("{map}/{name}");
            let keep_for = || match entry {
                Entry::Binding => label.clone(),
                Entry::Schema => format!("{label} for source {}", text::visible(&self.key)),
            };
            if let Some(problem) = pull.keep_problems.get(&label) {
                if requested {
                    let mut error = problem.refusal(&label);
                    if problem.missing_target() && e.status() == ExistingStatus::Unmatched {
                        error.hints.extend(report::rename_hints(
                            full,
                            self,
                            pull,
                            m,
                            report::Mode::Check,
                            Some(&name),
                        ));
                    }
                    return Err(error);
                }
                continue;
            }
            if e.status() == ExistingStatus::Current {
                if saved.contains_key(&name) {
                    self.records.current.push((entry, name));
                }
                continue;
            }
            let observed = saved.get(&name).is_some_and(|s| s.starts_with(OBSERVATION));
            let Some(proposal) = e.proposal() else {
                if e.status() == ExistingStatus::Unassessed && (requested || observed) {
                    let raw = e.value().value();
                    let mut fields: BTreeMap<_, _> =
                        ["status", "reasonCode", "message", "details", "references"]
                            .into_iter()
                            .filter_map(|field| {
                                Some((field.to_owned(), raw.get(field)?.to_owned()))
                            })
                            .collect();
                    if matches!(entry, Entry::Binding)
                        && let Some(review) = review.as_mut()
                        && let Some(binding) =
                            full.value().get("bindings").and_then(|b| b.get(&name))
                        && let Some(data) = binding.get("data")
                        && let Some(evidence) = review(data)
                    {
                        fields.remove("message");
                        if evidence.is_empty() {
                            fields.insert("source".into(), (*source_digest).clone());
                        } else {
                            fields.extend(evidence);
                        }
                        fields.insert("binding".into(), data.to_owned());
                        if let Some(op) = binding.get("operation") {
                            fields.insert("operation".into(), op.to_owned());
                        }
                    }
                    let digest =
                        format!("{OBSERVATION}{}", crate::service::proposal_digest(&fields));
                    if requested {
                        saved.insert(name.clone(), digest.clone());
                    }
                    kept.insert(
                        label,
                        Comparison::Observation(saved.get(&name) == Some(&digest)),
                    );
                    continue;
                }
                if requested {
                    let mut error = Error::usage(format!(
                        "--keep cannot keep {}: the {} is {}",
                        keep_for(),
                        entry.noun(),
                        e.status().as_str()
                    ));
                    if matches!(entry, Entry::Binding)
                        && e.status() == ExistingStatus::Unmatched
                        && !report.is_complete()
                    {
                        let commands = SourceCommands {
                            keep_context: pull.keep_context.as_ref(),
                            ..SourceCommands::new(one(m, "obi"), &self.key)
                        };
                        if let Some(message) = e.message() {
                            error = error.detail(text::visible(&word(message)).into_owned());
                        }
                        error
                            .hints
                            .extend(report::retarget_hints(self, &name, &commands));
                        let explained = self.explain(
                            SourceFinding::Pull {
                                report,
                                can_add: pull.re_add,
                            },
                            &commands,
                        );
                        if let Some(warning) = explained.warning {
                            error.hints.extend(warning.hints);
                        }
                        error
                            .hints
                            .push("or remove the binding in your editor".into());
                    }
                    return Err(error);
                }
                continue;
            };
            if observed && !requested {
                // Even an incomplete proposal is different from a kept observation.
                kept.insert(label, Comparison::Known(false));
                continue;
            }
            let edit = by_label.get(label.as_str()).ok_or_else(|| {
                Error::refuse(format!("cannot read the proposal for {}", keep_for()))
            })?;
            let offered =
                offers.get_or_insert_with(|| schemas::Offers::new(full, report, proposals));
            let fields = match offered
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|o| match proposal {
                    openbindings_source_pull::Proposal::Binding(ref binding) => {
                        o.reached(&e, binding, edit)
                    }
                    openbindings_source_pull::Proposal::Schema(_) => o.schema(&label),
                    _ => unreachable!("proposal matches its target"),
                }) {
                Ok(values) => values,
                Err(reason) if requested => {
                    let mut error = Error::new(
                        Status::NoVerdict,
                        format!(
                            "cannot keep {}: {}",
                            keep_for(),
                            text::visible(&reason.message)
                        ),
                    );
                    if reason.hints.is_empty() {
                        error = error.hint("ask the source provider to correct or simplify the proposal and supply any referenced resources before retrying --keep");
                    } else {
                        error.hints = reason.hints;
                    }
                    return Err(error);
                }
                Err(reason) => {
                    kept.insert(label, Comparison::Unknown(reason.message));
                    continue;
                }
            };
            let mut fields = fields;
            if let openbindings_source_pull::Proposal::Binding(b) = proposal {
                for (field, value) in [
                    ("data", b.data()),
                    ("input", b.input()),
                    ("output", b.output()),
                ] {
                    if let Some(value) = value {
                        fields.insert(field.to_owned(), value);
                    }
                }
                // Removal names form an unordered set.
                let removed: BTreeSet<_> = b.remove().into_iter().flatten().map(word).collect();
                if !removed.is_empty() {
                    fields.insert(
                        "remove".into(),
                        JsonValue::from_serializable(&removed)
                            .map_err(|e| Error::usage(e.to_string()))?,
                    );
                }
            }
            let digest = crate::service::proposal_digest(&fields);
            if requested {
                saved.insert(name.clone(), digest.clone());
            }
            kept.insert(label, Comparison::Known(saved.get(&name) == Some(&digest)));
        }
        Ok(kept)
    }
}

impl Records {
    /// An incomplete pull may be unable to account for a schema it reached
    /// before. A complete pull's missing schema row ends that source's keep.
    pub fn clear_unreported(&mut self, report: &PullReport) {
        if self.schemas.is_empty() || !report.is_complete() {
            return;
        }
        let reported: BTreeSet<_> = report
            .existing()
            .into_iter()
            .flatten()
            .filter_map(|entry| match entry.target() {
                openbindings_source_pull::ExistingTarget::Schema(key) => Some(word(key)),
                _ => None,
            })
            .collect();
        self.schemas.retain(|key, _| {
            if reported.contains(key) {
                return true;
            }
            self.unreported_schemas.push(key.clone());
            false
        });
    }

    pub fn clear_resolved(&mut self, p: &Pulled) {
        if self.bindings.is_empty() && self.schemas.is_empty() {
            return;
        }
        for entry in report::latest(p).existing().into_iter().flatten() {
            if entry.status() == ExistingStatus::Current && keep_problem(p, &entry).is_none() {
                match proposal::target(&entry) {
                    ("bindings", key) => self.bindings.remove(&key),
                    ("schemas", key) => self.schemas.remove(&key),
                    _ => None,
                };
            }
        }
        for entry in &p.applied {
            if let Some(key) = entry.strip_prefix("bindings/") {
                self.bindings.remove(key);
            } else if let Some(key) = entry.strip_prefix("schemas/") {
                self.schemas.remove(key);
            }
        }
        for key in &p.pruned {
            self.bindings.remove(key);
        }
    }

    /// Change only the individual records that differ, keeping sibling extensions.
    pub fn write(&mut self, plan: &mut Plan, key: &str) -> Result<()> {
        let parent = format!("{}/{PULL_SETTINGS}", label("sources", key));
        for (entry, saved) in [
            (Entry::Binding, &self.bindings),
            (Entry::Schema, &self.schemas),
        ] {
            self.cleared += write_records(plan, &parent, entry.namespace(), saved)?;
        }
        Ok(())
    }
}

fn write_records(
    plan: &mut Plan,
    parent: &str,
    namespace: &str,
    saved: &BTreeMap<String, String>,
) -> Result<usize> {
    let path = format!("{parent}/{namespace}");
    if let Some(old) = plan.doc.value().at(&path) {
        let mut edits = vec![];
        for name in old
            .members()
            .into_iter()
            .flatten()
            .filter_map(|m| m.name.as_str())
        {
            if !saved.contains_key(&*name) {
                edits.push((format!("{path}/{}", segment(&name)), None));
            }
        }
        let cleared = edits.len();
        if cleared > 0 && saved.is_empty() {
            let only_kept = plan
                .doc
                .value()
                .at(parent)
                .and_then(|s| s.members())
                .is_some_and(|m| m.count() == 1);
            plan.batch(vec![(if only_kept { parent.into() } else { path }, None)])?;
            return Ok(cleared);
        }
        for (name, digest) in saved {
            if old.get(name).and_then(JsonRef::as_str).as_deref() != Some(digest) {
                edits.push((format!("{path}/{}", segment(name)), Some(string(digest)?)));
            }
        }
        plan.batch(edits)?;
        return Ok(cleared);
    }
    if saved.is_empty() {
        return Ok(0);
    }
    let (path, value) = if plan.doc.value().at(parent).is_some() {
        (path, JsonValue::from_serializable(saved))
    } else {
        (
            parent.into(),
            JsonValue::from_serializable(&BTreeMap::from([(namespace, saved)])),
        )
    };
    plan.batch(vec![(
        path,
        Some(value.map_err(|e| Error::usage(e.to_string()))?),
    )])?;
    Ok(0)
}
