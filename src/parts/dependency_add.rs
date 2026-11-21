//! A 0.2 dependency declares a consumption point for a local operation (§5.4).
use super::*;
use openbindings::JsonValue;
use std::collections::HashMap;

pub(super) fn plan(parts: &Parts<'_>, m: &ArgMatches) -> Result<edit::Change> {
    let name = add::required(
        parts,
        m,
        "operation",
        "--operation <name>",
        "Operation (key or alias)",
    )?;
    let operation = parts.operation(&name)?;
    let key = arg(m, "key");
    let mut fields = serde_json::Map::new();
    fields.insert("operation".into(), operation.into());
    if let Some(kinds) = m.get_many::<String>("kind") {
        let mut kinds: Vec<_> = kinds.map(String::as_str).collect();
        if let Some(existing) = parts.root().get("dependencies").and_then(|d| d.get(key)) {
            // §5.4 gives the order no meaning. Compare a retry in the stored
            // order; semantic_eq still checks every kind and every other field.
            let positions: HashMap<_, _> = strings(existing, "kinds")
                .enumerate()
                .map(|(i, k)| (k, i))
                .collect();
            kinds.sort_by_key(|k| positions.get(k).copied());
        }
        fields.insert("kinds".into(), kinds.into());
    }
    if let Some(description) = m.get_one::<String>("description") {
        fields.insert("description".into(), description.as_str().into());
    }
    let value = JsonValue::parse(serde_json::Value::Object(fields).to_string())
        .map_err(|e| Error::usage(format!("cannot admit the dependency: {e}")))?;
    let mut change = add::entry(parts, "dependencies", "dependency", key, &value)?;
    if !change.patch.is_empty() {
        // The next step (STYLE S6), as ob dependency show words it: check
        // whether a service can serve what the dependency consumes.
        change.summary.push_str(&format!(
            "\nhint: ob compat <candidate> {} --dependency {}",
            hint_document(parts.argument),
            text::shell(key)
        ));
    }
    Ok(change)
}
