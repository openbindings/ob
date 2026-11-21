//! What a proposal changes, in one line, so a report row says it without a
//! dry run: `required title becomes name`. ob reads the two JSON Schemas as
//! values, keyword by keyword, in document order; it decides nothing from
//! them. Annotations are the author's and never make an entry stale, so a
//! change to one alone is not described.
use openbindings::JsonRef;

/// The changes from `old` to `new`, each a short phrase, in the order a
/// reader meets them: required members, properties, then other keywords.
pub(super) fn schema(old: Option<JsonRef<'_>>, new: Option<JsonRef<'_>>) -> Vec<String> {
    match (old, new) {
        (None, Some(_)) => vec!["declares a schema".into()],
        (Some(_), None) => vec!["removes the schema".into()],
        (Some(o), Some(n)) if o.members().is_some() && n.members().is_some() => object(o, n),
        (Some(o), Some(n)) if same(o, n) => vec![],
        (Some(_), Some(_)) => vec!["replaces the schema".into()],
        (None, None) => vec![],
    }
}

fn keys(schema: JsonRef<'_>) -> Vec<&str> {
    schema
        .members()
        .into_iter()
        .flatten()
        .filter_map(|m| m.name.as_str())
        .filter(|k| !super::proposal::is_annotation(k))
        .collect()
}
fn strings(value: Option<JsonRef<'_>>) -> Vec<&str> {
    value
        .and_then(JsonRef::elements)
        .into_iter()
        .flatten()
        .filter_map(JsonRef::as_str)
        .collect()
}
fn names(value: Option<JsonRef<'_>>) -> Vec<&str> {
    value
        .and_then(JsonRef::members)
        .into_iter()
        .flatten()
        .filter_map(|m| m.name.as_str())
        .collect()
}

fn object(old: JsonRef<'_>, new: JsonRef<'_>) -> Vec<String> {
    let mut phrases = Vec::new();
    let (r0, r1) = (strings(old.get("required")), strings(new.get("required")));
    let dropped: Vec<_> = r0.iter().copied().filter(|r| !r1.contains(r)).collect();
    let gained: Vec<_> = r1.iter().copied().filter(|r| !r0.contains(r)).collect();
    // One required member traded for another reads as a rename.
    let renamed = match (dropped.as_slice(), gained.as_slice()) {
        ([a], [b]) => {
            phrases.push(format!("required {a} becomes {b}"));
            Some((*a, *b))
        }
        _ => {
            if !gained.is_empty() {
                phrases.push(format!("requires {}", series(&gained)));
            }
            if !dropped.is_empty() {
                phrases.push(format!("no longer requires {}", series(&dropped)));
            }
            None
        }
    };
    let (p0, p1) = (old.get("properties"), new.get("properties"));
    let (n0, n1) = (names(p0), names(p1));
    let (from, to) = renamed.unzip();
    let added: Vec<_> = n1
        .iter()
        .copied()
        .filter(|k| !n0.contains(k) && to != Some(*k))
        .collect();
    let removed: Vec<_> = n0
        .iter()
        .copied()
        .filter(|k| !n1.contains(k) && from != Some(*k))
        .collect();
    let changed: Vec<_> = n1
        .iter()
        .copied()
        .filter(|k| {
            let a = p0.and_then(|p| p.get(k));
            let b = p1.and_then(|p| p.get(k));
            a.zip(b).is_some_and(|(a, b)| !same(a, b))
        })
        .collect();
    for (verb, list) in [
        ("adds", &added),
        ("removes", &removed),
        ("changes", &changed),
    ] {
        if !list.is_empty() {
            let noun = if list.len() == 1 {
                "property"
            } else {
                "properties"
            };
            phrases.push(format!("{verb} {noun} {}", series(list)));
        }
    }
    let (k0, k1) = (keys(old), keys(new));
    let keywords = k1
        .iter()
        .chain(k0.iter().filter(|k| !k1.contains(k)))
        .filter(|k| !matches!(**k, "required" | "properties"));
    for keyword in keywords {
        match (old.get(keyword), new.get(keyword)) {
            (None, Some(_)) => phrases.push(format!("adds {keyword}")),
            (Some(_), None) => phrases.push(format!("removes {keyword}")),
            (Some(a), Some(b)) if !same(a, b) => match (a.as_str(), b.as_str()) {
                (Some(a), Some(b)) => phrases.push(format!("{keyword} {a} becomes {b}")),
                _ => phrases.push(format!("changes {keyword}")),
            },
            _ => {}
        }
    }
    phrases
}

/// Whether two schemas are the same apart from annotations at their schema
/// positions. A map of names to schemas (`properties`) compares every name,
/// so a property named `title` is never taken for an annotation.
fn same(a: JsonRef<'_>, b: JsonRef<'_>) -> bool {
    if a.members().is_none() || b.members().is_none() {
        return a.to_owned().semantic_eq(&b.to_owned()) == Some(true);
    }
    let (ka, kb) = (keys(a), keys(b));
    if ka.len() != kb.len() || ka.iter().any(|k| !kb.contains(k)) {
        return false;
    }
    ka.into_iter().all(|k| {
        let (Some(x), Some(y)) = (a.get(k), b.get(k)) else {
            return false;
        };
        match k {
            "properties" | "patternProperties" | "$defs" | "definitions" | "dependentSchemas" => {
                let (nx, ny) = (names(Some(x)), names(Some(y)));
                nx.len() == ny.len()
                    && nx.iter().all(|n| match (x.get(n), y.get(n)) {
                        (Some(s), Some(t)) => same(s, t),
                        _ => false,
                    })
            }
            "allOf" | "anyOf" | "oneOf" | "prefixItems" => match (x.elements(), y.elements()) {
                (Some(xs), Some(ys)) => {
                    let (xs, ys): (Vec<_>, Vec<_>) = (xs.collect(), ys.collect());
                    xs.len() == ys.len() && xs.into_iter().zip(ys).all(|(s, t)| same(s, t))
                }
                _ => x.to_owned().semantic_eq(&y.to_owned()) == Some(true),
            },
            "items"
            | "additionalProperties"
            | "not"
            | "if"
            | "then"
            | "else"
            | "contains"
            | "propertyNames"
            | "unevaluatedItems"
            | "unevaluatedProperties"
            | "additionalItems" => same(x, y),
            _ => x.to_owned().semantic_eq(&y.to_owned()) == Some(true),
        }
    })
}

fn series(items: &[&str]) -> String {
    match items.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => (*last).to_owned(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbindings::JsonValue;

    fn says(old: &str, new: &str) -> String {
        let (old, new) = (
            JsonValue::parse(old).unwrap(),
            JsonValue::parse(new).unwrap(),
        );
        schema(Some(old.view()), Some(new.view())).join(", ")
    }

    #[test]
    fn a_traded_required_member_reads_as_a_rename() {
        assert_eq!(
            says(
                r#"{"type":"object","properties":{"title":{"type":"string"}},"required":["title"]}"#,
                r#"{"type":"object","properties":{"name":{"type":"string"}},"required":["name"]}"#
            ),
            "required title becomes name"
        );
    }

    #[test]
    fn properties_keywords_and_types_are_named_in_document_order() {
        assert_eq!(
            says(
                r#"{"type":"object","properties":{"b":{},"a":{"type":"string"}},"required":["a"],"maxProperties":3}"#,
                r#"{"type":"array","properties":{"a":{"type":"integer"},"c":{}},"required":["a","c"],"minItems":1}"#
            ),
            "requires c, adds property c, removes property b, changes property a, type object becomes array, adds minItems, removes maxProperties"
        );
    }

    #[test]
    fn annotations_are_the_authors_and_a_property_named_title_is_not_one() {
        assert_eq!(
            says(
                r#"{"title":"Old","description":"x","properties":{"title":{"type":"string","description":"a"}}}"#,
                r#"{"title":"New","properties":{"title":{"type":"string"}}}"#
            ),
            ""
        );
        assert_eq!(
            says(r#"{"properties":{"title":{}}}"#, r#"{"properties":{}}"#),
            "removes property title"
        );
        let t = JsonValue::parse("true").unwrap();
        assert_eq!(schema(None, Some(t.view())).join(", "), "declares a schema");
        assert_eq!(says("true", "false"), "replaces the schema");
    }
}
