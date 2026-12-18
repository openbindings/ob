//! Filter additions by the role's declared opaque dependencies and the SDK's
//! resolved schema references. Never inspect a binding's data.
use super::*;
use openbindings::{Edit, ReferenceReport, ReferenceResolution};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone)]
pub(super) struct Additions {
    values: Vec<(String, JsonValue)>,
    edges: HashMap<String, Vec<String>>,
    pub chosen: BTreeSet<String>,
    staged: BTreeSet<String>,
    /// What this pull wrote, as labels: not what another source of the run
    /// had already added.
    written: BTreeSet<String>,
    /// What each added binding needs was traced, so what none needs is known.
    traced: bool,
    /// The additions no added binding and no proposal of the pull needs, as
    /// labels, which nothing brings in.
    pub unneeded: Vec<String>,
}
impl Additions {
    pub fn select(result: &PullResult, full: &Document, m: &ArgMatches) -> Result<Self> {
        Self::build(result, full, m, false)
    }
    /// The additions of a pull run again once proposals that conflicts
    /// waited on are applied. A scoped run only reports these new offers.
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
            traced: false,
            unneeded: Vec::new(),
        };
        let added = result.additions();
        for map in ["operations", "schemas", "bindings"] {
            for (key, v) in entries(added.value().value().view(), map) {
                s.values.push((format!("{map}/{key}"), v.to_owned()));
            }
        }
        let selected = added_names(m);
        let apply = many(m, "apply");
        // With no additions to plan and no named request to check, no
        // dependency of an addition needs tracing through the document.
        if s.values.is_empty() && selected.is_empty() && apply.is_empty() {
            return Ok(s);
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
        let take_all = selected.is_empty()
            && (many(m, "keep").is_empty() || apply.contains(&""))
            && !flag(m, "prune")
            && apply.iter().all(|entry| entry.is_empty());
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
            let named = selected.contains(&b.as_str());
            if named {
                found.insert(b);
            }
            if take_all || (!after && named) {
                roots.push(id);
            }
        }
        if let Some(key) = selected.iter().find(|k| !after && !found.contains(**k)) {
            if let Some(error) = prefixed_add(m, full, &report, key, &found) {
                return Err(error);
            }
            let rows: Vec<_> = report
                .added()
                .map(|a| (word(a.binding()), word(a.operation())))
                .collect();
            let offered: Vec<_> = rows.iter().map(|(b, _)| b.as_str()).collect();
            let there = crate::names::There {
                holder: "the pull",
                noun: ("added binding", "added bindings"),
                names: &offered,
                list: Some(offers(m)),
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
            let mut error = unnamed(crate::names::unknown_part(
                &format!("no added binding named {}", json::quoted(key)),
                typed,
                "bindings",
                &parts,
                &there,
            ));
            for hint in held_back(&report, full, &offered, m) {
                error = error.hint(hint);
            }
            if error.hints.is_empty() && offered.is_empty() {
                error = error.hint(format!(
                    "run {} to inspect the pull before selecting an entry",
                    offers(m)
                ));
            }
            return Err(error);
        }
        // An addition comes with what it needs, and only that: a schema the
        // pull offers only for a proposal comes with the proposal (for_proposal).
        // A check traces it too, so its report names what a pull would add.
        let traced = match references(full) {
            Ok(traced) => traced.located,
            // Too large to trace: every addition, as a pull without names applies.
            Err(_) if take_all && !after => {
                s.chosen.extend(s.values.iter().map(|(k, _)| k.clone()));
                return Ok(s);
            }
            // A prune alone and a scoped second report need no additions.
            Err(_) if roots.is_empty() && (after || many(m, "apply").is_empty()) => return Ok(s),
            Err(e) => return Err(e),
        };
        for (at, to) in traced {
            if let (Some(from), Some(target)) = (part(&at), part(&to)) {
                s.edges.entry(from).or_default().push(target);
            }
        }
        s.traced = true;
        s.include(roots);
        Ok(s)
    }
    fn include(&mut self, roots: Vec<String>) {
        let mut chosen = std::mem::take(&mut self.chosen);
        self.reach(&mut chosen, roots);
        self.chosen = chosen;
    }
    /// Add to `reached` each of `roots` and what it needs in turn.
    fn reach(&self, reached: &mut BTreeSet<String>, roots: Vec<String>) {
        let mut queue = roots;
        while let Some(id) = queue.pop() {
            if reached.insert(id.clone())
                && let Some(needs) = self.edges.get(&id)
            {
                queue.extend(needs.iter().cloned());
            }
        }
    }
    /// Find the additions that no binding `report` adds needs, whichever
    /// --add names, and none of `proposals`, the pull's own, whichever are
    /// applied. Where the references cannot be traced, none is claimed.
    pub fn find_unneeded(
        &mut self,
        report: &PullReport,
        full: &Document,
        proposals: &[ProposalEdit],
    ) {
        if !self.traced {
            return;
        }
        let mut reached = BTreeSet::new();
        let added = report.added();
        let bindings = added.map(|row| format!("bindings/{}", word(row.binding())));
        self.reach(&mut reached, bindings.collect());
        let spare = |reached: &BTreeSet<String>| -> Vec<String> {
            let labels = self.values.iter().map(|(label, _)| label);
            labels.filter(|l| !reached.contains(*l)).cloned().collect()
        };
        if spare(&reached).is_empty() {
            return;
        }
        let mut roots: Vec<_> = proposals.iter().flat_map(|p| p.uses.clone()).collect();
        // Proposals of two bindings may write one operation's schema, so what
        // each writes of a place is traced in turn, all other places at once.
        let mut writes: Vec<_> = proposals.iter().flat_map(|p| p.writes.clone()).collect();
        while !writes.is_empty() {
            let mut places = HashSet::new();
            let (batch, rest) = writes
                .into_iter()
                .partition(|(place, _)| places.insert(place.clone()));
            writes = rest;
            let Ok(found) = needed(full, batch) else {
                return;
            };
            roots.extend(found);
        }
        self.reach(&mut reached, roots);
        self.unneeded = spare(&reached);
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
        roots.extend(needed(full, proposal.writes.clone())?);
        self.include(roots);
        Ok(())
    }
    /// `doc` with the operations and schemas of these additions it lacks,
    /// which a schema the pull proposes may refer to.
    pub fn read_into(&self, doc: &Document) -> Document {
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
                let set =
                    |(key, v): &(&str, &JsonValue)| Edit::set_at(&label(map, key), (*v).clone());
                edits.extend(lacking.iter().map(set));
            } else if !lacking.is_empty() {
                let members: Vec<_> = lacking
                    .iter()
                    .map(|(key, v)| format!("{}:{}", json::quoted(key), v.text()))
                    .collect();
                let entries = crate::document_limits::value(format!("{{{}}}", members.join(",")));
                edits.extend(entries.map(|entries| Edit::set_at(&format!("/{map}"), entries)));
            }
        }
        doc.edit(&edits).unwrap_or_else(|_| doc.clone())
    }
    pub fn apply(&mut self, plan: &mut Plan) -> Result<()> {
        let mut changes = Vec::new();
        let mut maps = Vec::new();
        for (id, v) in &self.values {
            if !self.chosen.contains(id) || !self.staged.insert(id.clone()) {
                continue;
            }
            let (map, key) = id.split_once('/').expect("addition has a map and a key");
            let pointer = label(map, key);
            if let Some(old) = plan.doc.value().at(&pointer) {
                if old.to_owned().semantic_eq(v) != Some(true) {
                    return Err(Error::refuse(format!(
                        "two sources would add different values at {id}. Pull each source separately and resolve the competing entries"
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
/// What the schemas that `writes`, a pull's proposals, would write refer to,
/// as labels, read in `full`, the document with the pull's additions.
fn needed(full: &Document, writes: Vec<edit::Change>) -> Result<Vec<String>> {
    let schemas: Vec<_> = writes
        .iter()
        .filter(|(p, v)| {
            v.is_some() && (p.starts_with("/schemas/") || p.starts_with("/operations/"))
        })
        .map(|(p, _)| format!("{p}/"))
        .collect();
    if schemas.is_empty() {
        return Ok(vec![]);
    }
    let mut scratch = Plan::new(full);
    scratch.batch(writes)?;
    Ok(references(&scratch.doc)?
        .located
        .into_iter()
        .filter(|(site, _)| schemas.iter().any(|p| site.starts_with(p)))
        .filter_map(|(_, target)| part(&target))
        .collect())
}
/// What an --add that names no added binding is told of the operations the
/// pull left out as conflicts: a conflict holds back an operation and its
/// binding, which the pull offers, and --add can name, only in a run after
/// the conflict is settled (choice 79), by the proposal of this pull that
/// writes what it meets or, where none does, in the editor. The report names
/// the operation left out, not the binding the kind would add for it, so the
/// hint names the operations. One hint for each proposal that settles some,
/// then one for those settled otherwise.
fn held_back(
    report: &PullReport,
    full: &Document,
    offered: &[&str],
    m: &ArgMatches,
) -> Vec<String> {
    if !has_conflict(report) {
        return Vec::new();
    }
    let mut proposals = proposal::offered(report, full);
    // The refused --add writes none of the offered bindings in full. Only
    // give a named schema remedy within the source's existing bindings.
    if proposals.iter().any(|p| p.label.starts_with("schemas/")) {
        let keys = many(m, "key");
        let offered: BTreeSet<_> = offered.iter().copied().collect();
        let operations = binding_operations(full, keys[0])
            .filter(|(name, _)| !offered.contains(name))
            .map(|(_, op)| op);
        let bindings = SourceBindings::new(report, operations);
        let reach = Reach::of(full).ok();
        proposals.retain(|p| {
            !p.label.starts_with("schemas/")
                || reach
                    .as_ref()
                    .is_some_and(|r| bindings.reaches(&p.label, r))
        });
    }
    let mut groups: Vec<(Option<&str>, Vec<String>)> = Vec::new();
    for conflict in report.omitted().into_iter().flatten() {
        let Some(key) = conflict
            .item()
            .map(word)
            .filter(|_| conflict.status() == OmittedStatus::Conflict)
            .and_then(|item| item.strip_prefix("operations/").map(str::to_owned))
        else {
            continue;
        };
        let settles = proposals
            .iter()
            .find(|p| resolves(&conflict, p))
            .map(|p| p.label.as_str());
        let key = text::visible(&key).into_owned();
        match groups.iter_mut().find(|(entry, _)| *entry == settles) {
            Some((_, held)) if held.contains(&key) => {}
            Some((_, held)) => held.push(key),
            None => groups.push((settles, vec![key])),
        }
    }
    groups.sort_by_key(|(entry, _)| entry.is_none());
    groups
        .into_iter()
        .map(|(entry, held)| {
            let (subject, it, its) = if held.len() == 1 {
                ("a conflict holds", "it", "its binding")
            } else {
                ("conflicts hold", "them", "their bindings")
            };
            let held = report::few(&held);
            match entry {
                Some(entry) => format!(
                    "{subject} back {held} until --apply={entry} settles {it}; --add {its} in a second run"
                ),
                None => format!(
                    "{subject} back {held}, which {} shows how to settle; --add {its} in a second run",
                    offers(m)
                ),
            }
        })
        .collect()
}
/// A prefix names additions. Identify the old binding only when the source
/// still reports it and its operation accounts for the generated name.
fn prefixed_add(
    m: &ArgMatches,
    full: &Document,
    report: &PullReport,
    key: &str,
    found: &BTreeSet<String>,
) -> Option<Error> {
    let keys = many(m, "key");
    let [source] = keys.as_slice() else {
        return None;
    };
    let prefix = arg(m, "prefix")
        .map(Cow::Borrowed)
        .or_else(|| report::stored_prefix(full, source))?;
    let prefix: &str = &prefix;
    let existing: BTreeSet<_> = report
        .existing()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let (map, key) = proposal::target(&e);
            (map == "bindings").then_some(key)
        })
        .collect();
    let held: BTreeSet<_> = binding_operations(full, source)
        .filter(|(binding, operation)| {
            existing.contains(*binding) && *binding == format!("{operation}.{source}")
        })
        .map(|(binding, _)| binding)
        .collect();
    if !held.contains(key.strip_prefix(prefix)?) {
        return None;
    }
    let mut old = Vec::new();
    let mut new = Vec::new();
    let mut options = String::new();
    if arg(m, "prefix").is_some() {
        options.push_str(&format!(" --prefix {}", text::shell(prefix)));
    }
    for typed in many(m, "add") {
        options.push_str(&format!(" --add {}", text::shell(typed)));
        let name = typed.strip_prefix("bindings/").unwrap_or(typed);
        if !found.contains(name)
            && let Some(prior) = name.strip_prefix(prefix).filter(|s| held.contains(s))
        {
            let label = format!("bindings/{prior}");
            if !old.contains(&label) {
                old.push(label);
                new.push(format!("bindings/{name}"));
            }
        }
    }
    for option in ["apply", "keep"] {
        for name in many(m, option) {
            options.push_str(&format!(" --{option}"));
            if !name.is_empty() {
                options.push('=');
                options.push_str(&text::shell(name));
            }
        }
    }
    for option in ["prune", "check", "dry-run", "yes", "quiet"] {
        if flag(m, option) {
            options.push_str(&format!(" --{option}"));
        }
    }
    if let Some(context) = arg(m, "context") {
        options.push_str(&format!(" --context {}", text::shell(context)));
    }
    if m.value_source("format") == Some(clap::parser::ValueSource::CommandLine) {
        options.push_str(&format!(" -F {}", one(m, "format")));
    }
    let keys = if old.len() == 1 {
        "its unprefixed key"
    } else {
        "their unprefixed keys"
    };
    let old = edit::series(&old);
    let new = edit::series(&new);
    let command = SourceCommands::new(one(m, "obi"), source).pull(&options);
    Some(
        unnamed(format!("source {source} already holds {old} under {keys}")).hint(format!(
            "to add {new}, remove {old} in your editor and run {command}"
        )),
    )
}

/// The added bindings --add names, by key or by the label the report shows
/// (`bindings/<key>`). The explicit form protects keys starting with `bindings/`.
pub(super) fn added_names(m: &ArgMatches) -> Vec<&str> {
    many(m, "add")
        .into_iter()
        .map(|k| k.strip_prefix("bindings/").unwrap_or(k))
        .collect()
}
/// The label of the entry a JSON Pointer lies in, `<map>/<key>`, with the
/// key unescaped as the additions, the report and --add spell it. The map
/// stays a raw token, which holds no `/`, so no two entries share a label.
fn part(pointer: &str) -> Option<String> {
    let mut parts = pointer.strip_prefix('/')?.split('/');
    let map = parts.next()?;
    Some(format!("{map}/{}", proposal::decode(parts.next()?)))
}
#[derive(Default)]
pub(super) struct References {
    pub located: Vec<(String, String)>,
    pub unresolved: bool,
}

pub(super) fn references(doc: &Document) -> Result<References> {
    let references = match doc.references_with_limits(crate::document_limits::references()) {
        ReferenceReport::Complete { references } => references,
        ReferenceReport::Incomplete { limitation, .. } => {
            let mut error = Error::refuse(
                crate::schema::reference_limit(
                    &limitation,
                    "ob cannot follow every schema reference the pull needs, and nothing was written",
                )
                .unwrap_or_else(|| {
                    "could not determine all schema references needed by the selection".to_owned()
                }),
            );
            if limitation.code == "schema-nodes" {
                error = error.hint(
                    "reduce the number of schemas and subschemas in the document, then run the pull again",
                );
            }
            return Err(error);
        }
    };
    let mut report = References::default();
    for r in references {
        let ReferenceResolution::Located { target, .. } = r.resolution else {
            report.unresolved = true;
            continue;
        };
        if let (Some(site), Some(to)) = (r.location.pointer.as_str(), target.pointer.as_str()) {
            report.located.push((site.into(), to.into()));
        }
    }
    Ok(report)
}

#[cfg(test)]
#[test]
fn competing_additions_name_the_path_and_separate_pulls() {
    let doc = Document::parse(r#"{"schemas":{"S":true}}"#).unwrap();
    let id = String::from("schemas/S");
    let mut additions = Additions {
        values: vec![(id.clone(), JsonValue::parse("false").unwrap())],
        edges: HashMap::new(),
        chosen: BTreeSet::from([id]),
        staged: BTreeSet::new(),
        written: BTreeSet::new(),
        traced: false,
        unneeded: vec![],
    };
    let error = additions.apply(&mut Plan::new(&doc)).unwrap_err();
    assert!(
        error
            .message
            .contains("two sources would add different values at schemas/S")
    );
    assert!(error.message.contains("Pull each source separately"));
}
