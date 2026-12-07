//! ob's record of the source-side proposal accepted for an adapted binding.
mod schemas;
use super::*;
use std::collections::{BTreeMap, BTreeSet};

const OBSERVATION: &str = "observation:";

pub(super) enum Comparison {
    Known(bool),
    Observation(bool),
    Unknown(String),
}

#[derive(Default)]
pub(super) struct Records {
    saved: BTreeMap<String, String>,
    pub orphaned: Vec<String>,
    pub current: Vec<String>,
    pub cleared: usize,
}

impl Records {
    pub fn contains(&self, binding: &str) -> bool {
        self.saved.contains_key(binding)
    }

    pub fn read(source: JsonRef<'_>, key: &str, doc: &Document) -> Result<Self> {
        let mut records = Self::default();
        let Some(kept) = source.get(PULL_SETTINGS).and_then(|s| s.get("kept")) else {
            return Ok(records);
        };
        let path = format!("{}/{PULL_SETTINGS}/kept", label("sources", key));
        let members = kept
            .members()
            .ok_or_else(|| Error::usage(format!("{path} must be an object of strings")))?;
        for m in members {
            let name = m.name.as_str().ok_or_else(|| {
                Error::usage(format!("{path} contains a key that is not a binding name"))
            })?;
            let digest = m.value.as_str().ok_or_else(|| {
                Error::usage(format!("{path}/{} must be a string", segment(name)))
            })?;
            let owner = doc
                .value()
                .get("bindings")
                .and_then(|b| b.get(name))
                .and_then(|b| b.get("source"))
                .and_then(JsonRef::as_str);
            if owner == Some(key) {
                records.saved.insert(name.into(), digest.into());
            } else {
                records.orphaned.push(name.into());
            }
        }
        Ok(records)
    }

    /// Compare the projection as returned, before applying any document edits.
    pub fn compare(
        &mut self,
        pending: &mut BTreeSet<String>,
        report: &PullReport,
        proposals: &[ProposalEdit],
        full: &Document,
        keep_problems: &BTreeMap<String, KeepProblem>,
    ) -> Result<BTreeMap<String, Comparison>> {
        let mut kept = BTreeMap::new();
        if pending.is_empty() && self.saved.is_empty() {
            return Ok(kept);
        }
        let by_label: BTreeMap<_, _> = proposals.iter().map(|p| (p.label.as_str(), p)).collect();
        let mut offers = None;
        for e in report.existing().into_iter().flatten() {
            let (map, name) = proposal::target(&e);
            if map != "bindings" {
                continue;
            }
            let requested = pending.remove(&name);
            if !requested && !self.contains(&name) {
                continue;
            }
            let label = format!("bindings/{name}");
            if let Some(problem) = keep_problems.get(&label) {
                if requested {
                    return Err(problem.refusal(&label));
                }
                continue;
            }
            if e.status() == ExistingStatus::Current {
                if self.contains(&name) {
                    self.current.push(name);
                }
                continue;
            }
            let observed = self
                .saved
                .get(&name)
                .is_some_and(|s| s.starts_with(OBSERVATION));
            let Some(openbindings_source_pull::Proposal::Binding(b)) = e.proposal() else {
                if e.status() == ExistingStatus::Unassessed && (requested || observed) {
                    let raw = e.value().value();
                    let fields = ["status", "reasonCode", "message", "details", "references"]
                        .into_iter()
                        .filter_map(|field| Some((field.to_owned(), raw.get(field)?.to_owned())))
                        .collect();
                    let digest =
                        format!("{OBSERVATION}{}", crate::service::proposal_digest(&fields));
                    if requested {
                        self.saved.insert(name.clone(), digest.clone());
                    }
                    kept.insert(
                        label,
                        Comparison::Observation(self.saved.get(&name) == Some(&digest)),
                    );
                    continue;
                }
                if requested {
                    return Err(Error::usage(format!(
                        "--keep cannot keep bindings/{name}: the binding is {}",
                        e.status().as_str()
                    )));
                }
                continue;
            };
            if observed && !requested {
                // Even an incomplete proposal is different from a kept observation.
                kept.insert(label, Comparison::Known(false));
                continue;
            }
            let edit = by_label
                .get(label.as_str())
                .ok_or_else(|| Error::refuse(format!("cannot read the proposal for {label}")))?;
            let offered =
                offers.get_or_insert_with(|| schemas::Offers::new(full, report, proposals));
            let mut fields = match offered
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|o| o.reached(&e, &b, edit))
            {
                Ok(values) => values,
                Err(reason) if requested => {
                    return Err(Error::new(
                        Status::NoVerdict,
                        format!("cannot keep {label}: {}", text::visible(&reason)),
                    ));
                }
                Err(reason) => {
                    kept.insert(label, Comparison::Unknown(reason));
                    continue;
                }
            };
            for (field, value) in [
                ("data", b.data()),
                ("input", b.input()),
                ("output", b.output()),
            ] {
                if let Some(value) = value {
                    fields.insert(field.to_owned(), value);
                }
            }
            // Dependencies are keyed by the labels they reach, whether an
            // addition or a held entry. Removal names form an unordered set.
            let removed: BTreeSet<_> = b.remove().into_iter().flatten().map(word).collect();
            if !removed.is_empty() {
                fields.insert(
                    "remove".into(),
                    JsonValue::from_serializable(&removed)
                        .map_err(|e| Error::usage(e.to_string()))?,
                );
            }
            let digest = crate::service::proposal_digest(&fields);
            if requested {
                self.saved.insert(name.clone(), digest.clone());
            }
            kept.insert(
                label,
                Comparison::Known(self.saved.get(&name) == Some(&digest)),
            );
        }
        Ok(kept)
    }

    pub fn clear_resolved(&mut self, p: &Pulled) {
        for entry in report::latest(p).existing().into_iter().flatten() {
            if entry.status() == ExistingStatus::Current
                && keep_problem(p, &entry).is_none()
                && let ("bindings", key) = proposal::target(&entry)
            {
                self.saved.remove(&key);
            }
        }
        for key in p
            .applied
            .iter()
            .filter_map(|s| s.strip_prefix("bindings/"))
            .chain(p.pruned.iter().map(String::as_str))
        {
            self.saved.remove(key);
        }
    }

    /// Change only the individual records that differ, keeping sibling extensions.
    pub fn write(&mut self, plan: &mut Plan, key: &str) -> Result<()> {
        let parent = format!("{}/{PULL_SETTINGS}", label("sources", key));
        let path = format!("{parent}/kept");
        if let Some(old) = plan.doc.value().at(&path) {
            let mut edits = vec![];
            for name in old
                .members()
                .into_iter()
                .flatten()
                .filter_map(|m| m.name.as_str())
            {
                if !self.saved.contains_key(name) {
                    edits.push((format!("{path}/{}", segment(name)), None));
                }
            }
            self.cleared = edits.len();
            if self.cleared > 0 && self.saved.is_empty() {
                let only_kept = plan
                    .doc
                    .value()
                    .at(&parent)
                    .and_then(|s| s.members())
                    .is_some_and(|m| m.count() == 1);
                return plan.batch(vec![(if only_kept { parent } else { path }, None)]);
            }
            for (name, digest) in &self.saved {
                if old.get(name).and_then(JsonRef::as_str) != Some(digest) {
                    edits.push((format!("{path}/{}", segment(name)), Some(string(digest)?)));
                }
            }
            return plan.batch(edits);
        }
        if self.saved.is_empty() {
            return Ok(());
        }
        let (path, value) = if plan.doc.value().at(&parent).is_some() {
            (path, JsonValue::from_serializable(&self.saved))
        } else {
            (
                parent,
                JsonValue::from_serializable(&BTreeMap::from([("kept", &self.saved)])),
            )
        };
        plan.batch(vec![(
            path,
            Some(value.map_err(|e| Error::usage(e.to_string()))?),
        )])
    }
}
