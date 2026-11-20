use super::*;
use openbindings_source_pull::{ExistingTarget, Proposal};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn target(entry: &ExistingEntry) -> (&'static str, String) {
    match entry.target() {
        ExistingTarget::Schema(s) => ("schemas", word(s)),
        ExistingTarget::Binding(s) => ("bindings", word(s)),
        ExistingTarget::Source(s) => ("sources", word(s)),
    }
}

pub(super) struct ProposalEdit {
    pub label: String,
    pub writes: Vec<edit::Change>,
    pub uses: Vec<String>,
    pub affected: Option<Affected>,
    pub breaking: bool,
    pub contested: BTreeSet<String>,
}
pub(super) struct Affected {
    pub operation: String,
    pub bindings: Vec<String>,
    pub dependencies: Vec<String>,
    pub slots: Vec<String>,
}
impl Affected {
    pub fn shared(&self) -> bool {
        !self.bindings.is_empty() || !self.dependencies.is_empty()
    }
    pub fn note(&self) -> String {
        let mut effects = Vec::new();
        if !self.bindings.is_empty() {
            effects.push(format!(
                "{} is also realized by {}",
                self.operation,
                self.bindings.join(", ")
            ));
        }
        if !self.dependencies.is_empty() {
            effects.push(format!(
                "{} is consumed by {}",
                self.operation,
                self.dependencies.join(", ")
            ));
        }
        effects.join("; ")
    }
}
impl ProposalEdit {
    pub fn new(entry: &ExistingEntry, doc: &Document) -> Option<Self> {
        let (map, key) = target(entry);
        let label = format!("{map}/{key}");
        let mut p = Self {
            label: label.clone(),
            writes: vec![],
            uses: vec![],
            affected: None,
            breaking: entry.change() == Some(Change::Breaking),
            contested: BTreeSet::new(),
        };
        match entry.proposal()? {
            Proposal::Schema(s) => p.writes.push((format!("/{label}"), Some(s.schema()))),
            Proposal::Source(s) => p.writes.push((format!("/{label}/data"), s.data())),
            Proposal::Binding(b) => {
                let operation = doc.value().at(&format!("/{label}/operation"))?.as_str()?;
                let removes: Vec<_> = b.remove().into_iter().flatten().map(word).collect();
                let mut slots = Vec::new();
                for (field, value) in [
                    ("data", b.data()),
                    ("input", b.input()),
                    ("output", b.output()),
                ] {
                    if value.is_none() && !removes.iter().any(|f| f == field) {
                        continue;
                    }
                    let path = if field == "data" {
                        format!("/{label}/data")
                    } else {
                        slots.push(field.to_string());
                        format!("/operations/{operation}/{field}")
                    };
                    p.writes.push((path, value));
                }
                p.uses = b.uses().into_iter().flatten().map(word).collect();
                if !slots.is_empty() {
                    p.affected = Some(Affected {
                        operation: operation.into(),
                        bindings: vec![],
                        dependencies: vec![],
                        slots,
                    });
                }
            }
        }
        Some(p)
    }
    pub fn find_affected(&mut self, doc: &Document, remaining: &mut usize) -> Result<()> {
        let Some(a) = self.affected.as_mut() else {
            return Ok(());
        };
        let own = self.label.strip_prefix("bindings/").unwrap_or("");
        for (map, list) in [
            ("bindings", &mut a.bindings),
            ("dependencies", &mut a.dependencies),
        ] {
            for key in names(doc, map, "operation", &a.operation) {
                if map == "bindings" && key == own {
                    continue;
                }
                reserve(remaining, size_of::<String>() + key.len())?;
                list.push(key.to_owned());
            }
        }
        Ok(())
    }
    pub fn selected(&self, flags: &[&str]) -> bool {
        self.contested.is_empty()
            && (flags.contains(&self.label.as_str())
                || flags.contains(&"")
                    && !(self.breaking && self.affected.as_ref().is_some_and(Affected::shared)))
    }
}
// Compare authorized writes as well as labels. Distinct bindings can propose
// incompatible values for the same operation's input or output.
pub(super) fn contests(rows: &mut [Row], remaining: &mut usize) -> Result<()> {
    let mut owners: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
    for (i, row) in rows.iter().enumerate() {
        if let Some(p) = &row.pulled {
            for (j, proposal) in p.proposals.iter().enumerate() {
                for (path, _) in &proposal.writes {
                    owners.entry(path.clone()).or_default().push((i, j));
                }
            }
        }
    }
    for (path, at) in owners {
        if at.len() < 2 {
            continue;
        }
        let values: Vec<_> = at
            .iter()
            .filter_map(|&(i, j)| {
                let p = &rows[i].pulled.as_ref()?.proposals[j];
                Some((i, p.writes.iter().find(|(key, _)| key == &path)?.1.clone()))
            })
            .collect();
        let Some((_, first)) = values.first() else {
            continue;
        };
        if values.iter().all(|(_, v)| {
            context::same(
                first.as_ref().map(JsonValue::view),
                v.as_ref().map(JsonValue::view),
            )
        }) {
            continue;
        }
        let sources: BTreeSet<_> = values.iter().map(|(i, _)| rows[*i].key.clone()).collect();
        let per_entry = sources
            .iter()
            .map(|s| size_of::<String>() + s.len())
            .sum::<usize>();
        reserve(remaining, at.len().saturating_mul(per_entry))?;
        for (i, j) in at {
            if let Some(p) = &mut rows[i].pulled {
                p.proposals[j].contested.extend(sources.iter().cloned());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expanded_relationships_share_one_memory_budget() {
        let doc = Document::parse(r#"{"bindings":{"a":{"operation":"op"},"b":{"operation":"op"}},"dependencies":{"calls":{"operation":"op"}}}"#).unwrap();
        let mut proposal = ProposalEdit {
            label: "bindings/a".into(),
            writes: vec![],
            uses: vec![],
            affected: Some(Affected {
                operation: "op".into(),
                bindings: vec![],
                dependencies: vec![],
                slots: vec!["input".into()],
            }),
            breaking: true,
            contested: BTreeSet::new(),
        };
        let mut budget = size_of::<String>() + 1;
        let error = proposal.find_affected(&doc, &mut budget).unwrap_err();
        assert_eq!(budget, 0);
        assert!(error.message.contains("combined pull report"));
        assert_eq!(error.status, Status::Refused);
    }
}
