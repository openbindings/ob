//! Filter additions by the role's declared opaque dependencies and the SDK's
//! resolved schema references. Never inspect a binding's data.
use super::*;
use openbindings::{Edit, ReferenceReport, ReferenceResolution};
use std::collections::{BTreeSet, HashMap};

pub(super) struct Additions {
    values: Vec<(String, JsonValue)>,
    edges: HashMap<String, Vec<String>>,
    pub chosen: BTreeSet<String>,
    staged: BTreeSet<String>,
    /// What this pull wrote, as labels: not what another source of the run
    /// had already added.
    written: BTreeSet<String>,
}
impl Additions {
    pub fn select(result: &PullResult, full: &Document, m: &ArgMatches) -> Result<Self> {
        Self::build(result, full, m, false)
    }
    /// The additions of a pull run again once proposals that conflicts
    /// waited on are applied: every one, when the run applies its additions,
    /// and none when --add named the ones it wanted.
    pub fn after_apply(result: &PullResult, full: &Document, m: &ArgMatches) -> Result<Self> {
        Self::build(result, full, m, true)
    }
    fn build(result: &PullResult, full: &Document, m: &ArgMatches, after: bool) -> Result<Self> {
        let mut s = Self {
            values: vec![],
            edges: HashMap::new(),
            chosen: BTreeSet::new(),
            staged: BTreeSet::new(),
            written: BTreeSet::new(),
        };
        let added = result.additions();
        for map in ["operations", "schemas", "bindings"] {
            for (key, v) in entries(added.value().value().view(), map) {
                s.values.push((format!("{map}/{key}"), v.to_owned()));
            }
        }
        let report = result.report();
        // Operations and bindings are written in the order the report lists
        // the additions, the order its rows show: the additions maps' member
        // order means nothing, and the document keeps the order keys are
        // written in. A schema keeps its place in the additions.
        let mut order: HashMap<String, usize> = HashMap::new();
        for row in report.added() {
            for id in [
                format!("operations/{}", word(row.operation())),
                format!("bindings/{}", word(row.binding())),
            ] {
                let next = order.len();
                order.entry(id).or_insert(next);
            }
        }
        s.values.sort_by_key(|(id, _)| {
            let map = ["operations/", "schemas/", "bindings/"]
                .iter()
                .position(|prefix| id.starts_with(prefix));
            (map, order.get(id).copied().unwrap_or(usize::MAX))
        });
        let selected = added_names(m);
        let mut found = BTreeSet::new();
        // A binding the pull finds current is what --add asks for, already
        // there, so naming it adds nothing and is no error (R5). Any other
        // status says the document holds what the source does not offer.
        for e in report.existing().into_iter().flatten() {
            let (map, key) = proposal::target(&e);
            if map == "bindings" && e.status() == ExistingStatus::Current {
                found.insert(key);
            }
        }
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
            if selected.is_empty() || (!after && selected.contains(&b.as_str())) {
                roots.push(id);
            }
        }
        if let Some(key) = selected.iter().find(|k| !after && !found.contains(**k)) {
            let rows: Vec<_> = report
                .added()
                .map(|a| (word(a.binding()), word(a.operation())))
                .collect();
            let offered: Vec<_> = rows.iter().map(|(b, _)| b.as_str()).collect();
            let there = crate::names::There {
                holder: "the pull",
                noun: ("added binding", "added bindings"),
                names: &offered,
                list: None,
            };
            // --add names an added binding; an operation's key typed for it
            // gets that operation's one added binding (item 5).
            let parts: Vec<_> = rows
                .iter()
                .map(|(binding, operation)| crate::names::Part {
                    map: "bindings",
                    key: binding,
                    operation: Some(operation),
                })
                .collect();
            let typed = many(m, "add")
                .into_iter()
                .find(|typed| typed.strip_prefix("bindings/").unwrap_or(typed) == *key)
                .unwrap_or(key);
            return Err(unnamed(crate::names::unknown_part(
                &format!("no added binding named {}", json::quoted(key)),
                typed,
                "bindings",
                &parts,
                &there,
            )));
        }
        // An addition comes with what it needs, and only that: a schema the
        // pull offers only for a proposal comes with the proposal (for_proposal).
        // A check traces it too, so its report names what a pull would add.
        let traced = match references(full) {
            Ok(traced) => traced,
            // Too large to trace: every addition, as a pull without names applies.
            Err(_) if selected.is_empty() && !after => {
                s.chosen.extend(s.values.iter().map(|(k, _)| k.clone()));
                return Ok(s);
            }
            Err(e) => return Err(e),
        };
        for (at, to) in traced {
            if let (Some(from), Some(target)) = (part(&at), part(&to)) {
                s.edges.entry(from).or_default().push(target);
            }
        }
        s.include(roots);
        Ok(s)
    }
    fn include(&mut self, mut queue: Vec<String>) {
        while let Some(id) = queue.pop() {
            if self.chosen.insert(id.clone())
                && let Some(needs) = self.edges.get(&id)
            {
                queue.extend(needs.iter().cloned());
            }
        }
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
        self.include(roots);
        Ok(())
    }
    /// The operations and schemas of these additions that `doc` lacks, as
    /// edits of it: what a schema in it may refer to once they are written.
    pub fn edits(&self, doc: &Document) -> Vec<Edit> {
        let mut edits = Vec::new();
        for map in ["operations", "schemas"] {
            let held = doc.value().get(map);
            let lacking: Vec<_> = self
                .values
                .iter()
                .filter_map(|(id, v)| Some((id.strip_prefix(map)?.strip_prefix('/')?, v)))
                .filter(|(key, _)| held.is_none_or(|held| held.get(key).is_none()))
                .collect();
            if held.is_some() {
                let at = |key| label(map, key);
                edits.extend(
                    lacking
                        .iter()
                        .map(|(key, v)| Edit::set_at(&at(key), (*v).clone())),
                );
            } else if !lacking.is_empty() {
                let members: Vec<_> = lacking
                    .iter()
                    .map(|(key, v)| format!("{}:{}", json::quoted(key), v.text()))
                    .collect();
                if let Ok(map_value) = JsonValue::parse(format!("{{{}}}", members.join(","))) {
                    edits.push(Edit::set_at(&format!("/{map}"), map_value));
                }
            }
        }
        edits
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
            self.written.insert(id.clone());
            changes.push((pointer, Some(v.clone())));
        }
        plan.ensure_maps(maps)?;
        plan.batch(changes)
    }
    /// The bindings this pull wrote, as labels, in the order it wrote them.
    pub fn bindings(&self) -> impl Iterator<Item = &str> {
        self.values
            .iter()
            .map(|(k, _)| k.as_str())
            .filter(|k| k.starts_with("bindings/") && self.written.contains(*k))
    }
    /// The schemas this pull wrote, as labels, in the kind's order; for a
    /// check, which writes nothing, the ones a pull would write.
    pub fn schemas(&self, check: bool) -> Vec<&str> {
        self.values
            .iter()
            .map(|(k, _)| k.as_str())
            .filter(|k| k.starts_with("schemas/") && self.counted(k, check))
            .collect()
    }
    /// What this pull wrote, or for a check would write, as counts of
    /// operations, schemas and bindings.
    pub fn counts(&self, check: bool) -> [usize; 3] {
        ["operations/", "schemas/", "bindings/"].map(|map| {
            self.values
                .iter()
                .filter(|(k, _)| k.starts_with(map) && self.counted(k, check))
                .count()
        })
    }
    fn counted(&self, label: &str, check: bool) -> bool {
        if check {
            self.chosen.contains(label)
        } else {
            self.written.contains(label)
        }
    }
}
/// The added bindings --add names, by key or by the label the report shows
/// (`bindings/<key>`); a binding key holds no `/` (OBI-04).
pub(super) fn added_names(m: &ArgMatches) -> Vec<&str> {
    many(m, "add")
        .into_iter()
        .map(|k| k.strip_prefix("bindings/").unwrap_or(k))
        .collect()
}
fn part(pointer: &str) -> Option<String> {
    let mut parts = pointer.strip_prefix('/')?.split('/');
    Some(format!("{}/{}", parts.next()?, parts.next()?))
}
pub(super) fn references(doc: &Document) -> Result<Vec<(String, String)>> {
    let references = match doc.references() {
        ReferenceReport::Complete { references } => references,
        ReferenceReport::Incomplete { limitation, .. } => {
            return Err(Error::refuse(
                crate::schema::reference_limit(
                    &limitation,
                    "ob cannot follow every schema reference the pull needs, and nothing was written",
                )
                .unwrap_or_else(|| {
                    "could not determine all schema references needed by the selection".to_owned()
                }),
            ));
        }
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
