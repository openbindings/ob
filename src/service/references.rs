use super::*;
use openbindings::{Operation, Reference, ReferenceReport, ReferenceResolution};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// The SDK resolves each reference. Follow those edges from the two operation
/// slots only. A reference elsewhere in the document cannot block this call.
pub(super) fn check(op: &Operation, doc: &str) -> Result<()> {
    if op.input().is_none() && op.output().is_none() {
        return Ok(());
    }
    if op
        .document()
        .native_chain(openbindings::native_draft::Entry::Operation(op.key()))
        .is_some_and(|c| c.sites().len() > 1)
    {
        // The consumer's inventory cannot answer for an adopted operation.
        for schema in [op.input(), op.output()].into_iter().flatten() {
            check_embedding(&schema)?;
        }
        return Ok(());
    }
    let refs = match op
        .document()
        .document()
        .references_with_limits(crate::document_limits::references())
    {
        ReferenceReport::Complete { references } => references,
        ReferenceReport::Incomplete { limitation, .. } => {
            return Err(Error::new(
                3,
                "ERR_SCHEMA_UNRESOLVED",
                crate::schema::reference_limit(
                    &limitation,
                    &format!(
                        "ob cannot inspect the schema references of {}, and nothing was sent",
                        text::visible(op.key())
                    ),
                )
                .unwrap_or_else(|| {
                    format!(
                        "cannot inspect schema references of {}: {} ({}); nothing was sent",
                        text::visible(op.key()),
                        text::visible(&limitation.message),
                        limitation.code
                    )
                }),
            )
            .hint("reduce the schema references the document contains before invoking again"));
        }
    };
    let mut details = vec![];
    let mut sides = vec![];
    for (side, schema) in [("input", op.input()), ("output", op.output())] {
        let Some(schema) = schema else {
            continue;
        };
        let root = schema.location().pointer.to_string();
        let missing = reachable(&refs, root);
        if !missing.is_empty() {
            sides.push(side);
            details.extend(missing);
        }
    }
    if sides.is_empty() {
        return Ok(());
    }
    let phrase = if sides.len() == 1 {
        format!(
            "the {} schema of {} references a schema",
            sides[0],
            text::visible(op.key())
        )
    } else {
        format!(
            "the input and output schemas of {} reference schemas",
            text::visible(op.key())
        )
    };
    // ob bundle changes a file, so a document read from a URL is bundled
    // through standard input into a file of its own (choice 64).
    let hint = if obi::is_url(doc) {
        format!(
            "ob show {} -F json | ob bundle - > <file> embeds it",
            copyable(doc)
        )
    } else {
        format!("ob bundle {} embeds it", copyable(doc))
    };
    let mut e = Error::new(
        3,
        "ERR_EXTERNAL_SCHEMA",
        format!(
            "{phrase} {} does not contain, so nothing was sent",
            obi::label(doc)
        ),
    )
    .hint(hint);
    let mut unique = BTreeSet::new();
    details.retain(|detail| unique.insert(detail.clone()));
    e.details = details;
    Err(e)
}
fn reachable(refs: &[Reference], root: String) -> Vec<String> {
    let mut sites: BTreeMap<_, _> = refs
        .iter()
        .filter(|r| r.location.retrieval_uri.is_none())
        .filter_map(|r| Some((r.location.pointer.as_str()?, r)))
        .collect();
    let mut seen = BTreeSet::new();
    let mut queue = VecDeque::from([root.clone()]);
    let mut missing = vec![];
    while let Some(node) = queue.pop_front() {
        if !seen.insert(node.clone()) {
            continue;
        }
        let prefix = format!("{node}/");
        let keys: Vec<_> = sites
            .range(prefix.as_str()..)
            .take_while(|(k, _)| k.starts_with(&prefix))
            .map(|(&k, _)| k)
            .collect();
        for key in keys {
            let r = sites.remove(key).expect("collected reference");
            match &r.resolution {
                ReferenceResolution::Located { target, .. } if target.retrieval_uri.is_none() => {
                    queue.push_back(target.pointer.to_string())
                }
                // ob validate warns of the same references (choice 66).
                _ => {
                    let Some(external) = crate::validate::external(r) else {
                        continue;
                    };
                    let via = if node == root {
                        String::new()
                    } else {
                        format!(", through #{}", text::visible(&node))
                    };
                    missing.push(format!(
                        "{}{via} (at {})",
                        text::visible(&external.uri),
                        text::visible(key)
                    ));
                }
            }
        }
    }
    missing
}

/// Static reachability for a slot in its physical embedding. Ask the SDK
/// whether each possible site is a schema before resolving anything there.
/// Each environment here contains one physical source and built-in schemas.
fn check_embedding(schema: &openbindings::Schema) -> Result<()> {
    let owner = text::visible(schema.native_uri().unwrap_or("<consumer>"));
    let refused = || {
        Error::new(
            3,
            "ERR_SCHEMA_UNRESOLVED",
            format!(
                "cannot inspect the schema at {owner}#{}, nothing sent",
                text::at(&schema.location().pointer)
            ),
        )
    };
    let mut remaining = openbindings::native_draft::Limits::default().max_work_bytes;
    crate::schema::inspect_embedding(schema, &mut remaining, refused, |at, uri, _, _| {
        Err(Error::new(
            3,
            "ERR_EXTERNAL_SCHEMA",
            format!(
                "schema at {owner}#{} needs {}, nothing sent",
                text::at(at),
                text::resource_url(uri)
            ),
        ))
    })
}
