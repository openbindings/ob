//! A schema in draft-07, written in 2020-12 so that it means the same. What cannot be written so
//! leaves the schema out as a whole. Pure.
use crate::{
    data::pointer_tokens,
    json,
    schema::{
        Holds, MAX_DEPTH, Unmovable, fragment_token, holds, one_of, percent_decoded, pointer_token,
        rewritten,
    },
};
use openbindings::{JsonRef, JsonValue};

const DRAFT_07: &str = "http://json-schema.org/draft-07/schema";

/// What draft-07 ignores and a later dialect does not, and what names a schema or a dialect.
const PREVENT: [&str; 17] = [
    "$schema",
    "$id",
    "$defs",
    "$anchor",
    "$dynamicAnchor",
    "$dynamicRef",
    "$recursiveAnchor",
    "$recursiveRef",
    "$vocabulary",
    "prefixItems",
    "dependentRequired",
    "dependentSchemas",
    "minContains",
    "maxContains",
    "unevaluatedItems",
    "unevaluatedProperties",
    "contentSchema",
];

/// Whether the root names draft-07.
pub(crate) fn is_named(schema: JsonRef<'_>) -> bool {
    let dialect = schema.get("$schema").and_then(|dialect| dialect.as_str());
    dialect.is_some_and(|dialect| dialect.strip_suffix('#').unwrap_or(&dialect) == DRAFT_07)
}

/// The schema in 2020-12, or `None` when its root does not name draft-07.
///
/// # Errors
/// When no schema of 2020-12 with the same meaning is known here.
pub fn translate(schema: &JsonValue) -> Option<Result<String, Unmovable>> {
    if !is_named(schema.view()) {
        return None;
    }
    if schema.has_duplicate_names() {
        return Some(Err(Unmovable(None)));
    }
    Some(written(schema.view(), schema.view(), 0))
}

/// Whether `items` gives each place a schema of its own.
pub(crate) fn has_places(schema: JsonRef<'_>) -> bool {
    schema.get("items").is_some_and(|items| items.elements().is_some())
}

/// Whether draft-07 ignores this keyword here. It ignores whatever stands beside a reference, which
/// may still lead into `definitions`.
fn is_ignored(keyword: &str, refers: bool, has_places: bool) -> bool {
    match keyword {
        "$ref" | "definitions" => false,
        "additionalItems" => refers || !has_places,
        _ => refers,
    }
}

/// The name in 2020-12 of a keyword that holds schemas in draft-07, also where it is ignored.
pub(crate) fn renamed(keyword: &str, has_places: bool) -> &str {
    match keyword {
        "definitions" => "$defs",
        "dependencies" => "dependentSchemas",
        "items" if has_places => "prefixItems",
        "additionalItems" => "items",
        other => other,
    }
}

fn written(schema: JsonRef<'_>, root: JsonRef<'_>, depth: usize) -> Result<String, Unmovable> {
    if depth > MAX_DEPTH {
        return Err(Unmovable(None));
    }
    let Some(members) = schema.members() else {
        // A boolean, or a value that the document check will reject.
        return Ok(schema.text().into_owned());
    };
    let has_places = has_places(schema);
    let refers = schema.get("$ref").is_some();
    let mut moved = Vec::new();
    for member in members {
        let keyword = member.name.as_str().ok_or(Unmovable(None))?;
        let value = member.value;
        if is_ignored(&keyword, refers, has_places) || (depth == 0 && &*keyword == "$schema") {
            continue;
        }
        if let Some(prevents) = one_of(&PREVENT, &keyword) {
            return Err(Unmovable(Some(prevents)));
        }
        let write = |schema: JsonRef<'_>| written(schema, root, depth + 1);
        match &*keyword {
            "$ref" => {
                let place = new_place(value, root).ok_or(Unmovable(Some("$ref")))?;
                moved.push(("$ref".to_owned(), json::quote(&place)));
            }
            "dependencies" => {
                let (mut names, mut schemas) = (Vec::new(), Vec::new());
                for member in value.members().ok_or(Unmovable(None))? {
                    let name = member.name.as_str().ok_or(Unmovable(None))?.into_owned();
                    if member.value.elements().is_some() {
                        names.push((name, member.value.text().into_owned()));
                    } else {
                        schemas.push((name, write(member.value)?));
                    }
                }
                for (keyword, members) in
                    [("dependentRequired", names), ("dependentSchemas", schemas)]
                {
                    if !members.is_empty() {
                        moved.push((keyword.to_owned(), json::entries(&members)));
                    }
                }
            }
            _ => {
                let keyword = renamed(&keyword, has_places);
                moved.push((keyword.to_owned(), rewritten(keyword, value, write)?));
            }
        }
    }
    Ok(json::entries(&moved))
}

/// Where the schema stands now to which this reference leads. `None` when it leads out of the root,
/// uses a name, or leads to no schema of draft-07.
fn new_place(reference: JsonRef<'_>, root: JsonRef<'_>) -> Option<String> {
    let reference = reference.as_str()?;
    let pointer = percent_decoded(reference.strip_prefix('#')?)?;
    let mut place = "#".to_owned();
    if pointer.is_empty() {
        return Some(place);
    }
    let mut tokens = pointer_tokens(&pointer)?.into_iter();
    let mut at = root;
    while let Some(keyword) = tokens.next() {
        let (refers, has_places) = (at.get("$ref").is_some(), has_places(at));
        if is_ignored(&keyword, refers, has_places) || one_of(&PREVENT, &keyword).is_some() {
            return None;
        }
        let name = renamed(&keyword, has_places);
        let held = holds(name)?;
        place.push_str(&format!("/{}", fragment_token(name)));
        at = at.get(&keyword)?;
        if !matches!(held, Holds::Schema) {
            let token = tokens.next()?;
            at = at.at(&format!("/{}", pointer_token(&token)))?;
            place.push_str(&format!("/{}", fragment_token(&token)));
        }
    }
    let is_schema = at.members().is_some() || at.as_bool().is_some();
    is_schema.then_some(place)
}
