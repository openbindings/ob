//! Use the SDK's schema inventory for reachability. A "$ref" in data,
//! examples, or an instance-valued schema keyword never becomes an edge.
use super::*;
use openbindings::{Reference, ReferenceReport, ReferenceResolution};
use openbindings_schema_comparison::{ComparisonContext, identical};

struct Inventory(BTreeMap<String, Reference>);
impl Inventory {
    /// The inventory of `doc`, which the merge calls `name`. A limit does not
    /// say which of the documents reached it, so its refusal names the one.
    fn new(doc: &Document, name: &str) -> Result<Self> {
        match doc.references_with_limits(crate::document_limits::references()) {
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
                        "cannot establish which schemas the merge reaches in {}: {} ({})\nhint: correct the reference and retry the merge",
                        text::visible(name), limitation.message, limitation.code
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
    /// The entries the roots reach, each by its [unit], with the spelling of
    /// a reference that reaches it. A reference into a named schema brings
    /// the whole map entry; a reference into another operation follows only
    /// its targeted subtree.
    fn reached(
        &self,
        roots: impl IntoIterator<Item = String>,
        whole_entries: bool,
    ) -> BTreeMap<String, String> {
        let mut reached = BTreeMap::new();
        self.walk(roots, whole_entries, |_, reference, target| {
            if let Some(target) = target {
                reached
                    .entry(unit(target))
                    .or_insert_with(|| reference.spelling.clone().unwrap_or_else(|| target.into()));
            }
        });
        reached
    }
    /// Visit references in the roots and the local targets they reach.
    fn walk(
        &self,
        roots: impl IntoIterator<Item = String>,
        whole_entries: bool,
        mut visit: impl FnMut(&str, &Reference, Option<&str>),
    ) {
        let mut todo: Vec<_> = roots.into_iter().collect();
        let mut visited = BTreeSet::new();
        while let Some(pos) = todo.pop() {
            if !visited.insert(pos.clone()) {
                continue;
            }
            for (site, reference) in self.below(&pos) {
                let target = local_target(reference).map(ToString::to_string);
                visit(site, reference, target.as_deref());
                let Some(target) = target else {
                    continue;
                };
                match part(&target) {
                    Some(("schemas", key)) if whole_entries => todo.push(entry("schemas", &key)),
                    _ => todo.push(target),
                }
            }
        }
    }
}
fn local_target(reference: &Reference) -> Option<&openbindings::Pointer> {
    match &reference.resolution {
        ReferenceResolution::Located { target, .. } if target.retrieval_uri.is_none() => {
            Some(&target.pointer)
        }
        _ => None,
    }
}
/// The way past a named schema the two documents hold differently: a rename
/// in the editor (choice 62), as the draft's merge page gives it.
pub(super) const RENAME: &str =
    "rename one of the two schemas in your editor, with the references to it, to make room";
/// The same, where --theirs would replace it behind other operations.
const RENAME_FIRST: &str =
    "rename one side's schema first in your editor, with the references to it";

fn part(pointer: &str) -> Option<(&str, String)> {
    let mut segments = pointer.strip_prefix('/')?.split('/');
    Some((
        segments.next()?,
        segments.next()?.replace("~1", "/").replace("~0", "~"),
    ))
}
/// What a replacement changes as one, of the entry `target` lies in: a named
/// schema, or an operation's input or output, the schemas an operation holds
/// (a reference targets a schema, OBI-12). A reference into either reaches
/// all of it, as one into a named schema reaches the whole entry.
fn unit(target: &str) -> String {
    let Some((map, key)) = part(target) else {
        return target.to_owned();
    };
    let whole = entry(map, &key);
    match target
        .strip_prefix(&whole)
        .and_then(|rest| rest.split('/').nth(1))
    {
        Some(slot) if map == "operations" => format!("{whole}/{slot}"),
        _ => whole,
    }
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
                                    text::visible(&text::without_userinfo(&spelling)),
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
                        text::visible(&text::without_userinfo(&spelling))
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
/// replacing the entry would change. Each is keyed by the [unit] reached, so
/// an operation's by its input or output.
fn reaching(merge: &Merge<'_>, entries: BTreeSet<String>) -> Result<BTreeMap<String, Vec<String>>> {
    let mut reach = BTreeMap::<String, Vec<String>>::new();
    if entries.is_empty() {
        return Ok(reach);
    }
    let inventory = Inventory::new(merge.ours.doc.document(), &merge.ours.name)?;
    let mut operations = merge.ours.doc.operations();
    operations.sort_by_key(|op| op.value().location().byte_offset);
    let replaced = |path: &String| {
        entries.contains(path)
            || part(path).is_some_and(|(map, key)| entries.contains(&entry(map, &key)))
    };
    for op in operations {
        for path in inventory
            .reached([entry("operations", op.key())], false)
            .into_keys()
            .filter(replaced)
        {
            reach.entry(path).or_default().push(op.key().into());
        }
    }
    Ok(reach)
}
/// Those of the operations of `reach` that reach any of `units` from outside
/// the merge, which a replacement would change behind it, in <obi>'s order.
fn outside(merge: &Merge<'_>, e: &Edits, units: &[String]) -> Vec<String> {
    let reaching: BTreeSet<&String> = units
        .iter()
        .filter_map(|unit| e.reach.get(unit))
        .flatten()
        .filter(|op| !e.selected.contains(*op))
        .collect();
    let mut operations = merge.ours.doc.operations();
    operations.sort_by_key(|op| op.value().location().byte_offset);
    operations
        .iter()
        .map(|op| op.key().to_owned())
        .filter(|key| reaching.contains(key))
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
        let names =
            std::iter::once(Cow::Borrowed(op.key())).chain(op.aliases().into_iter().flatten());
        let matched: BTreeSet<String> = names
            .filter_map(|name| merge.ours.doc.operation_identified_by(&name))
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
/// Refuse what --theirs would replace behind operations outside the merge:
/// a named schema they reach, or the input or output of an operation it
/// replaces, which they reach by pointer or through an `$id` declared there
/// (panel g16, Astra 1). Identity decides, as for the replacement itself.
fn protect(merge: &Merge<'_>, e: &mut Edits, replaced: &BTreeSet<String>) {
    for key in replaced {
        let ops = outside(merge, e, &[entry("schemas", key)]);
        if ops.is_empty() {
            continue;
        }
        let conflict = merge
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
            .hint(Hint::Outside(RENAME_FIRST.into()));
        e.conflict(used_outside(merge, conflict, ops));
    }
    let replaced_operations: Vec<(String, String)> = e
        .copied
        .iter()
        .filter(|(_, key)| e.replaced.contains(&entry("operations", key)))
        .map(|(incoming, key)| (incoming.clone(), key.clone()))
        .collect();
    for (incoming, key) in replaced_operations {
        let (Some(old), Some(new)) = (
            merge.ours.doc.operation(&key),
            merge.from.doc.operation(&incoming),
        ) else {
            continue;
        };
        let path = entry("operations", &key);
        let mut slots = Vec::new();
        let mut units = Vec::new();
        for slot in ["input", "output"] {
            let unit = format!("{path}/{slot}");
            let reached = [unit.clone(), path.clone()];
            if outside(merge, e, &reached).is_empty()
                || !changes(merge, old.value().get(slot), new.value().get(slot))
            {
                continue;
            }
            slots.push(slot);
            units.extend(reached);
        }
        let ops = outside(merge, e, &units);
        if ops.is_empty() {
            continue;
        }
        let (named, them) = if slots.len() == 1 {
            ("a named schema", "it")
        } else {
            ("named schemas", "them")
        };
        let key_text = text::visible(&key);
        let slots = slots.join(" and ");
        // Keyed as a conflict over the two operations is: by <from>'s key.
        let mut conflict = Conflict::new(
            "operations",
            &incoming,
            Reason::UsedOutside,
            format!(
                "replacing {key_text}'s {slots} in {} would change operations outside the merge: {}",
                text::visible(&merge.ours.name),
                text::visible(&ops.join(", "))
            ),
        )
        .at(merge.from, [incoming.as_str()])
        .at(merge.ours, [key.as_str()])
        .hint(Hint::Outside(format!(
            "make {key_text}'s {slots} {named} first in your editor, with the references to {them}"
        )));
        if let Some((issues, not_compared)) = e.compared.get(&key) {
            conflict.issues.clone_from(issues);
            conflict.not_compared.clone_from(not_compared);
        }
        e.conflict(used_outside(merge, conflict, ops));
    }
}
/// `conflict`, over an entry that `ops`, operations of <obi> outside the
/// merge, reach, with their places too, since its sentence names them.
fn used_outside(merge: &Merge<'_>, mut conflict: Conflict, ops: Vec<String>) -> Conflict {
    let places = ops
        .iter()
        .filter_map(|op| Location::new(merge.ours, &entry("operations", op)));
    conflict.places.extend(places);
    conflict.outside = ops;
    conflict
}
/// Whether an operation's slot as <from> states it, which --theirs takes,
/// is not the one <obi> states: one only one states, or two not identical.
fn changes(merge: &Merge<'_>, ours: Option<JsonRef<'_>>, theirs: Option<JsonRef<'_>>) -> bool {
    match (ours, theirs) {
        (None, None) => false,
        (Some(ours), Some(theirs)) => {
            // Raw equality first: a named schema the slot references is a
            // unit of its own, which its replacement protects.
            ours.to_owned().semantic_eq(&theirs.to_owned()) != Some(true)
                && profile::identity(merge.from, theirs, merge.ours, ours) != Ok(true)
        }
        _ => true,
    }
}
/// Check both documents' references against the complete candidate, before
/// the same result can be previewed or written.
pub(super) fn check(merge: &Merge<'_>, e: &Edits, doc: &Document) -> Result<Vec<Conflict>> {
    let result = Inventory::new(doc, "the merged document")?;
    let captures = captures(merge, e, &result)?;
    if !captures.is_empty() {
        return Ok(captures);
    }
    Ok(rebound(merge, e, doc, &result)?.into_iter().collect())
}

#[derive(Default)]
struct Capture<'a> {
    sites: BTreeSet<&'a str>,
    operations: Vec<String>,
}

/// An incoming identifier can change a reference without replacing any of
/// the schemas an outside operation used before the merge. Find those
/// changed sites first, then follow the original graph from outside operations.
fn captures(merge: &Merge<'_>, e: &Edits, result: &Inventory) -> Result<Vec<Conflict>> {
    let mut outside: Vec<_> = merge
        .ours
        .doc
        .operations()
        .into_iter()
        .filter(|op| !e.selected.contains(op.key()))
        .collect();
    if outside.is_empty() {
        return Ok(Vec::new());
    }
    let original = Inventory::new(merge.ours.doc.document(), &merge.ours.name)?;
    let captured: BTreeMap<_, _> = original
        .0
        .iter()
        .filter_map(|(site, reference)| {
            let ReferenceResolution::Unresolved { detail } = &reference.resolution else {
                return None;
            };
            detail.resource_uri()?;
            let after = result.0.get(site)?;
            if after.spelling != reference.spelling {
                return None;
            }
            let target = local_target(after)?.to_string();
            let (map, key) = part(&target)?;
            e.maps
                .get(map)?
                .contains_key(&key)
                .then(|| (site.as_str(), entry(map, &key)))
        })
        .collect();
    if captured.is_empty() {
        return Ok(Vec::new());
    }
    outside.sort_by_key(|op| op.value().location().byte_offset);
    let mut entries = BTreeMap::<&str, Capture>::new();
    for op in outside {
        original.walk([entry("operations", op.key())], false, |site, _, _| {
            if let Some((&site, holder)) = captured.get_key_value(site) {
                let capture = entries.entry(holder).or_default();
                capture.sites.insert(site);
                if capture
                    .operations
                    .last()
                    .is_none_or(|last| last != op.key())
                {
                    capture.operations.push(op.key().into());
                }
            }
        });
    }
    Ok(entries
        .into_iter()
        .map(|(holder, capture)| capture_conflict(merge, e, holder, capture))
        .collect())
}

fn capture_conflict(merge: &Merge<'_>, e: &Edits, holder: &str, capture: Capture<'_>) -> Conflict {
    let (map, key) = part(holder).expect("capturing entry");
    let (map, incoming) = if map == "operations" {
        let incoming = e.copied.iter().find(|(_, local)| **local == key);
        (
            "operations",
            incoming.map_or(key.as_str(), |(from, _)| from),
        )
    } else {
        ("schemas", key.as_str())
    };
    let mut conflict = Conflict::new(
        map,
        incoming,
        Reason::UsedOutside,
        format!(
            "bringing an $id under {} into {} would change operations outside the merge: {}",
            text::visible(&holder[1..]),
            text::visible(&merge.ours.name),
            text::visible(&capture.operations.join(", "))
        ),
    )
    .at(merge.from, [incoming])
    .hint(Hint::Outside(
        "change the incoming $id and the references to it in your editor".into(),
    ));
    for site in capture.sites {
        conflict.details.push(format!(
            "external reference at {} would resolve in the merged document",
            text::visible(site)
        ));
        conflict.places.extend(Location::new(merge.ours, site));
    }
    used_outside(merge, conflict, capture.operations)
}

/// The first reference of a copied entry that the result would read against
/// another schema than <from> does, as the conflict the merge is refused for.
fn rebound(
    merge: &Merge<'_>,
    e: &Edits,
    doc: &Document,
    result: &Inventory,
) -> Result<Option<Conflict>> {
    let from = Inventory::new(merge.from.doc.document(), &merge.from.name)?;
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
                        // Equal reference spellings can still reach different
                        // targets in the two documents. Check those targets too.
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
                ) if a.resource_uri().is_some() && a.reason == b.reason => {}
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
        text::visible(&text::without_userinfo(spelling)),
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

#[cfg(test)]
#[test]
fn an_uninspectable_merge_operand_names_the_document_and_repair() {
    let doc = Document::parse(r#"{"openbindings":"9.0.0","operations":{}}"#).unwrap();
    let Err(Error::Diagnostic(_, message)) = Inventory::new(&doc, "candidate.obi") else {
        panic!("expected incomplete inventory")
    };
    assert!(
        message.contains("schemas the merge reaches in candidate.obi")
            && message.contains("\nhint: correct the reference and retry the merge")
    );
}
