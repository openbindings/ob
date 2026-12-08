//! A named alternative to changing a schema shared by two sources.
use super::*;
use openbindings::Edit;

pub(super) struct Split {
    pub label: String,
    pub operations: Vec<String>,
    // Also retain the expected values so two selections in the same command
    // cannot overwrite each other's work.
    writes: Vec<(String, Option<JsonValue>, JsonValue)>,
}

impl Split {
    pub fn candidate(&self, doc: &Document) -> Option<ConformantDocument> {
        let edits: Vec<_> = self
            .writes
            .iter()
            .map(|(path, _, v)| Edit::set_at(path, v.clone()))
            .collect();
        conformant(&doc.edit(&edits).ok()?).ok()
    }
    pub fn confirmed(&self, before: &PullReport, after: &PullReport, shared: &str) -> bool {
        if !after.is_complete() || has_conflict(after) {
            return false;
        }
        let prior: BTreeSet<_> = before
            .existing()
            .into_iter()
            .flatten()
            .filter(|e| e.status() != ExistingStatus::Current)
            .map(|e| proposal::target(&e))
            .collect();
        let mut current = false;
        for entry in after.existing().into_iter().flatten() {
            let (map, key) = proposal::target(&entry);
            let label = format!("{map}/{key}");
            if entry.status() == ExistingStatus::Current {
                current |= label == self.label;
            } else if label == shared || !prior.contains(&(map, key)) {
                return false;
            }
        }
        current
    }
    pub fn bytes(&self) -> usize {
        self.writes
            .iter()
            .map(|(path, _, value)| path.len() + value.text().len())
            .sum()
    }
    pub fn apply(&self, plan: &mut Plan) -> Result<()> {
        for (path, old, _) in &self.writes {
            if !context::same(plan.doc.value().at(path), old.as_ref().map(JsonValue::view)) {
                return Err(Error::refuse(format!(
                    "another selected change writes {path}; pull this proposal separately"
                )));
            }
        }
        plan.batch(
            self.writes
                .iter()
                .map(|(at, _, v)| (at.clone(), Some(v.clone())))
                .collect(),
        )
    }
}

pub(super) fn offer(
    doc: &Document,
    reach: &Reach,
    proposal: &ProposalEdit,
    prefix: &str,
    source: &str,
) -> Option<Split> {
    let old = proposal.label.strip_prefix("schemas/")?;
    let new = format!("{prefix}{old}");
    if old.starts_with(prefix) || doc.value().at(&label("schemas", &new)).is_some() {
        return None;
    }
    let own: Vec<_> = proposal
        .affected
        .iter()
        .filter(|a| a.unbound.is_none())
        .collect();
    if own.is_empty()
        || !proposal.affected.iter().any(|a| !a.through.is_empty())
        || own
            .iter()
            .any(|a| !a.operation.starts_with(prefix) || !a.through.is_empty())
    {
        return None;
    }
    let operations = own.iter().map(|a| a.operation.clone()).collect();
    let own: HashSet<_> = binding_operations(doc, source).map(|(_, op)| op).collect();
    let others: HashSet<_> = entries(doc.value().view(), "bindings")
        .filter(|(_, b)| b.get("source").and_then(JsonRef::as_str) != Some(source))
        .filter_map(|(_, b)| b.get("operation")?.as_str())
        .collect();
    let old_path = label("schemas", old);
    let offered = proposal.writes.first()?.1.as_ref()?;
    // Inspect the proposed shape too, so a recursive reference in its new
    // copy follows the copy. Only SDK-resolved references are rewritten.
    let projected = doc.edit(&[Edit::set_at(&old_path, offered.clone())]).ok()?;
    let mut incoming = BTreeMap::<String, Vec<String>>::new();
    for (site, target) in additions::references(&projected).ok()? {
        incoming.entry(target).or_default().push(site);
    }
    let mut copies = BTreeMap::from([(old_path.clone(), label("schemas", &new))]);
    let mut pending = vec![old_path];
    let mut changes = BTreeMap::new();
    let mut inside = BTreeMap::<String, Vec<Edit>>::new();
    let no_opaque_refs = HashSet::new();
    while let Some(target) = pending.pop() {
        let replacement = string(&format!("#{}", copies[&target])).ok()?;
        for site in incoming.get(&target).into_iter().flatten() {
            let mut parts = site.strip_prefix('/')?.split('/');
            let map = parts.next()?;
            let key = parts.next()?;
            let entry = label(map, key);
            let holder = match map {
                "operations" if own.contains(key) && key.starts_with(prefix) => {
                    format!("{entry}/{}", parts.next()?)
                }
                "schemas"
                    if copies.contains_key(&entry)
                        || reach.bound(&entry, &own, &no_opaque_refs) =>
                {
                    entry.clone()
                }
                _ => continue,
            };
            if !site.ends_with("/$ref")
                || projected.value().at(site)?.as_str()? != format!("#{target}")
            {
                return None;
            }
            if map == "schemas" && !key.starts_with(prefix) {
                if !copies.contains_key(&entry) {
                    let copy = label("schemas", &format!("{prefix}{key}"));
                    if doc.value().at(&copy).is_some() {
                        return None;
                    }
                    copies.insert(entry.clone(), copy);
                    pending.push(entry.clone());
                }
                inside.entry(entry.clone()).or_default().push(Edit::set_at(
                    site.strip_prefix(&entry)?,
                    replacement.clone(),
                ));
            } else {
                // A reference from another operation can reach this slot or
                // schema even when no foreign binding directly names it.
                if others.contains(key) && map == "operations"
                    || reach.bound(&holder, &others, &no_opaque_refs)
                {
                    return None;
                }
                changes.insert(site.clone(), replacement.clone());
            }
        }
    }
    if changes.is_empty() {
        return None;
    }
    for (from, to) in copies {
        let value = projected.value().at(&from)?.to_owned();
        let value = match inside.remove(&from) {
            Some(edits) => Document::from_json(value)
                .edit(&edits)
                .ok()?
                .value()
                .clone(),
            None => value,
        };
        changes.insert(to, value);
    }
    Some(Split {
        label: format!("schemas/{new}"),
        operations,
        writes: changes
            .into_iter()
            .map(|(at, v)| {
                let old = doc.value().at(&at).map(JsonRef::to_owned);
                (at, old, v)
            })
            .collect(),
    })
}
