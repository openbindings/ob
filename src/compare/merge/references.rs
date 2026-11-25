//! Use the SDK's schema inventory for reachability. A "$ref" in data,
//! examples, or an instance-valued schema keyword never becomes an edge.
use super::*;
use openbindings::{Reference, ReferenceRefusalReason, ReferenceReport, ReferenceResolution};
use openbindings_schema_comparison::{ComparisonContext, identical};

struct Inventory(BTreeMap<String, Reference>);
impl Inventory {
    /// The inventory of `doc`, which the merge calls `name`. A limit does not
    /// say which of the documents reached it, so its refusal names the one.
    fn new(doc: &Document, name: &str) -> Result<Self> {
        match doc.references() {
            ReferenceReport::Incomplete { limitation, .. } => Err(refused(
                crate::schema::reference_limit(
                    &limitation,
                    &format!(
                        "ob cannot establish which schemas of {} the merge reaches",
                        text::visible(name)
                    ),
                )
                .unwrap_or_else(|| {
                    format!(
                        "cannot establish which schemas the merge reaches: {} ({})",
                        limitation.message, limitation.code
                    )
                }),
            )),
            ReferenceReport::Complete { references } => Ok(Self(
                references
                    .into_iter()
                    .map(|r| (r.location.pointer.to_string(), r))
                    .collect(),
            )),
        }
    }
    fn below(&self, root: &str) -> impl Iterator<Item = (&String, &Reference)> {
        let prefix = format!("{root}/");
        self.0
            .range(prefix.clone()..)
            .take_while(move |(k, _)| k.starts_with(&prefix))
    }
    /// The entries the roots reach, each by its path, with the spelling of a
    /// reference that reaches it. A reference into a named schema brings the
    /// whole map entry; a reference into another operation follows only its
    /// targeted subtree.
    fn reached(
        &self,
        roots: impl IntoIterator<Item = String>,
        whole_entries: bool,
    ) -> BTreeMap<String, String> {
        let mut todo: Vec<_> = roots.into_iter().collect();
        let mut visited = BTreeSet::new();
        let mut reached = BTreeMap::new();
        while let Some(pos) = todo.pop() {
            if !visited.insert(pos.clone()) {
                continue;
            }
            for (_, reference) in self.below(&pos) {
                let ReferenceResolution::Located { target, .. } = &reference.resolution else {
                    continue;
                };
                let target = target.pointer.to_string();
                let Some((map, key)) = part(&target) else {
                    todo.push(target);
                    continue;
                };
                let whole = entry(map, &key);
                todo.push(if whole_entries && map == "schemas" {
                    whole.clone()
                } else {
                    target.clone()
                });
                reached
                    .entry(whole)
                    .or_insert_with(|| reference.spelling.clone().unwrap_or(target));
            }
        }
        reached
    }
}
/// The way past a named schema the two documents hold differently: a rename
/// in the editor (choice 62), as the draft's merge page gives it.
pub(super) const RENAME: &str =
    "rename one of the two schemas in your editor, with the references to it, to make room";
/// The same, where --theirs would replace it behind other operations.
pub(super) const RENAME_FIRST: &str =
    "rename one side's schema first in your editor, with the references to it";

fn part(pointer: &str) -> Option<(&str, String)> {
    let mut segments = pointer.strip_prefix('/')?.split('/');
    Some((
        segments.next()?,
        segments.next()?.replace("~1", "/").replace("~0", "~"),
    ))
}
pub(super) fn plan(merge: &Merge<'_>, e: &mut Edits) -> Result<()> {
    let source = Inventory::new(merge.from.doc.document(), &merge.from.name)?;
    let needed = source.reached(e.copied.keys().map(|k| entry("operations", k)), true);
    let mut replacements = BTreeSet::new();
    for (path, spelling) in needed {
        let Some(("schemas", key)) = part(&path) else {
            continue;
        };
        let incoming = merge
            .from
            .doc
            .schema(&key)
            .expect("SDK named-schema reference")
            .json();
        let old = merge.ours.doc.schema(&key).map(|s| s.json());
        if let Some(old) = &old {
            if old.semantic_eq(&incoming) == Some(true) {
                continue;
            }
            let identity = profile::identity(merge.from, incoming.view(), merge.ours, old.view());
            if identity == Ok(true) {
                continue;
            }
            let cause = identity.err().map(|e| format!(": {e}")).unwrap_or_default();
            match merge.choice {
                Choice::Theirs => {
                    replacements.insert(key.clone());
                }
                Choice::Ours => {
                    e.conflict(
                        merge
                            .both(Conflict::new(
                                "schemas",
                                &key,
                                Reason::Rebinds,
                                format!(
                                    "cannot keep an identical target for {} in {}: its schema {} differs from {}'s{cause}",
                                    text::visible(&spelling),
                                    text::visible(&merge.ours.name),
                                    text::visible(&key),
                                    text::visible(&merge.from.name)
                                ),
                            ))
                            .hint(Hint::Fixed(RENAME.into())),
                    );
                    continue;
                }
                Choice::Neither => {
                    let sentence = format!(
                        "schema {} of {} conflicts with {}'s, which {} reaches{cause}",
                        text::visible(&key),
                        text::visible(&merge.ours.name),
                        text::visible(&merge.from.name),
                        text::visible(&spelling)
                    );
                    let conflict = Conflict::new("schemas", &key, Reason::Differs, sentence);
                    e.conflict(merge.both(conflict).hint(Hint::Schema));
                    continue;
                }
            }
        }
        e.set("schemas", &key, incoming, old.as_ref().map(JsonValue::view));
    }
    e.reach = reaching(merge, e.replaced.iter().cloned().collect())?;
    protect(merge, e, &replacements);
    Ok(())
}
/// The operations of <obi> that reach each of `entries`, schemas or
/// operations of <obi> by path, in <obi>'s order: those whose contracts
/// replacing the entry would change.
fn reaching(merge: &Merge<'_>, entries: BTreeSet<String>) -> Result<BTreeMap<String, Vec<String>>> {
    let mut reach = BTreeMap::<String, Vec<String>>::new();
    if entries.is_empty() {
        return Ok(reach);
    }
    let inventory = Inventory::new(merge.ours.doc.document(), &merge.ours.name)?;
    let mut operations = merge.ours.doc.operations();
    operations.sort_by_key(|op| op.value().location().byte_offset);
    for op in operations {
        for path in inventory
            .reached([entry("operations", op.key())], false)
            .into_keys()
            .filter(|path| entries.contains(path))
        {
            reach.entry(path).or_default().push(op.key().into());
        }
    }
    Ok(reach)
}
/// Those of the operations of `reach` that schema `key` has outside the
/// merge, which a replacement would change behind it.
fn outside(e: &Edits, reach: &BTreeMap<String, Vec<String>>, key: &str) -> Vec<String> {
    let ops = reach.get(&entry("schemas", key));
    ops.into_iter()
        .flatten()
        .filter(|op| !e.selected.contains(*op))
        .cloned()
        .collect()
}
/// The operations of <from> to name with `--operation` to bring all of `ops`,
/// operations of <obi>, into the merge; none where <from> lacks one, or its
/// operation's names identify another operation of <obi> too, since then
/// naming them settles nothing.
pub(super) fn also_named(merge: &Merge<'_>, ops: &[&String]) -> Vec<String> {
    // By the operation of <obi> each alone identifies, as the merge matches.
    let mut incoming = BTreeMap::new();
    for op in merge.from.doc.operations() {
        let names = std::iter::once(op.key()).chain(op.aliases().into_iter().flatten());
        let matched: BTreeSet<String> = names
            .filter_map(|name| merge.ours.doc.resolve_operation(name))
            .map(|matched| matched.key().to_owned())
            .collect();
        if matched.len() == 1 {
            incoming.extend(matched.into_iter().map(|key| (key, op.key().to_owned())));
        }
    }
    let mut named = Vec::new();
    for op in ops {
        match incoming.get(*op) {
            None => return Vec::new(),
            Some(key) if named.contains(key) => {}
            Some(key) => named.push(key.clone()),
        }
    }
    named
}
fn protect(merge: &Merge<'_>, e: &mut Edits, replaced: &BTreeSet<String>) {
    for key in replaced {
        let ops = outside(e, &e.reach, key);
        if ops.is_empty() {
            continue;
        }
        let mut conflict = merge
            .both(Conflict::new(
                "schemas",
                key,
                Reason::UsedOutside,
                format!(
                    "replacing schema {} of {} would change operations outside the merge: {}",
                    text::visible(key),
                    text::visible(&merge.ours.name),
                    text::visible(&ops.join(", "))
                ),
            ))
            .hint(Hint::Outside);
        // The operations the sentence names, too.
        let outside = ops
            .iter()
            .filter_map(|op| Location::new(merge.ours, &entry("operations", op)));
        conflict.places.extend(outside);
        conflict.outside = ops;
        e.conflict(conflict);
    }
}
/// The first reference of a copied entry that the result would read against
/// another schema than <from> does, as the conflict the merge is refused for.
pub(super) fn rebound(merge: &Merge<'_>, e: &Edits, doc: &Document) -> Result<Option<Conflict>> {
    let from = Inventory::new(merge.from.doc.document(), &merge.from.name)?;
    let result = Inventory::new(doc, "the merged document")?;
    let before = merge.from.context.document();
    let after = ComparisonContext::new(doc.value().clone());
    let mut todo: Vec<_> = e
        .copied
        .iter()
        .map(|(k, v)| (entry("operations", k), entry("operations", v)))
        .collect();
    if let Some(schemas) = e.maps.get("schemas") {
        todo.extend(schemas.keys().map(|k| {
            let p = entry("schemas", k);
            (p.clone(), p)
        }));
    }
    let mut visited = BTreeSet::new();
    while let Some((src, dst)) = todo.pop() {
        if !visited.insert((src.clone(), dst.clone())) {
            continue;
        }
        for (site, reference) in from.below(&src) {
            let new_site = format!("{dst}{}", &site[src.len()..]);
            let found = result.0.get(&new_site);
            match (&reference.resolution, found.map(|r| &r.resolution)) {
                (
                    ReferenceResolution::Located {
                        target: a,
                        dynamic_lookup: da,
                    },
                    Some(ReferenceResolution::Located {
                        target: b,
                        dynamic_lookup: db,
                    }),
                ) if da == db => {
                    let (Some(left), Some(right)) = (
                        before.at_pointer(&a.pointer),
                        doc.value().at_pointer(&b.pointer),
                    ) else {
                        return Ok(Some(differing(merge, e, reference, &src)));
                    };
                    if left.to_owned().semantic_eq(&right.to_owned()) == Some(true) {
                        // Following exact subtrees also handles cycles, for
                        // which normalized schema identity gives no verdict.
                        todo.push((a.pointer.to_string(), b.pointer.to_string()));
                    } else {
                        let l = merge.from.context.schema(left.to_owned());
                        let r = after.schema(right.to_owned());
                        if identical(Some(&l), Some(&r), &limits()) != Ok(true) {
                            return Ok(Some(differing(merge, e, reference, &src)));
                        }
                    }
                }
                (
                    ReferenceResolution::Unresolved { detail: a },
                    Some(ReferenceResolution::Unresolved { detail: b }),
                ) if a.reason == ReferenceRefusalReason::ResourceUnavailable
                    && a.reason == b.reason
                    && a.resource_uri.is_some()
                    && a.resource_uri == b.resource_uri => {}
                _ => return Ok(Some(differing(merge, e, reference, &src))),
            }
        }
    }
    Ok(None)
}
/// The conflict over `r`, a reference in `holder`, an entry of <from> the
/// merge copies or a schema it reaches: over the entry the reference's target
/// lies in, or where <from> holds no target, over the entry that holds it.
fn differing(merge: &Merge<'_>, e: &Edits, r: &Reference, holder: &str) -> Conflict {
    let spelling = r.spelling.as_deref().unwrap_or("(reference)");
    let target = match &r.resolution {
        ReferenceResolution::Located { target, .. } => target.pointer.as_str(),
        _ => None,
    };
    let hint = match target.and_then(part) {
        Some(("operations", op)) if !e.copied.contains_key(&op) && !e.selected.contains(&op) => {
            format!("name its operation with --operation {}", text::shell(&op))
        }
        Some(("schemas", _)) => RENAME.into(),
        _ => "keep an identical schema at the reference's target in the merged document".into(),
    };
    let sentence = format!(
        "cannot keep an identical target for reference {} at {}",
        text::visible(spelling),
        text::at(&r.location.pointer)
    );
    let (map, key) = target
        .and_then(part)
        .or_else(|| part(holder))
        .unwrap_or_default();
    let map = if map == "operations" {
        "operations"
    } else {
        "schemas"
    };
    let mut conflict = Conflict::new(map, &key, Reason::Rebinds, sentence).hint(Hint::Fixed(hint));
    conflict
        .places
        .extend(Location::new(merge.from, &r.location.pointer.to_string()));
    merge.both(conflict)
}
