//! Resolve a kept proposal's dependencies in the values this source offers.
use super::*;
use openbindings::{Edit, ReferenceReport, ReferenceResolution};
use openbindings_source_pull::BindingProposal;
use std::collections::btree_map::Entry;

type Values = BTreeMap<String, JsonValue>;

/// Entry-only labels carry a literal suffix. Convert once at the boundary
/// with the graph, whose nodes are JSON Pointer paths without the first /.
fn entry_location(raw: &str) -> String {
    let Some((map, key)) = raw.split_once('/') else {
        return raw.to_owned();
    };
    format!("{map}/{}", segment(key))
}
type Evidence<T> = std::result::Result<T, Error>;

/// Each reference site and destination is grouped by the schema it belongs
/// to. An operation's input and output are separate schemas.
fn schema_at(pointer: &str) -> Option<String> {
    let mut parts = pointer.strip_prefix('/')?.split('/');
    let map = parts.next()?;
    let key = parts.next()?;
    match map {
        "schemas" => Some(format!("{map}/{key}")),
        "operations" => {
            let slot = parts.next()?;
            matches!(slot, "input" | "output").then(|| format!("{map}/{key}/{slot}"))
        }
        _ => None,
    }
}

fn schema_target(from: &str, pointer: Option<&str>) -> Evidence<String> {
    pointer.and_then(schema_at).ok_or_else(|| {
        Error::refuse(format!(
            "a reference in {from} has no identifiable schema entry or operation slot"
        ))
        .hint("correct its target before retrying --keep")
    })
}

fn proposed_edit_error(e: &openbindings::EditError) -> Error {
    Error::refuse(format!(
        "cannot read the proposed schemas: {e} ({})",
        e.code()
    ))
    .hint("review the proposal with --check -F json")
}
type Edges = BTreeMap<String, Vec<Evidence<String>>>;

fn references(doc: &Document) -> Evidence<Edges> {
    let observed = match doc.references_with_limits(crate::document_limits::references()) {
        ReferenceReport::Complete { references } => references,
        ReferenceReport::Incomplete { limitation, .. } => {
            let cause = crate::schema::reference_limit(
                &limitation,
                "ob cannot trace the proposal's schema references",
            )
            .unwrap_or(limitation.message);
            return Err(Error::refuse(cause));
        }
    };
    let mut edges = Edges::new();
    for r in observed {
        let Some(from) = r.location.pointer.as_str().and_then(schema_at) else {
            continue;
        };
        let target = match r.resolution {
            ReferenceResolution::Located { target, .. } => {
                schema_target(&from, target.pointer.as_str())
            }
            ReferenceResolution::Unresolved { detail } => Err(Error::refuse(format!(
                "{from} refers to {}: {}",
                r.spelling.as_deref().unwrap_or("an unknown target"),
                detail.message
            ))),
        };
        edges.entry(from).or_default().push(target);
    }
    Ok(edges)
}

pub(super) struct Offers {
    doc: Document,
    edges: Evidence<Edges>,
    unavailable: BTreeMap<String, String>,
    /// Operation slots for which bindings of this source propose different values.
    contested: BTreeSet<String>,
    added_bindings: BTreeMap<String, Vec<String>>,
}

impl Offers {
    pub fn new(full: &Document, report: &PullReport, proposals: &[ProposalEdit]) -> Evidence<Self> {
        let mut unavailable = BTreeMap::new();
        for row in report.existing().into_iter().flatten() {
            let (map, name) = proposal::target(&row);
            if map == "schemas"
                && !matches!(
                    row.status(),
                    ExistingStatus::Current | ExistingStatus::Stale
                )
            {
                let label = format!("schemas/{}", segment(&name));
                let mut why = format!("{label} is {}", row.status().as_str());
                if let Some(message) = row.message() {
                    why.push_str(&format!(": {}", word(message)));
                }
                if let Some(code) = row.reason_code() {
                    why.push_str(&format!(" ({})", word(code)));
                }
                unavailable.insert(label, why);
            }
        }
        // 'full' already holds the additions. Overlay raw schema proposals,
        // before applying any policy for preserving an author's annotations.
        let mut writes = BTreeMap::new();
        let mut contested = BTreeSet::new();
        for (path, value) in proposals.iter().flat_map(|p| &p.writes) {
            let Some(label) = schema_at(path) else {
                continue;
            };
            match writes.entry(label.clone()) {
                Entry::Vacant(e) => {
                    e.insert(value.as_ref());
                }
                Entry::Occupied(e) => {
                    let same = match (*e.get(), value) {
                        (Some(a), Some(b)) => a.semantic_eq(b) == Some(true),
                        (None, None) => true,
                        _ => false,
                    };
                    if !same {
                        contested.insert(label);
                    }
                }
            }
        }
        let mut edits = Vec::new();
        for (label, value) in writes {
            if contested.contains(&label) {
                unavailable.insert(
                    label.clone(),
                    format!("the source proposes different values for {label}"),
                );
            } else if let Some(value) = value {
                edits.push(Edit::set_at(&format!("/{label}"), value.clone()));
            } else {
                unavailable.insert(
                    label.clone(),
                    format!("the source proposes removing {label}"),
                );
            }
        }
        let doc = full.edit(&edits).map_err(|e| proposed_edit_error(&e))?;
        let edges = references(&doc);
        let added_bindings = report
            .added()
            .map(|r| {
                let op = format!("operations/{}", segment(&word(r.operation())));
                let mut needs = if r.reused() {
                    ["input", "output"]
                        .into_iter()
                        .map(|slot| format!("{op}/{slot}"))
                        .filter(|slot| doc.value().at(&format!("/{slot}")).is_some())
                        .collect()
                } else {
                    vec![op]
                };
                needs.extend(
                    r.uses()
                        .into_iter()
                        .flatten()
                        .map(|v| entry_location(&word(v))),
                );
                (format!("bindings/{}", segment(&word(r.binding()))), needs)
            })
            .collect();
        Ok(Self {
            doc,
            edges,
            unavailable,
            contested,
            added_bindings,
        })
    }

    pub fn reached(
        &self,
        entry: &ExistingEntry,
        binding: &BindingProposal,
        proposal: &ProposalEdit,
    ) -> Evidence<Values> {
        // The proposal names the additions its data needs. The existing row
        // names references from held data, which we follow unless it is removed.
        let mut roots: Vec<_> = proposal.uses.iter().map(|v| entry_location(v)).collect();
        let removes_data = binding
            .remove()
            .into_iter()
            .flatten()
            .any(|f| f.as_str().as_deref() == Some("data"));
        if !removes_data {
            roots.extend(entry.references().into_iter().flatten().map(word));
        }
        let mut own = BTreeSet::new();
        let mut overrides = Vec::new();
        for (path, value) in &proposal.writes {
            if let Some(label) = schema_at(path)
                && let Some(value) = value
            {
                if self.contested.contains(&label) {
                    overrides.push(Edit::set_at(path, value.clone()));
                }
                own.insert(label.clone());
                roots.push(label);
            }
        }
        let alternative;
        let alternative_edges;
        let (doc, edges) = if overrides.is_empty() {
            (&self.doc, &self.edges)
        } else {
            alternative = self
                .doc
                .edit(&overrides)
                .map_err(|e| proposed_edit_error(&e))?;
            alternative_edges = references(&alternative);
            (&alternative, &alternative_edges)
        };

        self.collect(doc, edges, roots, &own)
    }

    pub fn schema(&self, label: &str) -> Evidence<Values> {
        self.collect(
            &self.doc,
            &self.edges,
            vec![entry_location(label)],
            &BTreeSet::new(),
        )
    }

    fn collect(
        &self,
        doc: &Document,
        edges: &Evidence<Edges>,
        mut roots: Vec<String>,
        own: &BTreeSet<String>,
    ) -> Evidence<Values> {
        let mut seen = BTreeSet::new();
        let mut fields = Values::new();
        while let Some(label) = roots.pop() {
            if !seen.insert(label.clone()) {
                continue;
            }
            if !own.contains(&label)
                && let Some(reason) = self.unavailable.get(&label)
            {
                return Err(Error::refuse(reason.clone()));
            }
            let value = doc.value().at(&format!("/{label}")).ok_or_else(|| {
                Error::refuse(format!("the report gives no value for {label}")).hint(
                    "ask the source provider to include this dependency before retrying --keep",
                )
            })?;
            if let Some(needs) = self.added_bindings.get(&label) {
                roots.extend(needs.iter().cloned());
            } else if label.starts_with("operations/") && label.matches('/').count() == 1 {
                for slot in ["input", "output"] {
                    if value.get(slot).is_some() {
                        roots.push(format!("{label}/{slot}"));
                    }
                }
            } else if let Some(targets) = edges.as_ref().map_err(Clone::clone)?.get(&label) {
                for target in targets {
                    roots.push(target.clone()?);
                }
            }
            // The binding proposal already carries its own input and output.
            if !own.contains(&label) {
                fields.insert(label, value.to_owned());
            }
        }
        Ok(fields)
    }
}

#[cfg(test)]
#[test]
fn missing_kept_dependencies_name_the_provider_repair() {
    let doc = Document::new();
    let report =
        PullReport::from_json(JsonValue::parse(r#"{"added":[],"exhaustive":true}"#).unwrap())
            .unwrap();
    let offers = Offers::new(&doc, &report, &[]).unwrap();
    let message = offers
        .collect(
            &doc,
            &Ok(Edges::new()),
            vec!["schemas/Missing".into()],
            &BTreeSet::new(),
        )
        .err()
        .unwrap();
    assert!(
        message
            .message
            .contains("the report gives no value for schemas/Missing")
    );
    assert_eq!(
        message.hints,
        ["ask the source provider to include this dependency before retrying --keep"]
    );
}

#[cfg(test)]
#[test]
fn unsupported_dependency_targets_and_invalid_edits_name_the_repair() {
    let message = schema_target("schemas/A", Some("/operations/read")).unwrap_err();
    assert!(message.message.contains("reference in schemas/A"));
    assert_eq!(message.hints, ["correct its target before retrying --keep"]);
    let error = Document::new()
        .set("/missing/X", &JsonValue::null())
        .err()
        .unwrap();
    let message = proposed_edit_error(&error);
    assert!(message.message.contains(error.code()));
    assert_eq!(message.hints, ["review the proposal with --check -F json"]);
}
