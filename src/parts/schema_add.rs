//! Named schemas are checked in their destination document, under the R5 guard.
use super::*;
use crate::json::quoted;
use openbindings::JsonValue;

pub(super) fn plan(parts: &Parts<'_>, m: &ArgMatches) -> Result<edit::Change> {
    let name = arg(m, "name");
    let source = add::required(
        parts,
        m,
        "schema",
        "<schema>",
        "Schema (JSON, @FILE, or #/schemas/name)",
    )?;
    let schema = if source.starts_with("#/schemas/") {
        JsonValue::parse(format!("{{\"$ref\":{}}}", quoted(&source)))
            .map_err(|e| Error::usage(format!("cannot read the schema reference: {e}")))?
    } else {
        add::read_value(&source, "<schema>")?
    };
    let mut change = add::entry(parts, "schemas", "schema", name, &schema)?;
    if !change.patch.is_empty() {
        let reference = crate::documents::schema_reference(name, "");
        change
            .summary
            .push_str(&format!(" (reference: {reference})"));
        // The next step (STYLE S6) for a schema nothing references yet:
        // an operation that uses it.
        if !referenced(&change.doc, name) {
            change.summary.push_str(&format!(
                "\nhint: ob operation add {} <operation> --input {} uses it",
                hint_document(parts.argument),
                text::shell(&reference)
            ));
        }
    }
    Ok(change)
}

/// Whether a reference outside the named schema `key` locates it or a
/// schema inside it. One the traversal could not reach counts as one.
fn referenced(doc: &openbindings::Document, key: &str) -> bool {
    use openbindings::{ReferenceReport, ReferenceResolution};
    let own = path("/schemas", key);
    let inside = |pointer: Option<&str>| {
        pointer.is_some_and(|p| {
            p.strip_prefix(own.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    };
    let ReferenceReport::Complete { references } = doc.references() else {
        return true;
    };
    references.iter().any(|reference| {
        let ReferenceResolution::Located { target, .. } = &reference.resolution else {
            return false;
        };
        target.retrieval_uri.is_none()
            && inside(target.pointer.as_str())
            && !(reference.location.retrieval_uri.is_none()
                && inside(reference.location.pointer.as_str()))
    })
}
