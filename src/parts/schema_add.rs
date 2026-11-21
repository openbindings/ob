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
        change.summary.push_str(&format!(
            " (reference: {})",
            crate::documents::schema_reference(name, "")
        ));
    }
    Ok(change)
}
