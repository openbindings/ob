use openbindings::{ExternalSchemas, JsonRef, NeverCancelled, ResolutionFailureKind, Schema};
use std::collections::BTreeSet;

/// Walk one physical operation slot. The SDK distinguishes schema sites
/// from opaque data and resolves references in the slot's own environment.
/// Each reference to an unavailable resource is given to `missing`, with
/// nothing fetched. None when the walk did not finish: the budget ran out,
/// `missing` gave None, or a reference could not be resolved.
pub(crate) fn inspect_embedding(
    schema: &Schema,
    remaining: &mut usize,
    mut missing: impl FnMut(&str, &str, JsonRef<'_>) -> Option<()>,
) -> Option<()> {
    let limits = crate::document_limits::preparation();
    let env = schema
        .environment(&ExternalSchemas::default(), &limits, &NeverCancelled)
        .ok()?;
    let first = env.root();
    let mut seen = BTreeSet::from([first.value().location().byte_offset]);
    let mut pending = vec![first];
    while let Some(root) = pending.pop() {
        let value = root.value();
        *remaining = remaining.checked_sub(value.bytes().len())?;
        let mut scan = vec![value.view()];
        while let Some(v) = scan.pop() {
            if let Some(items) = v.elements() {
                scan.extend(items);
            }
            let Some(members) = v.members() else { continue };
            for member in members {
                scan.push(member.value);
                if !matches!(
                    member.name.as_str().as_deref(),
                    Some("$ref" | "$dynamicRef")
                ) {
                    continue;
                }
                let Some(reference) = member.value.as_str() else {
                    continue;
                };
                let at = v.location().pointer?;
                *remaining = remaining.checked_sub(at.as_str()?.len())?;
                let node = if &at == root.pointer() {
                    root.clone()
                } else {
                    let relative = at.as_str()?.strip_prefix(root.pointer().as_str()?)?;
                    match root.subschema_at(&relative.parse().ok()?) {
                        Ok(node) => node,
                        Err(e) if matches!(e.kind, ResolutionFailureKind::NotSchemaLocation) => {
                            continue;
                        }
                        Err(_) => return None,
                    }
                };
                match env.resolve(&node, &reference) {
                    Ok(target) => {
                        // Built-ins are complete. Queue each physical target only
                        // once, even for recursive or heavily shared schemas.
                        if target.schema.origin().retrieval_uri.is_none()
                            && seen.insert(target.schema.value().location().byte_offset)
                        {
                            pending.push(target.schema);
                        }
                    }
                    Err(e) => match e.kind {
                        ResolutionFailureKind::ResourceUnavailable { uri } => {
                            missing(&uri, &reference, member.value)?;
                        }
                        _ => return None,
                    },
                }
            }
        }
    }
    Some(())
}
