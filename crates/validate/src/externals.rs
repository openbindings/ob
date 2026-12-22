//! The schemas a conformant document references but does not contain
//! (choice 66), as facts: what each is, and where each reference lies in the
//! document's own bytes, as the SDK locates it. No name, place, warning or
//! hint is decided here. ob validate places them as the file shows them and
//! warns of each; ob bundle and ob compat read [external].
use openbindings::{ConformantDocument, ReferenceRefusal, SourceLocation};
use std::collections::HashSet;

/// A reference to a schema neither the document nor ob holds: one that,
/// resolved against any enclosing `$id`, names a resource no schema of the
/// document declares, which the SDK leaves unresolved for want of that
/// resource and ob never fetches for a check (choice 33). A JSON Schema
/// meta-schema the evaluator carries resolves, so a reference to one is not
/// external. This is ob's one reading of an external reference: ob validate
/// warns of each (choice 66) and ob bundle embeds each and no other (choice 72).
pub struct External<'a> {
    /// The resource, which ob bundle embeds under its `$id`.
    pub resource: &'a str,
    /// What the reference names: the resource, with its fragment.
    pub uri: String,
}

pub fn external(reference: &openbindings::Reference) -> Option<External<'_>> {
    if reference.location.retrieval_uri.is_some() {
        return None;
    }
    let openbindings::ReferenceResolution::Unresolved { detail } = &reference.resolution else {
        return None;
    };
    let resource = detail.resource_uri()?;
    let fragment = reference
        .spelling
        .as_deref()
        .and_then(|s| s.find('#').map(|i| &s[i..]))
        .unwrap_or("");
    Some(External {
        resource,
        uri: format!("{resource}{fragment}"),
    })
}

/// A schema a conformant document references but does not contain, with
/// each reference to it, in document order: the URI it names, and where it
/// is, as the SDK locates it unless a caller places it otherwise.
pub struct ExternalSchema<At = SourceLocation> {
    pub resource: String,
    pub references: Vec<(String, At)>,
}

/// The schemas a conformant document references but does not contain.
pub struct Externals {
    /// Each external schema once, in the order of its first reference.
    pub schemas: Vec<ExternalSchema>,
    /// An operation schema a native reference reaches could not be
    /// inspected within ob's budgets, so some may be missing.
    pub incomplete: bool,
}

/// The external schemas of `document`, each once, in the order of its first
/// reference; or, where ob's reference limits stopped the SDK's reference
/// report, that refusal: which schemas are external is then not known, and
/// that is not the same as none. Boxed, as the rare path.
pub fn of(document: &ConformantDocument) -> Result<Externals, Box<ReferenceRefusal>> {
    let references = match document
        .document()
        .references_with_limits(crate::document_limits::references())
    {
        openbindings::ReferenceReport::Complete { references } => references,
        openbindings::ReferenceReport::Incomplete { limitation, .. } => {
            return Err(Box::new(limitation));
        }
    };
    let mut sites: Vec<_> = references
        .iter()
        .filter_map(|reference| {
            let found = external(reference)?;
            let at = document.locate(&reference.location)?;
            Some((found.resource.to_owned(), found.uri, at))
        })
        .collect();
    let mut incomplete = false;
    if document.uses_native_references() {
        let mut seen = HashSet::new();
        let mut retained = crate::document_limits::references().max_report_bytes;
        let mut remaining = openbindings::native_draft::Limits::default().max_work_bytes;
        for op in document.operations() {
            if !document
                .native_chain(openbindings::native_draft::Entry::Operation(op.key()))
                .is_some_and(|path| path.sites().len() > 1)
            {
                continue;
            }
            for slot in [op.input(), op.output()].into_iter().flatten() {
                if !seen.insert(slot.json().location().byte_offset) {
                    continue;
                }
                let answer = crate::embedding::inspect_embedding(
                    &slot,
                    &mut remaining,
                    || (),
                    |_, resource, spelling, value| {
                        let fragment = spelling.find('#').map_or("", |at| &spelling[at..]);
                        let location = value.location();
                        let pointer_bytes = location
                            .pointer
                            .as_ref()
                            .and_then(|p| p.as_str())
                            .ok_or(())?
                            .len();
                        retained = retained
                            .checked_sub(resource.len() * 2 + fragment.len() + pointer_bytes)
                            .ok_or(())?;
                        sites.push((
                            resource.to_owned(),
                            format!("{resource}{fragment}"),
                            location,
                        ));
                        Ok(())
                    },
                );
                incomplete |= answer.is_err();
            }
        }
    }
    sites.sort_by_key(|(_, _, at)| at.byte_offset);
    sites.dedup_by(|a, b| a.2.byte_offset == b.2.byte_offset && a.0 == b.0 && a.1 == b.1);
    let mut schemas: Vec<ExternalSchema> = Vec::new();
    for (resource, uri, at) in sites {
        match schemas.iter_mut().find(|s| s.resource == resource) {
            Some(schema) => schema.references.push((uri, at)),
            None => schemas.push(ExternalSchema {
                resource,
                references: vec![(uri, at)],
            }),
        }
    }
    Ok(Externals {
        schemas,
        incomplete,
    })
}
