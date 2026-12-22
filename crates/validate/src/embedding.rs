use openbindings::{
    ExternalSchemas, JsonRef, NeverCancelled, Pointer, ResolutionFailureKind, Schema,
};
use std::collections::BTreeSet;

/// Walk one physical operation slot. The SDK distinguishes schema sites
/// from opaque data and resolves references in the slot's own environment.
/// Invocation can stop at the first unavailable resource. Validation can
/// collect all of them under a shared budget without fetching anything.
pub(crate) fn inspect_embedding<E>(
    schema: &Schema,
    remaining: &mut usize,
    refused: impl Fn() -> E,
    mut missing: impl FnMut(&Pointer, &str, &str, JsonRef<'_>) -> Result<(), E>,
) -> Result<(), E> {
    let limits = crate::document_limits::preparation();
    let env = schema
        .environment(&ExternalSchemas::default(), &limits, &NeverCancelled)
        .map_err(|_| refused())?;
    let first = env.root();
    let mut seen = BTreeSet::from([first.value().location().byte_offset]);
    let mut pending = vec![first];
    while let Some(root) = pending.pop() {
        let value = root.value();
        *remaining = remaining
            .checked_sub(value.bytes().len())
            .ok_or_else(&refused)?;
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
                let at = v.location().pointer.ok_or_else(&refused)?;
                *remaining = remaining
                    .checked_sub(at.as_str().ok_or_else(&refused)?.len())
                    .ok_or_else(&refused)?;
                let node = if &at == root.pointer() {
                    root.clone()
                } else {
                    let relative = at
                        .as_str()
                        .and_then(|p| p.strip_prefix(root.pointer().as_str()?))
                        .ok_or_else(&refused)?;
                    match root.subschema_at(&relative.parse().map_err(|_| refused())?) {
                        Ok(node) => node,
                        Err(e) if matches!(e.kind, ResolutionFailureKind::NotSchemaLocation) => {
                            continue;
                        }
                        Err(_) => return Err(refused()),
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
                            missing(&at, &uri, &reference, member.value)?;
                        }
                        _ => return Err(refused()),
                    },
                }
            }
        }
    }
    Ok(())
}
