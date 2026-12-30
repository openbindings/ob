//! Moving a schema between a tool declaration and a document, and reading `x-mcp-header` marks.
//! Nothing here evaluates a schema.
use crate::{
    data::{distinct_without_case, is_token, pointer_tokens},
    draft07, json,
};
use openbindings::{Document, JsonKind, JsonRef, JsonValue};
use std::collections::BTreeSet;

const DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";
pub(crate) const MARK: &str = "x-mcp-header";
/// Every keyword that names a schema or refers by such a name.
const IDENTITY: [&str; 6] =
    ["$id", "$anchor", "$dynamicAnchor", "$dynamicRef", "$recursiveAnchor", "$recursiveRef"];
/// A limit of this implementation, so that recursion stays within an ordinary stack.
pub(crate) const MAX_DEPTH: usize = 128;

/// Where 2020-12 places subschemas, under each keyword.
pub(crate) enum Holds {
    Schema,
    List,
    Map,
}
pub(crate) fn holds(keyword: &str) -> Option<Holds> {
    Some(match keyword {
        "additionalProperties"
        | "propertyNames"
        | "items"
        | "contains"
        | "not"
        | "if"
        | "then"
        | "else"
        | "unevaluatedItems"
        | "unevaluatedProperties"
        | "contentSchema" => Holds::Schema,
        "prefixItems" | "allOf" | "anyOf" | "oneOf" => Holds::List,
        // `definitions` has no meaning in 2020-12, but pointers still reach into it.
        "properties" | "patternProperties" | "dependentSchemas" | "$defs" | "definitions" => {
            Holds::Map
        }
        _ => return None,
    })
}

/// This implementation does not move a schema, because of the keyword that is named. `None` when it
/// is too deep or no valid schema. Each is a limit and not a rule.
///
/// `$schema` stands for an unknown dialect. `$ref` stands for a reference that leaves the schema,
/// unless it goes to a `schemas` entry and the caller of this module carries those along.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unmovable(pub Option<&'static str>);

/// The one of these keywords that this is.
pub(crate) fn one_of(keywords: &[&'static str], keyword: &str) -> Option<&'static str> {
    keywords.iter().copied().find(|one| *one == keyword)
}

/// The value of a keyword, with every schema in it as `write` writes it.
pub(crate) fn rewritten(
    keyword: &str,
    value: JsonRef<'_>,
    mut write: impl FnMut(JsonRef<'_>) -> Result<String, Unmovable>,
) -> Result<String, Unmovable> {
    match holds(keyword) {
        Some(Holds::Schema) => write(value),
        Some(Holds::List) => {
            let items: Result<Vec<_>, _> =
                value.elements().ok_or(Unmovable(None))?.map(write).collect();
            items.map(json::array)
        }
        Some(Holds::Map) => {
            let mut entries = Vec::new();
            for entry in value.members().ok_or(Unmovable(None))? {
                let name = entry.name.as_str().ok_or(Unmovable(None))?.into_owned();
                entries.push((name, write(entry.value)?));
            }
            Ok(json::entries(&entries))
        }
        None => Ok(value.text().into_owned()),
    }
}

pub struct Moved {
    pub text: String,
    /// Whether the schema has an `x-mcp-header` mark.
    pub had_marks: bool,
}

/// Escape one name as a JSON Pointer token.
pub(crate) fn pointer_token(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

/// Escape one name as a JSON Pointer token inside a URI fragment.
pub(crate) fn fragment_token(name: &str) -> String {
    let mut out = String::new();
    for byte in pointer_token(name).bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub(crate) fn percent_decoded(text: &str) -> Option<String> {
    let digit = |byte: Option<u8>| char::from(byte?).to_digit(16);
    let mut bytes = Vec::new();
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        if byte == b'%' {
            let (high, low) = (digit(rest.next())?, digit(rest.next())?);
            bytes.push((high * 16 + low) as u8);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}

/// Names of `schemas` entries in the order in which they were met, each kept once. A document
/// chooses how many there are, so whether one is known is looked up and not searched for.
#[derive(Default)]
pub struct Names {
    order: Vec<String>,
    known: BTreeSet<String>,
}
impl Names {
    pub(crate) fn get(&self, place: usize) -> Option<&String> {
        self.order.get(place)
    }
    fn add(&mut self, name: String) {
        if self.known.insert(name.clone()) {
            self.order.push(name);
        }
    }
}

struct Mover<'a> {
    from: &'a str,
    to: &'a str,
    /// Where entries of the document's `schemas` are placed, and the names referred to.
    shared: Option<(&'a str, &'a mut Names)>,
    keeps_marks: bool,
    had_marks: bool,
}
impl Mover<'_> {
    /// Follow a reference to an entry of `schemas`, and note its name.
    fn share(&mut self, reference: &str) -> Option<String> {
        let (place, names) = self.shared.as_mut()?;
        let pointer = percent_decoded(reference.strip_prefix('#')?)?;
        let mut tokens = pointer_tokens(&pointer)?.into_iter();
        if tokens.next()? != "schemas" {
            return None;
        }
        let name = tokens.next()?;
        let mut moved = format!("{place}/{}", fragment_token(&name));
        for token in tokens {
            moved.push('/');
            moved.push_str(&fragment_token(&token));
        }
        names.add(name);
        Some(moved)
    }

    fn schema(&mut self, schema: JsonRef<'_>, depth: usize) -> Result<String, Unmovable> {
        if depth > MAX_DEPTH {
            return Err(Unmovable(None));
        }
        let Some(members) = schema.members() else {
            // A boolean, or a value that the document check will reject.
            return Ok(schema.text().into_owned());
        };
        let mut moved = Vec::new();
        for member in members {
            let name = member.name.as_str().ok_or(Unmovable(None))?;
            let value = member.value;
            if let Some(prevents) = one_of(&IDENTITY, &name) {
                return Err(Unmovable(Some(prevents)));
            }
            self.had_marks |= name == MARK;
            let text = match &*name {
                MARK if !self.keeps_marks => continue,
                // Only the dialect a document uses anyway. OBI-09 allows it, and it says nothing.
                "$schema" => match value.as_str().as_deref() {
                    Some(uri) if uri.strip_suffix('#').unwrap_or(uri) == DIALECT => continue,
                    _ => return Err(Unmovable(Some("$schema"))),
                },
                "$ref" => {
                    let reference = value.as_str().ok_or(Unmovable(None))?;
                    let moved = match reference.strip_prefix(self.from) {
                        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                            format!("{}{rest}", self.to)
                        }
                        _ => self.share(&reference).ok_or(Unmovable(Some("$ref")))?,
                    };
                    json::quote(&moved)
                }
                keyword => rewritten(keyword, value, |schema| self.schema(schema, depth + 1))?,
            };
            moved.push((name.into_owned(), text));
        }
        Ok(json::entries(&moved))
    }
}

/// Copy a schema whose own location changes from fragment `from` to fragment `to`. References into
/// the schema follow it. Marks are left behind.
///
/// # Errors
/// When a reference or identifier would change its meaning, or could.
pub fn transplant(schema: JsonRef<'_>, from: &str, to: &str) -> Result<Moved, Unmovable> {
    let mut mover = Mover { from, to, shared: None, keeps_marks: false, had_marks: false };
    let text = mover.schema(schema, 0)?;
    Ok(Moved { text, had_marks: mover.had_marks })
}

/// [`transplant`] for a schema of a document. References to entries of its `schemas` are rewritten
/// to `place`, and the names join `names`. The caller carries the entries. Marks stay where they
/// are with `keeps_marks`.
///
/// # Errors
/// As [`transplant`], which includes references to any other part of the document.
pub fn transplant_sharing(
    schema: JsonRef<'_>,
    from: &str,
    to: &str,
    place: &str,
    names: &mut Names,
    keeps_marks: bool,
) -> Result<Moved, Unmovable> {
    let shared = Some((place, names));
    let mut mover = Mover { from, to, shared, keeps_marks, had_marks: false };
    let text = mover.schema(schema, 0)?;
    Ok(Moved { text, had_marks: mover.had_marks })
}

/// Whether the schema is conformant at `operations/<key>/<slot>` of a document.
pub(crate) fn fits_document(version: &str, key: &str, slot: &str, schema: &str) -> bool {
    let operation = json::object([(slot, schema.to_owned())]);
    let document = json::object([
        ("openbindings", json::quote(version)),
        ("operations", json::object([(key, operation)])),
    ]);
    JsonValue::parse(document)
        .ok()
        .and_then(|value| Document::from_json(value).validate().ok()?.conformant())
        .is_some()
}

/// Whether the root says `"type": "<wanted>"` in so many words.
pub(crate) fn root_type_is(schema: JsonRef<'_>, wanted: &str) -> bool {
    schema.get("type").and_then(|kind| kind.as_str()).as_deref() == Some(wanted)
}

/// Every schema that a value has to satisfy as a whole: the stated one, what its `$ref` names
/// inside `document`, and the members of its `allOf`. A reference is followed once, so references
/// that come back end here. A document chooses how long a chain of names is, so this is a loop and
/// calls itself for none of them.
pub(crate) fn parts<'a>(document: JsonRef<'a>, schema: JsonRef<'a>) -> Vec<JsonRef<'a>> {
    let mut parts = vec![schema];
    let mut followed = BTreeSet::new();
    let mut next = 0;
    while let Some(part) = parts.get(next).copied() {
        next += 1;
        let pointer = part
            .get("$ref")
            .and_then(|reference| percent_decoded(reference.as_str()?.strip_prefix('#')?));
        if let Some(pointer) = pointer.filter(|pointer| !followed.contains(pointer)) {
            parts.extend(document.at(&pointer));
            followed.insert(pointer);
        }
        parts
            .extend(part.get("allOf").and_then(|members| members.elements()).into_iter().flatten());
    }
    parts
}

/// Whether the schema shows that every value has this type. A type that the root states itself
/// decides. Alternatives are not examined, which is a limit of this implementation.
pub(crate) fn shows_type(document: JsonRef<'_>, schema: JsonRef<'_>, wanted: &str) -> bool {
    match schema.get("type") {
        Some(_) => root_type_is(schema, wanted),
        None => parts(document, schema).into_iter().any(|part| root_type_is(part, wanted)),
    }
}

/// A mark that 2026-07-28 does not permit, so an HTTP client must leave the tool out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadMarks;

/// Every mark as a name and a pointer into the arguments. The places are those of draft-07 when the
/// schema names it, also the ones that it ignores, and otherwise those of 2020-12.
pub fn marks(input: JsonRef<'_>) -> Result<Vec<(String, String)>, BadMarks> {
    let mut found = Vec::new();
    find_marks(input, draft07::is_named(input), Some(String::new()), &mut found, 0)?;
    if distinct_without_case(found.iter().map(|(name, _)| &**name)) {
        Ok(found)
    } else {
        Err(BadMarks)
    }
}

/// `pointer` is `None` once anything other than `properties` led here.
fn find_marks(
    schema: JsonRef<'_>,
    is_draft_07: bool,
    pointer: Option<String>,
    found: &mut Vec<(String, String)>,
    depth: usize,
) -> Result<(), BadMarks> {
    let Some(members) = schema.members() else {
        return Ok(());
    };
    if depth > MAX_DEPTH {
        return Err(BadMarks);
    }
    if let Some(mark) = schema.get(MARK) {
        let name = mark.as_str().filter(|name| is_token(name)).ok_or(BadMarks)?;
        let pointer = pointer.clone().filter(|pointer| !pointer.is_empty()).ok_or(BadMarks)?;
        // A list of types is not accepted. Upstream names single types only.
        if !["string", "integer", "boolean"].iter().any(|kind| root_type_is(schema, kind)) {
            return Err(BadMarks);
        }
        found.push((name.into_owned(), pointer));
    }
    let has_places = draft07::has_places(schema);
    for member in members {
        let name = member.name.as_str().unwrap_or_default();
        let value = member.value;
        let place = if is_draft_07 { draft07::renamed(&name, has_places) } else { &*name };
        match holds(place) {
            Some(Holds::Schema) => find_marks(value, is_draft_07, None, found, depth + 1)?,
            Some(Holds::List) => {
                for item in value.elements().into_iter().flatten() {
                    find_marks(item, is_draft_07, None, found, depth + 1)?;
                }
            }
            Some(Holds::Map) => {
                for entry in value.members().into_iter().flatten() {
                    let next = match (&*name, &pointer, entry.name.as_str()) {
                        ("properties", Some(pointer), Some(property)) => {
                            Some(format!("{pointer}/{}", pointer_token(&property)))
                        }
                        _ => None,
                    };
                    find_marks(entry.value, is_draft_07, next, found, depth + 1)?;
                }
            }
            None => {}
        }
    }
    Ok(())
}

/// Whether a value is a JSON object.
pub(crate) fn is_object(value: JsonRef<'_>) -> bool {
    value.kind() == JsonKind::Object
}
