//! Filter additions by the role's declared opaque dependencies and the SDK's
//! resolved schema references. Never inspect a binding's data.
use super::*;
use openbindings::{ReferenceReport, ReferenceResolution};
use std::collections::{BTreeSet, HashMap};

pub(super) struct Additions {
    values: Vec<(String, JsonValue)>,
    edges: HashMap<String, Vec<String>>,
    pub chosen: BTreeSet<String>,
    blocked: BTreeSet<String>,
    staged: BTreeSet<String>,
    pub withheld: Vec<(String, String)>,
}
impl Additions {
    pub fn select(result: &PullResult, full: &Document, m: &ArgMatches) -> Result<Self> {
        let mut s = Self {
            values: vec![],
            edges: HashMap::new(),
            chosen: BTreeSet::new(),
            blocked: BTreeSet::new(),
            staged: BTreeSet::new(),
            withheld: vec![],
        };
        let added = result.additions();
        for map in ["operations", "schemas", "bindings"] {
            for (key, v) in entries(added.value().value().view(), map) {
                s.values.push((format!("{map}/{key}"), v.to_owned()));
            }
        }
        let report = result.report();
        let selected = many(m, "add");
        let mut found = BTreeSet::new();
        let mut roots = Vec::new();
        for row in report.added() {
            let b = word(row.binding());
            let op = word(row.operation());
            let id = format!("bindings/{b}");
            let needs = s.edges.entry(id.clone()).or_default();
            needs.push(format!("operations/{op}"));
            needs.extend(row.uses().into_iter().flatten().map(word));
            if selected.contains(&b.as_str()) {
                found.insert(b.clone());
            }
            if flag(m, "no-reuse") && row.reused() {
                s.blocked.insert(id);
                s.withheld.push((b, op));
            } else if selected.is_empty() || selected.contains(&b.as_str()) {
                roots.push(id);
            }
        }
        if let Some(key) = selected.iter().find(|k| !found.contains(**k)) {
            return Err(Error::usage(format!(
                "no added binding named {}",
                json::quoted(key)
            )));
        }
        if flag(m, "check") {
            s.chosen.extend(roots);
        } else if selected.is_empty() && s.blocked.is_empty() {
            s.chosen.extend(s.values.iter().map(|(k, _)| k.clone()));
        } else {
            for (at, to) in references(full)? {
                if let (Some(from), Some(target)) = (part(&at), part(&to)) {
                    s.edges.entry(from).or_default().push(target);
                }
            }
            s.include(roots)?;
        }
        Ok(s)
    }
    fn include(&mut self, mut queue: Vec<String>) -> Result<()> {
        while let Some(id) = queue.pop() {
            if self.blocked.contains(&id) {
                return Err(Error::refuse(format!(
                    "the selected change requires {id}, withheld by --no-reuse"
                )));
            }
            if self.chosen.insert(id.clone())
                && let Some(needs) = self.edges.get(&id)
            {
                queue.extend(needs.iter().cloned());
            }
        }
        Ok(())
    }
    pub fn has_unselected(&self) -> bool {
        self.values
            .iter()
            .any(|(key, _)| !self.chosen.contains(key))
    }
    pub fn for_proposal(&mut self, full: &Document, proposal: &ProposalEdit) -> Result<()> {
        if !self.has_unselected() {
            return Ok(());
        }
        let mut roots = proposal.uses.clone();
        if proposal.writes.iter().any(|(p, v)| {
            v.is_some() && (p.starts_with("/schemas/") || p.starts_with("/operations/"))
        }) {
            let mut scratch = Plan::new(full);
            scratch.batch(proposal.writes.clone())?;
            for (site, target) in references(&scratch.doc)? {
                if proposal.writes.iter().any(|(p, _)| {
                    site.strip_prefix(p)
                        .is_some_and(|tail| tail.starts_with('/'))
                }) && let Some(label) = part(&target)
                {
                    roots.push(label);
                }
            }
        }
        self.include(roots)
    }
    pub fn apply(&mut self, plan: &mut Plan) -> Result<()> {
        let mut changes = Vec::new();
        let mut maps = Vec::new();
        for (id, v) in &self.values {
            if !self.chosen.contains(id) || !self.staged.insert(id.clone()) {
                continue;
            }
            let pointer = format!("/{id}");
            if let Some(old) = plan.doc.value().at(&pointer) {
                if old.to_owned().semantic_eq(v) != Some(true) {
                    return Err(Error::refuse(format!(
                        "two sources would add different values at {id}"
                    )));
                }
                continue;
            }
            if let Some((map, _)) = id.split_once('/') {
                maps.push(map.into());
            }
            changes.push((pointer, Some(v.clone())));
        }
        plan.ensure_maps(maps)?;
        plan.batch(changes)
    }
    pub fn counts(&self) -> [usize; 3] {
        ["operations/", "schemas/", "bindings/"].map(|map| {
            self.values
                .iter()
                .filter(|(k, _)| k.starts_with(map) && self.chosen.contains(k))
                .count()
        })
    }
}
fn part(pointer: &str) -> Option<String> {
    let mut parts = pointer.strip_prefix('/')?.split('/');
    Some(format!("{}/{}", parts.next()?, parts.next()?))
}
pub(super) fn references(doc: &Document) -> Result<Vec<(String, String)>> {
    let ReferenceReport::Complete { references } = doc.references() else {
        return Err(Error::refuse(
            "could not determine all schema references needed by the selection",
        ));
    };
    Ok(references
        .into_iter()
        .filter_map(|r| {
            let ReferenceResolution::Located { target, .. } = r.resolution else {
                return None;
            };
            Some((
                r.location.pointer.as_str()?.into(),
                target.pointer.as_str()?.into(),
            ))
        })
        .collect())
}
