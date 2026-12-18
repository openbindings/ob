//! What a proposal changes, in one line, so a report row says it without a
//! dry run: `required title becomes name`. ob reads the two JSON Schemas as
//! values, keyword by keyword, in document order; it decides nothing from
//! them. Annotations are the author's and never make an entry stale, so a
//! change to one alone is not described. Where all that changes inside a
//! keyword or a property is references, the phrase names them (STYLE S10), as
//! when a pull points an operation back at the name its source gives a
//! schema: `changes anyOf: $ref #/schemas/StockItem becomes #/schemas/Item`.
use openbindings::JsonRef;
use std::borrow::Cow;

/// The changes from `old` to `new`, each a short phrase, in the order a
/// reader meets them: required members, properties, then other keywords.
pub(super) fn schema(old: Option<JsonRef<'_>>, new: Option<JsonRef<'_>>) -> Vec<String> {
    match (old, new) {
        (None, Some(_)) => vec!["declares a schema".into()],
        (Some(_), None) => vec!["removes the schema".into()],
        (Some(o), Some(n)) if o.members().is_some() && n.members().is_some() => object(o, n),
        (Some(o), Some(n)) if equal(o, n) => vec![],
        (Some(_), Some(_)) => vec!["replaces the schema".into()],
        (None, None) => vec![],
    }
}

fn keys(schema: JsonRef<'_>) -> Vec<Cow<'_, str>> {
    schema
        .members()
        .into_iter()
        .flatten()
        .filter_map(|m| m.name.as_str())
        .filter(|k| !super::proposal::is_annotation(k))
        .collect()
}
fn strings(value: Option<JsonRef<'_>>) -> Vec<Cow<'_, str>> {
    value
        .and_then(JsonRef::elements)
        .into_iter()
        .flatten()
        .filter_map(JsonRef::as_str)
        .collect()
}
fn names(value: Option<JsonRef<'_>>) -> Vec<Cow<'_, str>> {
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
    let dropped: Vec<&str> = r0
        .iter()
        .filter(|r| !r1.contains(r))
        .map(|r| &**r)
        .collect();
    let gained: Vec<&str> = r1
        .iter()
        .filter(|r| !r0.contains(r))
        .map(|r| &**r)
        .collect();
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
    let added: Vec<&str> = n1
        .iter()
        .filter(|k| !n0.contains(k))
        .map(|k| &**k)
        .filter(|k| to != Some(*k))
        .collect();
    let removed: Vec<&str> = n0
        .iter()
        .filter(|k| !n1.contains(k))
        .map(|k| &**k)
        .filter(|k| from != Some(*k))
        .collect();
    let changes: Vec<(&str, Change<'_>)> = n0
        .iter()
        .filter_map(|k| Some((&**k, Change::of_schema(p0?.get(k)?, p1?.get(k)?))))
        .collect();
    let like = |test: fn(&Change<'_>) -> bool| -> Vec<&str> {
        let found = |k: &str| changes.iter().any(|(name, c)| *name == k && test(c));
        n1.iter().map(|k| &**k).filter(|k| found(k)).collect()
    };
    let changed = like(|c| matches!(c, Change::Other));
    let redirected = like(|c| matches!(c, Change::References(_)));
    let moved = named(changes.iter().flat_map(|(_, c)| c.references()));
    for (verb, list, moved) in [
        ("adds", &added, ""),
        ("removes", &removed, ""),
        ("changes", &changed, ""),
        ("changes", &redirected, &moved),
    ] {
        if !list.is_empty() {
            let noun = if list.len() == 1 {
                "property"
            } else {
                "properties"
            };
            phrases.push(format!("{verb} {noun} {}{moved}", series(list)));
        }
    }
    let (k0, k1) = (keys(old), keys(new));
    let keywords = k1
        .iter()
        .chain(k0.iter().filter(|k| !k1.contains(k)))
        .filter(|&k| !matches!(&**k, "required" | "properties"));
    for keyword in keywords {
        match (old.get(keyword), new.get(keyword)) {
            (None, Some(_)) => phrases.push(format!("adds {keyword}")),
            (Some(_), None) => phrases.push(format!("removes {keyword}")),
            (Some(a), Some(b)) => match (Change::of_keyword(keyword, a, b), a.as_str(), b.as_str())
            {
                (Change::None, ..) => {}
                (_, Some(a), Some(b)) => phrases.push(format!("{keyword} {a} becomes {b}")),
                (change, ..) => {
                    let moved = named(change.references().iter());
                    phrases.push(format!("changes {keyword}{moved}"));
                }
            },
            (None, None) => {}
        }
    }
    phrases
}

/// A reference that names something else: its keyword, what it named and what
/// it names.
type Moved<'a> = (Cow<'a, str>, Cow<'a, str>, Cow<'a, str>);

/// How two values at one place differ, annotations at their schema positions
/// apart.
enum Change<'a> {
    None,
    /// In the values of references alone, in the order the first holds them.
    References(Vec<Moved<'a>>),
    Other,
}
impl<'a> Change<'a> {
    fn of_schema(old: JsonRef<'a>, new: JsonRef<'a>) -> Self {
        let mut moved = Vec::new();
        let alike = alike(old, new, &mut moved);
        Self::of(alike, moved)
    }
    fn of_keyword(keyword: &str, old: JsonRef<'a>, new: JsonRef<'a>) -> Self {
        let mut moved = Vec::new();
        let alike = alike_at(keyword, old, new, &mut moved);
        Self::of(alike, moved)
    }
    fn of(alike: bool, moved: Vec<Moved<'a>>) -> Self {
        match (alike, moved.is_empty()) {
            (true, true) => Self::None,
            (true, false) => Self::References(moved),
            (false, _) => Self::Other,
        }
    }
    fn references(&self) -> &[Moved<'a>] {
        match self {
            Self::References(moved) => moved,
            _ => &[],
        }
    }
}

/// What a phrase continues with to name the references that move, each
/// distinct one once, as hints list things; nothing for none.
fn named<'a>(moved: impl Iterator<Item = &'a Moved<'a>>) -> String {
    let mut phrases = Vec::new();
    for (keyword, old, new) in moved {
        let phrase = format!("{keyword} {old} becomes {new}");
        if !phrases.contains(&phrase) {
            phrases.push(phrase);
        }
    }
    match phrases.as_slice() {
        [] => String::new(),
        phrases => format!(": {}", super::report::few(phrases)),
    }
}

/// Whether two schemas are the same apart from annotations at their schema
/// positions and the values of references there, which it collects where they
/// differ. A map of names to schemas (`properties`) compares every name, so a
/// property named `title` is never taken for an annotation, or one named
/// `$ref` for a reference.
fn alike<'a>(a: JsonRef<'a>, b: JsonRef<'a>, moved: &mut Vec<Moved<'a>>) -> bool {
    if a.members().is_none() || b.members().is_none() {
        return equal(a, b);
    }
    let (ka, kb) = (keys(a), keys(b));
    if ka.len() != kb.len() || ka.iter().any(|k| !kb.contains(k)) {
        return false;
    }
    ka.iter().all(|k| match (a.get(k), b.get(k)) {
        (Some(x), Some(y)) => alike_at(k, x, y, moved),
        _ => false,
    })
}
/// [alike] for the two values of one keyword.
fn alike_at<'a>(keyword: &str, x: JsonRef<'a>, y: JsonRef<'a>, moved: &mut Vec<Moved<'a>>) -> bool {
    match keyword {
        "$ref" | "$dynamicRef" => match (x.as_str(), y.as_str()) {
            (Some(old), Some(new)) => {
                if old != new {
                    let keyword = if keyword == "$ref" {
                        "$ref"
                    } else {
                        "$dynamicRef"
                    };
                    moved.push((Cow::Borrowed(keyword), old, new));
                }
                true
            }
            _ => equal(x, y),
        },
        "properties" | "patternProperties" | "$defs" | "definitions" | "dependentSchemas" => {
            let (nx, ny) = (names(Some(x)), names(Some(y)));
            nx.len() == ny.len()
                && nx.iter().all(|n| match (x.get(n), y.get(n)) {
                    (Some(s), Some(t)) => alike(s, t, moved),
                    _ => false,
                })
        }
        "allOf" | "anyOf" | "oneOf" | "prefixItems" => match (x.elements(), y.elements()) {
            (Some(xs), Some(ys)) => {
                let (xs, ys): (Vec<_>, Vec<_>) = (xs.collect(), ys.collect());
                xs.len() == ys.len() && xs.into_iter().zip(ys).all(|(s, t)| alike(s, t, moved))
            }
            _ => equal(x, y),
        },
        "items"
        | "additionalProperties"
        | "not"
        | "if"
        | "then"
        | "else"
        | "contains"
        | "contentSchema"
        | "propertyNames"
        | "unevaluatedItems"
        | "unevaluatedProperties"
        | "additionalItems" => alike(x, y, moved),
        _ => equal(x, y),
    }
}
fn equal(a: JsonRef<'_>, b: JsonRef<'_>) -> bool {
    a.to_owned().semantic_eq(&b.to_owned()) == Some(true)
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
        // So is one on an alternative of a union.
        assert_eq!(
            says(
                r##"{"anyOf":[{"$ref":"#/schemas/A","description":"mine"}],"type":"object"}"##,
                r##"{"anyOf":[{"$ref":"#/schemas/A"}],"type":"array"}"##
            ),
            "type object becomes array"
        );
        let t = JsonValue::parse("true").unwrap();
        assert_eq!(schema(None, Some(t.view())).join(", "), "declares a schema");
        assert_eq!(says("true", "false"), "replaces the schema");
    }

    #[test]
    fn a_phrase_names_the_references_that_are_all_that_moves() {
        // The rename panel: after a schema is renamed in the document, the
        // row of the proposal that points its references back said "changes
        // anyOf" and no more (choice 78).
        assert_eq!(
            says(
                r##"{"anyOf":[{"type":"object","properties":{"items":{"type":"array","items":{"$ref":"#/schemas/StockItem"}}}},{"$ref":"#/schemas/StockItem"}]}"##,
                r##"{"anyOf":[{"type":"object","properties":{"items":{"type":"array","items":{"$ref":"#/schemas/Item"}}}},{"$ref":"#/schemas/Item"}]}"##
            ),
            "changes anyOf: $ref #/schemas/StockItem becomes #/schemas/Item"
        );
        // Each distinct pair once, in document order, three at most.
        let union = |names: &[&str]| {
            let refs: Vec<_> = names
                .iter()
                .map(|n| format!(r##"{{"$ref":"#/schemas/{n}"}}"##))
                .collect();
            format!(r#"{{"oneOf":[{}]}}"#, refs.join(","))
        };
        assert_eq!(
            says(&union(&["B", "A", "B"]), &union(&["Y", "X", "Y"])),
            "changes oneOf: $ref #/schemas/B becomes #/schemas/Y and $ref #/schemas/A becomes #/schemas/X"
        );
        assert_eq!(
            says(
                &union(&["A", "B", "C", "D", "E"]),
                &union(&["V", "W", "X", "Y", "Z"])
            ),
            "changes oneOf: $ref #/schemas/A becomes #/schemas/V, $ref #/schemas/B becomes #/schemas/W, $ref #/schemas/C becomes #/schemas/X and 2 more"
        );
        // Inside a property, annotations apart, and in every keyword that
        // holds schemas; a property named $ref is not a reference.
        assert_eq!(
            says(
                r##"{"properties":{"b":{"$ref":"#/schemas/B","description":"mine"},"a":{"items":{"$dynamicRef":"#a"}},"$ref":{"type":"string"},"c":{}},"$defs":{"title":{"$ref":"#/schemas/B"}},"additionalProperties":{"$ref":"#/schemas/B"}}"##,
                r##"{"properties":{"a":{"items":{"$dynamicRef":"#z"}},"b":{"$ref":"#/schemas/Y"},"$ref":{"type":"integer"},"c":{}},"$defs":{"title":{"$ref":"#/schemas/Y"}},"additionalProperties":{"$ref":"#/schemas/Y"}}"##
            ),
            "changes property $ref, changes properties a and b: $ref #/schemas/B becomes #/schemas/Y and $dynamicRef #a becomes #z, changes $defs: $ref #/schemas/B becomes #/schemas/Y, changes additionalProperties: $ref #/schemas/B becomes #/schemas/Y"
        );
        // A top-level reference keeps its phrase.
        assert_eq!(
            says(r##"{"$ref":"#/schemas/B"}"##, r##"{"$ref":"#/schemas/Y"}"##),
            "$ref #/schemas/B becomes #/schemas/Y"
        );
    }

    #[test]
    fn a_phrase_names_no_reference_where_anything_else_moves() {
        for (old, new, phrase) in [
            (
                r##"{"anyOf":[{"$ref":"#/schemas/A"},{"type":"string"}]}"##,
                r##"{"anyOf":[{"$ref":"#/schemas/X"},{"type":"integer"}]}"##,
                "changes anyOf",
            ),
            (
                r##"{"anyOf":[{"$ref":"#/schemas/A"}]}"##,
                r##"{"anyOf":[{"$ref":"#/schemas/X"},{"$ref":"#/schemas/Y"}]}"##,
                "changes anyOf",
            ),
            (
                r##"{"properties":{"a":{"$ref":"#/schemas/A","minLength":1}}}"##,
                r##"{"properties":{"a":{"$ref":"#/schemas/X"}}}"##,
                "changes property a",
            ),
            // A value that only looks like a reference is not one.
            (
                r##"{"properties":{"a":{"const":{"$ref":"#/schemas/A"}}}}"##,
                r##"{"properties":{"a":{"const":{"$ref":"#/schemas/X"}}}}"##,
                "changes property a",
            ),
        ] {
            assert_eq!(says(old, new), phrase, "{old}");
        }
    }
}
