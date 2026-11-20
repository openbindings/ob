//! Use the SDK's schema inventory for reachability. A "$ref" in data,
//! examples, or an instance-valued schema keyword never becomes an edge.
use super::*;
use openbindings::{Reference, ReferenceRefusalReason, ReferenceReport, ReferenceResolution};
use openbindings_schema_comparison::{ComparisonContext, ComparisonLimits, identical};

struct Inventory(BTreeMap<String, Reference>);
impl Inventory {
    fn new(doc: &Document) -> Result<Self> {
        match doc.references() {
            ReferenceReport::Incomplete { limitation, .. } => Err(refused(format!(
                "cannot establish which schemas the merge reaches: {} ({})",
                limitation.message, limitation.code
            ))),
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
    /// A reference into a named schema brings the whole map entry; a
    /// reference into another operation follows only its targeted subtree.
    fn reached(
        &self,
        roots: impl IntoIterator<Item = String>,
        whole_entries: bool,
    ) -> BTreeMap<String, String> {
        let mut todo: Vec<_> = roots.into_iter().collect();
        let mut visited = BTreeSet::new();
        let mut schemas = BTreeMap::new();
        while let Some(pos) = todo.pop() {
            if !visited.insert(pos.clone()) {
                continue;
            }
            for (_, reference) in self.below(&pos) {
                let ReferenceResolution::Located { target, .. } = &reference.resolution else {
                    continue;
                };
                let target = target.pointer.to_string();
                if let Some((map, key)) = part(&target)
                    && map == "schemas"
                {
                    todo.push(if whole_entries {
                        entry("schemas", &key)
                    } else {
                        target.clone()
                    });
                    schemas
                        .entry(key)
                        .or_insert_with(|| reference.spelling.clone().unwrap_or(target));
                } else {
                    todo.push(target);
                }
            }
        }
        schemas
    }
}
fn part(pointer: &str) -> Option<(&str, String)> {
    let mut segments = pointer.strip_prefix('/')?.split('/');
    Some((
        segments.next()?,
        segments.next()?.replace("~1", "/").replace("~0", "~"),
    ))
}
pub(super) fn plan(merge: &Merge<'_>, e: &mut Edits) -> Result<()> {
    let source = Inventory::new(merge.from.doc.document())?;
    let needed = source.reached(e.copied.keys().map(|k| entry("operations", k)), true);
    let mut replacements = BTreeSet::new();
    for (key, spelling) in needed {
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
                        Conflict::new(format!(
                            "cannot keep an identical target for {} in {}: its schema {} differs from {}'s{cause}",
                            text::visible(&spelling),
                            text::visible(&merge.ours.name),
                            text::visible(&key),
                            text::visible(&merge.from.name)
                        ))
                        .hint(format!(
                            "ob schema rename {} {} <new-key>",
                            validate::operand(&merge.ours.argument, "<obi>"),
                            text::shell(&key)
                        )),
                    );
                    continue;
                }
                Choice::Neither => {
                    e.conflict(
                        Conflict::new(format!(
                            "schema {} of {} conflicts with {}'s, which {} reaches{cause}",
                            text::visible(&key),
                            text::visible(&merge.ours.name),
                            text::visible(&merge.from.name),
                            text::visible(&spelling)
                        ))
                        .hint(
                            "rename one schema first with ob schema rename, or choose --theirs"
                                .into(),
                        ),
                    );
                    continue;
                }
            }
        }
        e.set("schemas", &key, incoming, old.as_ref().map(JsonValue::view));
    }
    if !replacements.is_empty() {
        protect(merge, e, &replacements)?;
    }
    Ok(())
}
fn protect(merge: &Merge<'_>, e: &mut Edits, replaced: &BTreeSet<String>) -> Result<()> {
    let inventory = Inventory::new(merge.ours.doc.document())?;
    let mut users = BTreeMap::<String, Vec<String>>::new();
    for op in merge.ours.doc.operations() {
        if e.selected.contains(op.key()) {
            continue;
        }
        for key in inventory
            .reached([entry("operations", op.key())], false)
            .keys()
            .filter(|k| replaced.contains(*k))
        {
            users.entry(key.clone()).or_default().push(op.key().into());
        }
    }
    for (key, ops) in users {
        let add: Vec<_> = ops
            .iter()
            .filter_map(|op| merge.from.doc.resolve_operation(op))
            .map(|op| format!("--operation {}", text::shell(op.key())))
            .collect();
        let also = if add.is_empty() {
            String::new()
        } else {
            format!(", or also name {}", add.join(" "))
        };
        e.conflict(
            Conflict::new(format!(
                "replacing schema {} of {} would change operations outside the merge: {}",
                text::visible(&key),
                text::visible(&merge.ours.name),
                text::visible(&ops.join(", "))
            ))
            .hint(format!(
                "rename one schema first with ob schema rename{also}"
            )),
        );
    }
    Ok(())
}
pub(super) fn verify(merge: &Merge<'_>, e: &Edits, doc: &Document) -> Result<()> {
    let from = Inventory::new(merge.from.doc.document())?;
    let result = Inventory::new(doc)?;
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
            let failure = || differing(merge, e, reference);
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
                    let left = before.at_pointer(&a.pointer).ok_or_else(failure)?;
                    let right = doc.value().at_pointer(&b.pointer).ok_or_else(failure)?;
                    if left.to_owned().semantic_eq(&right.to_owned()) == Some(true) {
                        // Following exact subtrees also handles cycles, for
                        // which normalized schema identity gives no verdict.
                        todo.push((a.pointer.to_string(), b.pointer.to_string()));
                    } else {
                        let l = merge.from.context.schema(left.to_owned());
                        let r = after.schema(right.to_owned());
                        if identical(Some(&l), Some(&r), &ComparisonLimits::default()) != Ok(true) {
                            return Err(failure());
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
                _ => return Err(failure()),
            }
        }
    }
    Ok(())
}
fn differing(merge: &Merge<'_>, e: &Edits, r: &Reference) -> Error {
    let spelling = r.spelling.as_deref().unwrap_or("(reference)");
    let target = match &r.resolution {
        ReferenceResolution::Located { target, .. } => target.pointer.as_str(),
        _ => None,
    };
    let hint = match target.and_then(part) {
        Some(("operations", op)) if !e.copied.contains_key(&op) && !e.selected.contains(&op) => {
            format!("name its operation with --operation {}", text::shell(&op))
        }
        Some(("schemas", key)) => format!(
            "rename one schema first with ob schema rename {} {} <new-key>",
            text::shell(&merge.ours.argument),
            text::shell(&key)
        ),
        _ => "keep an identical schema at the reference's target in the merged document".into(),
    };
    refused(format!(
        "cannot keep an identical target for reference {} at {}; nothing was written\nhint: {hint}",
        text::visible(spelling),
        text::at(&r.location.pointer)
    ))
}
