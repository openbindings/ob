//! Schema edits are guarded as every edit is (documents::Guard).
use super::{Result, edit::Change, schema_path};
use crate::{findings, obi::Loaded, text};

/// The shared guard (R3), told what a schema edit renamed and where the
/// schemas it fetched came from.
pub(super) fn check(before: &Loaded, change: &Change) -> Result<Vec<String>> {
    let locate = |shown: &findings::Shown<'_>| fetched(shown, change);
    let mut guard = crate::documents::Guard::edit().locate(&locate);
    if let Some((old, new)) = &change.renamed {
        guard = guard.renamed(schema_path(old), schema_path(new));
    }
    Ok(guard.check(before, &change.doc)?)
}

/// A finding inside a schema the edit embeds has no line in a file on disk.
/// It is placed in the schema fetched, at a pointer from that schema's root.
fn fetched(shown: &findings::Shown<'_>, change: &Change) -> Option<String> {
    let pointer = shown
        .place
        .as_ref()
        .and_then(|place| place.pointer.as_ref())
        .map(ToString::to_string)
        .unwrap_or_default();
    change.fetched.iter().find_map(|(key, uri)| {
        let inside = pointer
            .strip_prefix(&schema_path(key))
            .filter(|rest| rest.is_empty() || rest.starts_with('/'))?;
        Some(format!(
            "in the schema fetched from {}: {}: {} (at {})",
            text::visible(uri),
            shown.finding.rule,
            shown.message,
            text::visible(if inside.is_empty() { "/" } else { inside })
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbindings::JsonValue;
    #[test]
    fn a_previously_satisfying_example_gets_a_located_warning_without_refusal() {
        let bytes=br##"{"openbindings":"0.2.0","operations":{"op":{"input":{"$ref":"#/schemas/Slot"},"examples":{"e":{"input":"old"}}}},"schemas":{"Slot":{"const":"old"}}}"##;
        let original = crate::obi::Versioned::from_bytes(bytes.to_vec())
            .loaded("draft.obi")
            .unwrap_or_else(|e| panic!("{}", e.text()));
        let doc = original.validation.document().unwrap();
        let after = doc
            .set("/schemas/Slot", &JsonValue::boolean(false))
            .unwrap();
        let warnings = check(&original, &Change::new(after)).unwrap();
        assert_eq!(
            warnings,
            [
                "warning: example e of op: the edit changed the schema for its input value, which now fails the input schema",
                "  draft.obi:1:104: falseSchema: no value is allowed here (at /)",
            ]
        );
        let after = doc.set("/schemas/Slot", &JsonValue::boolean(true)).unwrap();
        assert!(check(&original, &Change::new(after)).unwrap().is_empty());
    }
}
