//! A named alternative to changing a schema shared by two sources.
use super::*;
use openbindings::Edit;

pub(super) struct Split {
    pub label: String,
    pub operations: Vec<String>,
    // First candidate in the group that confirmed this split, within its source.
    group: usize,
    writes: Writes,
}

// Keep the starting shape and the individual reference moves separate. Two
// splits can copy the same schema and move different references inside it.
#[derive(Default)]
struct Writes {
    copies: BTreeMap<String, JsonValue>,
    references: BTreeMap<String, JsonValue>,
}

impl Writes {
    fn paths(&self) -> impl Iterator<Item = &String> {
        self.copies.keys().chain(self.references.keys())
    }

    fn combine(splits: &[&Split]) -> std::result::Result<Self, String> {
        let mut result = Self::default();
        for split in splits {
            for (writes, combined) in [
                (&split.writes.copies, &mut result.copies),
                (&split.writes.references, &mut result.references),
            ] {
                for (path, value) in writes {
                    if let Some(other) = combined.get(path) {
                        if !context::same(Some(other.view()), Some(value.view())) {
                            return Err(path.clone());
                        }
                    } else {
                        combined.insert(path.clone(), value.clone());
                    }
                }
            }
        }
        Ok(result)
    }

    fn changes(self) -> std::result::Result<Vec<(String, JsonValue)>, String> {
        let mut inside = BTreeMap::<&str, Vec<Edit>>::new();
        let mut changes = Vec::new();
        for (site, target) in self.references {
            if let Some(entry) = proposal::entry_of(&site)
                && let Some((copy, _)) = self.copies.get_key_value(entry)
            {
                inside
                    .entry(copy)
                    .or_default()
                    .push(Edit::set_at(&site[entry.len()..], target));
            } else {
                changes.push((site, target));
            }
        }
        for (path, base) in &self.copies {
            let value = match inside.remove(path.as_str()) {
                Some(edits) => crate::document_limits::document(base.text())
                    .map_err(|_| path.clone())?
                    .edit(&edits)
                    .map_err(|_| path.clone())?
                    .value()
                    .clone(),
                None => base.clone(),
            };
            changes.push((path.clone(), value));
        }
        Ok(changes)
    }

    fn bytes(&self) -> usize {
        self.copies
            .iter()
            .chain(&self.references)
            .map(|(path, value)| path.len() + value.text().len())
            .sum()
    }
}

fn collision(path: impl std::fmt::Display) -> Error {
    Error::refuse(format!(
        "another selected change writes {path}; pull this proposal separately"
    ))
}

/// Check all selected paths before changing the plan, independent of source
/// and report order. An ordinary proposal may replace a whole output while
/// a split moves just one reference within it.
pub(super) fn apply(rows: &[Row], flags: &[&str], plan: &mut Plan, m: &ArgMatches) -> Result<()> {
    let proposals = rows
        .iter()
        .filter_map(|r| Some((&r.key, r.pulled.as_ref()?)))
        .flat_map(|(source, p)| p.proposals.iter().map(move |q| (source, p, q)));
    let mut selected = Vec::new();
    let mut groups = BTreeMap::new();
    for (source, _, proposal) in proposals.clone() {
        if let Some(split) = &proposal.split
            && flags.contains(&split.label.as_str())
        {
            if flags.contains(&proposal.label.as_str()) {
                return Err(Error::usage(format!(
                    "choose either --apply={} or --apply={}",
                    proposal.label, split.label
                )));
            }
            groups
                .entry((source, split.group))
                .or_insert_with(Vec::new)
                .push(&split.label);
            selected.push(split);
        }
    }
    if selected.is_empty() {
        return Ok(());
    }
    if groups.len() > 1 {
        let mut error = Error::refuse(
            "apply these prefixed schema proposals in separate runs because no pull confirmed them together",
        );
        for ((source, _), labels) in groups {
            let mut options = String::new();
            for label in labels {
                options.push_str(&format!(" --apply={}", text::shell(label)));
            }
            if flag(m, "dry-run") {
                options.push_str(" --dry-run");
            }
            error = error.hint(SourceCommands::new(one(m, "obi"), source).pull(&options));
        }
        return Err(error);
    }
    let writes = Writes::combine(&selected).map_err(collision)?;
    for (_, pull, p) in proposals {
        if !p.selected(flags, &pull.kept)
            || p.split
                .as_ref()
                .is_some_and(|s| flags.contains(&s.label.as_str()))
        {
            continue;
        }
        for (path, _) in &p.writes {
            if let Some(at) = writes.paths().find(|at| proposal::overlaps(at, path)) {
                return Err(collision(at));
            }
        }
    }
    plan.batch(
        writes
            .changes()
            .map_err(collision)?
            .into_iter()
            .map(|(at, v)| (at, Some(v)))
            .collect(),
    )
}

struct Candidate<'a> {
    index: usize,
    shared: String,
    copy: String,
    offered: &'a JsonValue,
    operations: Vec<String>,
}

fn candidate<'a>(
    index: usize,
    p: &'a ProposalEdit,
    doc: &Document,
    prefix: &str,
) -> Option<Candidate<'a>> {
    let old = p.label.strip_prefix("schemas/")?;
    let copy = label("schemas", &format!("{prefix}{old}"));
    if old.starts_with(prefix)
        || doc.value().at(&copy).is_some()
        || !p.affected.iter().any(|a| !a.through.is_empty())
    {
        return None;
    }
    let mut operations = Vec::new();
    for a in p.affected.iter().filter(|a| a.unbound.is_none()) {
        if !a.operation.starts_with(prefix) || !a.through.is_empty() {
            return None;
        }
        operations.push(a.operation.clone());
    }
    if operations.is_empty() {
        return None;
    }
    Some(Candidate {
        index,
        shared: label("schemas", old),
        copy,
        offered: p.writes.first()?.1.as_ref()?,
        operations,
    })
}

struct References<'a> {
    doc: &'a Document,
    projected: Document,
    incoming: BTreeMap<String, Vec<String>>,
    proposed: BTreeSet<&'a str>,
    reach: &'a Reach,
    own: HashSet<&'a str>,
    others: HashSet<&'a str>,
    prefix: &'a str,
}

impl References<'_> {
    fn split(&self, candidate: &Candidate) -> Option<Split> {
        let mut copies = BTreeMap::from([(candidate.shared.clone(), candidate.copy.clone())]);
        let mut pending = vec![candidate.shared.clone()];
        let mut writes = Writes::default();
        let mut moved = false;
        let no_opaque_refs = HashSet::new();
        while let Some(target) = pending.pop() {
            let replacement = string(&format!("#{}", copies[&target])).ok()?;
            for site in self.incoming.get(&target).into_iter().flatten() {
                let entry = proposal::entry_of(site)?;
                // For this split use its offered root and every other schema
                // as authored. Do not mix in another candidate's offered shape.
                let holder = if entry == candidate.copy {
                    candidate.shared.as_str()
                } else if entry == candidate.shared || self.proposed.contains(entry) {
                    continue;
                } else {
                    entry
                };
                let (map, key) = holder.strip_prefix('/')?.split_once('/')?;
                let rest = &site[entry.len()..];
                let scope = match map {
                    "operations" if self.own.contains(key) && key.starts_with(self.prefix) => {
                        format!("{holder}/{}", rest.strip_prefix('/')?.split('/').next()?)
                    }
                    "schemas"
                        if copies.contains_key(holder)
                            || self.reach.bound(holder, &self.own, &no_opaque_refs) =>
                    {
                        holder.to_owned()
                    }
                    _ => continue,
                };
                if !site.ends_with("/$ref")
                    || self.projected.value().at(site)?.as_str()? != format!("#{target}")
                {
                    return None;
                }
                let dest = if map == "schemas" && !key.starts_with(self.prefix) {
                    if !copies.contains_key(holder) {
                        let copy = label("schemas", &format!("{}{key}", self.prefix));
                        if self.doc.value().at(&copy).is_some() {
                            return None;
                        }
                        copies.insert(holder.to_owned(), copy);
                        pending.push(holder.to_owned());
                    }
                    format!("{}{rest}", copies[holder])
                } else {
                    if map == "operations" && self.others.contains(key)
                        || self.reach.bound(&scope, &self.others, &no_opaque_refs)
                    {
                        return None;
                    }
                    moved = true;
                    site.clone()
                };
                writes.references.insert(dest, replacement.clone());
            }
        }
        if !moved {
            return None;
        }
        for (from, to) in copies {
            let base = if from == candidate.shared {
                candidate.offered.clone()
            } else {
                self.doc.value().at(&from)?.to_owned()
            };
            writes.copies.insert(to, base);
        }
        Some(Split {
            label: candidate.copy.strip_prefix('/')?.to_owned(),
            operations: candidate.operations.clone(),
            group: candidate.index,
            writes,
        })
    }
}

pub(super) fn offer(
    doc: &Document,
    reach: &Reach,
    pull: &mut Pulled,
    prefix: &str,
    source: &str,
    remaining: &mut usize,
    confirm: impl Fn(&ConformantDocument) -> Option<PullReport>,
) -> Result<()> {
    if !pull.report.exhaustive()
        || pull
            .report
            .omitted()
            .into_iter()
            .flatten()
            .any(|o| o.status() == OmittedStatus::ImplementationUnsupported)
    {
        return Ok(());
    }
    let candidates: Vec<_> = pull
        .proposals
        .iter()
        .enumerate()
        .filter(|(_, p)| !pull.kept.contains_key(&p.label))
        .filter_map(|(i, p)| candidate(i, p, doc, prefix))
        .collect();
    if candidates.is_empty() {
        return Ok(());
    }
    // Include every proposed shape in one SDK reference scan, alongside the
    // original schemas needed for copies of intermediate references.
    let edits: Vec<_> = candidates
        .iter()
        .map(|c| Edit::set_at(&c.copy, c.offered.clone()))
        .collect();
    let Ok(projected) = doc.edit(&edits) else {
        return Ok(());
    };
    let Ok(sites) = additions::references(&projected) else {
        return Ok(());
    };
    let mut incoming = BTreeMap::<_, Vec<_>>::new();
    for (site, target) in sites {
        incoming.entry(target).or_default().push(site);
    }
    let graph = References {
        doc,
        projected,
        incoming,
        reach,
        prefix,
        proposed: candidates.iter().map(|c| c.copy.as_str()).collect(),
        own: binding_operations(doc, source).map(|(_, op)| op).collect(),
        others: entries(doc.value().view(), "bindings")
            .filter(|(_, b)| b.get("source").and_then(JsonRef::as_str) != Some(source))
            .filter_map(|(_, b)| b.get("operation")?.as_str())
            .collect(),
    };
    let mut splits = Vec::new();
    let mut budget = *remaining;
    for c in &candidates {
        if let Some(split) = graph.split(c) {
            reserve(&mut budget, split.writes.bytes())?;
            splits.push((c.index, split));
        }
    }
    let prior: BTreeMap<_, _> = pull
        .report
        .existing()
        .into_iter()
        .flatten()
        .filter(|e| e.status() != ExistingStatus::Current)
        .map(|e| (proposal::target(&e), e.status()))
        .collect();
    let mut conflicts = BTreeMap::new();
    for o in pull
        .report
        .omitted()
        .into_iter()
        .flatten()
        .filter(|o| o.status() == OmittedStatus::Conflict)
    {
        conflicts
            .entry((o.existing().map(word), o.item().map(word)))
            .or_insert_with(Vec::new)
            .push(o.value().value().clone());
    }
    let mut accepted = vec![None; splits.len()];
    let assess = |group: &[usize]| {
        let selected: Vec<_> = group.iter().map(|i| &splits[*i].1).collect();
        let changes = Writes::combine(&selected)
            .and_then(Writes::changes)
            .map_err(|path| vec![path])?;
        let edits: Vec<_> = changes
            .into_iter()
            .map(|(at, v)| Edit::set_at(&at, v))
            .collect();
        let candidate = doc.edit(&edits).ok().and_then(|d| conformant(&d).ok());
        let report = candidate.as_ref().and_then(&confirm).ok_or_else(Vec::new)?;
        let mut current = BTreeSet::new();
        let mut stale = BTreeSet::new();
        let mut problems = Vec::new();
        for e in report.existing().into_iter().flatten() {
            let target = proposal::target(&e);
            let (map, key) = &target;
            let entry = format!("{map}/{key}");
            if e.status() == ExistingStatus::Current {
                current.insert(entry);
            } else {
                let before = prior.get(&target);
                if before.is_none()
                    || e.status() == ExistingStatus::Unassessed
                        && before != Some(&ExistingStatus::Unassessed)
                {
                    let at = label(map, key);
                    if *map == "bindings"
                        && let Some(op) = doc
                            .value()
                            .at(&at)
                            .and_then(|b| b.get("operation"))
                            .and_then(JsonRef::as_str)
                    {
                        problems.push(label("operations", op));
                    }
                    problems.push(at);
                }
                stale.insert(entry);
            }
        }
        let mut prior_conflicts = conflicts.clone();
        let mut blocked_by_report = !report.exhaustive();
        for o in report.omitted().into_iter().flatten().filter(|o| {
            matches!(
                o.status(),
                OmittedStatus::Conflict | OmittedStatus::ImplementationUnsupported
            )
        }) {
            if o.status() == OmittedStatus::Conflict
                && let Some(earlier) =
                    prior_conflicts.get_mut(&(o.existing().map(word), o.item().map(word)))
                && let Some(i) = earlier
                    .iter()
                    .position(|v| v.semantic_eq(o.value().value()) == Some(true))
            {
                earlier.swap_remove(i);
                continue;
            }
            // An unsupported omission can have no location.
            blocked_by_report = true;
            problems.extend(
                o.existing()
                    .into_iter()
                    .chain(o.item())
                    .chain(o.through().into_iter().flatten())
                    .chain(o.also_identifies().into_iter().flatten())
                    .map(|v| format!("/{}", word(v))),
            );
        }
        if blocked_by_report || !problems.is_empty() {
            return Err(problems);
        }
        Ok(group
            .iter()
            .map(|i| {
                let (j, split) = &splits[*i];
                current.contains(&split.label) && !stale.contains(&pull.proposals[*j].label)
            })
            .collect())
    };
    confirm_groups(&mut accepted, assess, |i, path| {
        let (j, split) = &splits[i];
        path.strip_prefix('/') == Some(&pull.proposals[*j].label)
            || split.writes.paths().any(|at| proposal::overlaps(at, path))
            || path
                .strip_prefix("/operations/")
                .and_then(|p| p.split('/').next())
                .is_some_and(|op| split.operations.iter().any(|s| s == op))
    });
    for ((index, mut split), group) in splits.into_iter().zip(accepted) {
        if let Some(group) = group {
            split.group = group;
            reserve(remaining, split.writes.bytes())?;
            pull.proposals[index].split = Some(split);
        }
    }
    Ok(())
}

/// A report can confirm individual names even if a different split
/// was not recognized. For a conflict or new drift, check the remaining names
/// together without the implicated writes. An unlocated failure is bisected.
fn confirm_groups(
    accepted: &mut [Option<usize>],
    assess: impl Fn(&[usize]) -> std::result::Result<Vec<bool>, Vec<String>>,
    touches: impl Fn(usize, &str) -> bool,
) {
    if accepted.is_empty() {
        return;
    }
    let mut groups = vec![(0..accepted.len()).collect::<Vec<_>>()];
    while let Some(mut group) = groups.pop() {
        match assess(&group) {
            Ok(results) => {
                let confirmed = group[0];
                for (i, recognized) in group.into_iter().zip(results) {
                    if recognized {
                        accepted[i] = Some(confirmed);
                    }
                }
            }
            Err(_) if group.len() == 1 => {}
            Err(paths) if paths.is_empty() => {
                let rest = group.split_off(group.len() / 2);
                groups.extend([rest, group]);
            }
            Err(paths) => {
                let (implicated, others): (Vec<_>, Vec<_>) = group
                    .into_iter()
                    .partition(|i| paths.iter().any(|path| touches(*i, path)));
                if others.is_empty() {
                    // The same location implicates every split in this group.
                    groups.extend(implicated.into_iter().rev().map(|i| vec![i]));
                } else if !implicated.is_empty() {
                    groups.extend([others, implicated]);
                }
            }
        }
    }
}

#[test]
fn keep_only_the_splits_the_confirmation_recognized() {
    use std::cell::RefCell;
    let pulls = RefCell::new(Vec::new());
    let mut accepted = [None; 4];
    confirm_groups(
        &mut accepted,
        |group| {
            pulls.borrow_mut().push(group.to_vec());
            Ok(group.iter().map(|i| *i != 2).collect())
        },
        |_, _| false,
    );
    assert_eq!(accepted, [Some(0), Some(0), None, Some(0)]);
    assert_eq!(pulls.into_inner(), [vec![0, 1, 2, 3]]);
}

#[test]
fn isolate_a_conflicting_copy_and_check_the_other_splits_together() {
    use std::cell::RefCell;
    let pulls = RefCell::new(Vec::new());
    let mut accepted = [None; 5];
    confirm_groups(
        &mut accepted,
        |group| {
            pulls.borrow_mut().push(group.to_vec());
            if group.contains(&1) && group.contains(&4) {
                Err(vec!["/schemas/desk.Page".into()])
            } else {
                Ok(vec![true; group.len()])
            }
        },
        |i, _| i == 1 || i == 4,
    );
    assert_eq!(accepted, [Some(0), Some(1), Some(0), Some(0), Some(4)]);
    assert_eq!(
        pulls.into_inner(),
        [
            vec![0, 1, 2, 3, 4],
            vec![1, 4],
            vec![1],
            vec![4],
            vec![0, 2, 3]
        ]
    );
}
