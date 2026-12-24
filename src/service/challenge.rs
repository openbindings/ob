//! What a challenge's schema asks for, read as ob answers it (C1): values
//! the schema fixes, objects ob walks member by member with any titled
//! alternatives beside them, and values asked for whole. The schema is
//! ordinary JSON Schema; a part ob does not read here is still checked,
//! since every answer is judged against the schema itself.
use openbindings::JsonRef;
use std::borrow::Cow;

/// What one place in a challenge's schema asks for.
pub(super) enum Shape<'a> {
    /// The one value the schema allows there, as JSON text: a `const`, an
    /// `enum` of one value, or an array of exactly the distinct values its
    /// items' `enum` lists, in that order, as the kinds' exact `security`
    /// sets are. ob supplies it without asking.
    Fixed(String),
    /// An object whose members the schema names, asked for one by one.
    Object(Level<'a>),
    /// A value asked for whole.
    Whole,
}
/// What the schema at `at`, a JSON Pointer into the challenge's schema
/// `root`, asks for.
pub(super) fn shape<'a>(root: JsonRef<'a>, schema: JsonRef<'a>, at: &str) -> Shape<'a> {
    if let Some(fixed) = fixed(schema) {
        return Shape::Fixed(fixed);
    }
    let walked = schema.get("properties").is_some() || alternatives(schema).is_some();
    match Level::of(root, schema, at.to_owned()).filter(|_| walked) {
        Some(level) => Shape::Object(level),
        None => Shape::Whole,
    }
}
/// The one value a schema allows, as JSON text, where it says so plainly.
fn fixed(schema: JsonRef<'_>) -> Option<String> {
    if let Some(value) = schema.get("const") {
        return Some(value.text().into_owned());
    }
    if let Some(values) = schema.get("enum").and_then(JsonRef::elements)
        && values.len() == 1
    {
        return values.into_iter().next().map(|v| v.text().into_owned());
    }
    // An exact set: as many distinct items as the items' enum lists, so
    // every listed value, each once. A list that repeats a value allows no
    // array at all, which the schema's own check of the answer finds.
    if schema.get("type")?.as_str()? != "array"
        || schema.get("uniqueItems")?.as_bool() != Some(true)
    {
        return None;
    }
    let values = schema.get("items")?.get("enum")?;
    let n = values.elements()?.len();
    let count = |keyword| schema.get(keyword)?.text().parse::<usize>().ok();
    (n > 0 && count("minItems")? == n && count("maxItems")? == n)
        .then(|| values.text().into_owned())
}
/// Whether the schema leaves nothing to choose: it fixes the value, or
/// every member of the object it describes.
pub(super) fn settled(schema: JsonRef<'_>) -> bool {
    fixed(schema).is_some()
        || schema
            .get("properties")
            .and_then(|properties| properties.members())
            .is_some_and(|members| members.into_iter().all(|m| settled(m.value)))
}
/// The alternatives a schema offers, with their keyword.
pub(super) fn alternatives(schema: JsonRef<'_>) -> Option<(&'static str, JsonRef<'_>)> {
    ["oneOf", "anyOf"]
        .into_iter()
        .find_map(|k| schema.get(k).map(|v| (k, v)))
        .filter(|(_, v)| v.elements().is_some())
}
/// One object of a challenge's schema: the members its `properties` name,
/// beside those of each alternative chosen of its `oneOf` or `anyOf`.
#[derive(Clone)]
pub(super) struct Level<'a> {
    /// Each member's name, and each place in the schema that declares it,
    /// its JSON Pointer with its schema: more than one when a chosen
    /// alternative declares a member the object beside it declares too.
    pub members: Vec<(&'a str, Vec<(String, JsonRef<'a>)>)>,
    /// The names of the members it requires.
    pub required: Vec<Cow<'a, str>>,
    /// The alternatives left to choose: the place of their keyword, and
    /// each alternative's schema.
    pub choice: Option<(String, Vec<JsonRef<'a>>)>,
    /// Where a whole value of the object is checked: its outermost schema,
    /// whose alternatives the check then judges too.
    pub at: String,
    /// Whether one of its schemas closes it to members it does not name,
    /// so a value of it is one whole (C2).
    pub closed: bool,
    /// Whether one of its schemas marks the whole object secret, or holds a
    /// secret in a part ob does not walk, such as an `allOf`: every value
    /// asked for in it is then typed without echo.
    pub secret: bool,
    /// The title of the alternative chosen last, or of the object.
    pub title: Option<Cow<'a, str>>,
}
impl<'a> Level<'a> {
    /// The object the schema at `at` describes; None when it is not one ob
    /// walks: it allows a value other than an object, or names a member in
    /// a way Rust text cannot spell.
    fn of(root: JsonRef<'a>, schema: JsonRef<'a>, at: String) -> Option<Self> {
        if schema
            .get("type")
            .is_some_and(|t| t.as_str().as_deref() != Some("object"))
            || schema.get("enum").is_some()
            || schema.members().is_none()
        {
            return None;
        }
        let mut members: Vec<(&'a str, Vec<(String, JsonRef<'a>)>)> = Vec::new();
        for m in schema
            .get("properties")
            .and_then(JsonRef::members)
            .into_iter()
            .flatten()
        {
            // A member name is never byte-backed, so it borrows the schema.
            let Cow::Borrowed(name) = m.name.as_str()? else {
                return None;
            };
            let place = (format!("{at}/properties/{}", token(name)), m.value);
            match members.iter_mut().find(|(n, _)| *n == name) {
                Some((_, places)) => places.push(place),
                None => members.push((name, vec![place])),
            }
        }
        let required = (schema.get("required").and_then(JsonRef::elements))
            .into_iter()
            .flatten()
            .filter_map(JsonRef::as_str)
            .collect();
        let choice = alternatives(schema).map(|(keyword, branches)| {
            let branches = branches.elements().into_iter().flatten().collect();
            (format!("{at}/{keyword}"), branches)
        });
        let closed = ["additionalProperties", "unevaluatedProperties"]
            .iter()
            .any(|k| schema.get(k).and_then(JsonRef::as_bool) == Some(false));
        Some(Self {
            members,
            required,
            choice,
            at,
            closed,
            secret: secret_beside(root, schema),
            title: schema.get("title").and_then(JsonRef::as_str),
        })
    }
    /// The object with the alternative `branch`, at `place`, chosen: its
    /// members and requirements added to the object's, and its own
    /// alternatives left to choose. None when it is not an object ob walks.
    pub fn with(&self, root: JsonRef<'a>, branch: JsonRef<'a>, place: String) -> Option<Self> {
        let chosen = Self::of(root, branch, place)?;
        let mut members = self.members.clone();
        for (name, places) in chosen.members {
            match members.iter_mut().find(|(n, _)| *n == name) {
                Some((_, held)) => held.extend(places),
                None => members.push((name, places)),
            }
        }
        let mut required = self.required.clone();
        required.extend(
            chosen
                .required
                .into_iter()
                .filter(|r| !self.required.contains(r)),
        );
        Some(Self {
            members,
            required,
            choice: chosen.choice,
            at: self.at.clone(),
            closed: self.closed || chosen.closed,
            secret: self.secret || chosen.secret,
            title: chosen.title.or_else(|| self.title.clone()),
        })
    }
}
/// The members of the object `level` describes that name one value, each
/// group in the order the object declares them, the preferred name first:
/// from each part of the object's `allOf` that is only an `anyOf` whose
/// alternatives each only require one member, where each member is declared
/// once, the same way, and not required otherwise. Such a schema alone says
/// only that one of them is needed: they are aliases only where the kind
/// says its challenges name a value so.
pub(super) fn aliases<'a>(root: JsonRef<'a>, level: &Level<'a>) -> Vec<Vec<&'a str>> {
    let Some(schema) = level.at.parse().ok().and_then(|at| root.at_pointer(&at)) else {
        return Vec::new();
    };
    let declared = |name: &'a str| {
        let i = level.members.iter().position(|(n, _)| *n == name)?;
        match &level.members[i].1[..] {
            [(_, spec)] if !level.required.contains(&Cow::Borrowed(name)) => Some((i, *spec)),
            _ => None,
        }
    };
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let parts = schema.get("allOf").and_then(JsonRef::elements);
    for part in parts.into_iter().flatten() {
        let Some(branches) = only(part, "anyOf").and_then(JsonRef::elements) else {
            continue;
        };
        let group: Option<Vec<_>> = branches
            .map(|branch| sole_required(branch).and_then(declared))
            .collect();
        let Some(mut group) = group else { continue };
        group.sort_by_key(|(i, _)| *i);
        let Some(&(_, first)) = group.first() else {
            continue;
        };
        let first = first.to_owned();
        let same = |spec: JsonRef<'a>| spec.to_owned().semantic_eq(&first) == Some(true);
        if group.len() < 2
            || group.windows(2).any(|w| w[0].0 == w[1].0)
            || !group.iter().all(|&(_, spec)| same(spec))
            || (groups.iter().flatten()).any(|i| group.iter().any(|(j, _)| i == j))
        {
            continue;
        }
        groups.push(group.into_iter().map(|(i, _)| i).collect());
    }
    (groups.into_iter())
        .map(|group| group.into_iter().map(|i| level.members[i].0).collect())
        .collect()
}
/// The value of `keyword` in a schema that has no other.
fn only<'a>(schema: JsonRef<'a>, keyword: &str) -> Option<JsonRef<'a>> {
    let mut members = schema.members()?;
    let member = members.next()?;
    (member.name.as_str().as_deref() == Some(keyword) && members.next().is_none())
        .then_some(member.value)
}
/// The one member a schema that only requires one requires, where its name
/// is borrowed from the schema; an owned one names no alias.
fn sole_required(schema: JsonRef<'_>) -> Option<&str> {
    let mut names = only(schema, "required")?.elements()?;
    let Cow::Borrowed(name) = names.next()?.as_str()? else {
        return None;
    };
    names.next().is_none().then_some(name)
}
/// Whether the schema of an object marks the object secret, or holds a
/// secret beside the parts ob walks (its properties and alternatives),
/// such as in an `allOf` that marks a member it names `writeOnly`.
fn secret_beside(root: JsonRef<'_>, schema: JsonRef<'_>) -> bool {
    let walked = alternatives(schema).map(|(keyword, _)| keyword);
    schema
        .members()
        .into_iter()
        .flatten()
        .any(|m| match m.name.as_str().as_deref() {
            Some("writeOnly") => m.value.as_bool() == Some(true),
            Some("oauth2") => true,
            Some(
                "properties" | "required" | "type" | "title" | "description" | "$defs"
                | "definitions",
            ) => false,
            Some(keyword) if Some(keyword) == walked => false,
            _ => secret(root, m.value),
        })
}
/// Whether a value of this schema is a secret, or holds one: the schema, or
/// any schema within it, is `writeOnly`, or carries the context
/// interface's `oauth2` annotation, which marks an access token. A
/// reference is followed within the challenge's schema, and one ob cannot
/// follow there is taken to be a secret.
pub(super) fn secret(root: JsonRef<'_>, schema: JsonRef<'_>) -> bool {
    let mut followed = Vec::new();
    let mut pending = vec![schema];
    let mut budget = 4096usize;
    while let Some(value) = pending.pop() {
        let Some(left) = budget.checked_sub(1) else {
            return true;
        };
        budget = left;
        if let Some(members) = value.members() {
            for m in members {
                match m.name.as_str().as_deref() {
                    Some("writeOnly") if m.value.as_bool() == Some(true) => return true,
                    Some("oauth2") if m.value.members().is_some() => return true,
                    Some("$ref" | "$dynamicRef") => {
                        let Some(target) = m.value.as_str().and_then(|r| within(root, &r)) else {
                            return true;
                        };
                        if !followed.contains(&m.value.text()) {
                            followed.push(m.value.text());
                            pending.push(target);
                        }
                    }
                    // A value a schema compares to, not a schema.
                    Some("const" | "enum" | "default" | "examples") => {}
                    _ => pending.push(m.value),
                }
            }
        } else if let Some(elements) = value.elements() {
            pending.extend(elements);
        }
    }
    false
}
/// The value a reference `#` with a JSON Pointer identifies in `root`.
pub(super) fn within<'a>(root: JsonRef<'a>, reference: &str) -> Option<JsonRef<'a>> {
    let pointer = percent_encoding::percent_decode_str(reference.strip_prefix('#')?)
        .decode_utf8()
        .ok()?;
    root.at_pointer(&pointer.parse().ok()?)
}
/// A JSON Pointer reference token (RFC 6901).
pub(super) fn token(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbindings::JsonValue;

    fn fixed_of(schema: &str) -> Option<String> {
        fixed(JsonValue::parse(schema).unwrap().view())
    }
    /// A constant, an enum of one value and an exact set are fixed; a set
    /// to choose from, or one that need not hold every value, is not.
    #[test]
    fn a_value_the_schema_allows_alone_is_fixed() {
        for (schema, value) in [
            (
                r#"{"const":{"url":"https://a.test"}}"#,
                Some(r#"{"url":"https://a.test"}"#),
            ),
            (r#"{"const":[]}"#, Some("[]")),
            (r#"{"enum":["eu"]}"#, Some(r#""eu""#)),
            (
                r#"{"type":"array","uniqueItems":true,"minItems":2,"maxItems":2,"items":{"enum":["a","b"]}}"#,
                Some(r#"["a","b"]"#),
            ),
            (
                r#"{"type":"array","uniqueItems":true,"minItems":1,"maxItems":1,"items":{"enum":["a","b"]}}"#,
                None,
            ),
            (
                r#"{"type":"array","minItems":1,"maxItems":1,"items":{"enum":["a"]}}"#,
                None,
            ),
            (r#"{"enum":["eu","us"]}"#, None),
            (r#"{"type":"string"}"#, None),
        ] {
            assert_eq!(fixed_of(schema).as_deref(), value, "{schema}");
        }
    }
    /// A secret is marked anywhere in a value's schema, through a reference
    /// within the challenge, or in a reference ob cannot follow.
    #[test]
    fn a_secret_is_found_at_any_depth() {
        let root = JsonValue::parse(
            r##"{"$defs":{"pin":{"type":"string","writeOnly":true},"plain":{"type":"string"}},"properties":{
                "a":{"type":"object","properties":{"b":{"writeOnly":true}}},
                "c":{"$ref":"#/$defs/pin"},
                "d":{"$ref":"#/$defs/plain"},
                "e":{"$ref":"https://elsewhere.test/schema"},
                "f":{"type":"string","oauth2":{"tokenUrl":"https://auth.test/token"}},
                "g":{"type":"string","const":{"writeOnly":true}}
            }}"##,
        )
        .unwrap();
        let view = root.view();
        let of = |name: &str| secret(view, view.get("properties").unwrap().get(name).unwrap());
        assert_eq!(
            ["a", "c", "d", "e", "f", "g"].map(of),
            [true, true, false, true, true, false]
        );
    }
    /// Only a part of `allOf` that only requires one of several members,
    /// declared alike and not required otherwise, groups them, in the order
    /// the object declares them; any other condition groups none.
    #[test]
    fn aliases_are_members_declared_alike_of_which_only_one_is_required() {
        let of = |schema: &str| {
            let root = JsonValue::parse(schema).unwrap();
            let view = root.view();
            let level = Level::of(view, view, String::new()).unwrap();
            (aliases(view, &level).into_iter())
                .map(|group| group.into_iter().map(str::to_owned).collect::<Vec<_>>())
                .collect::<Vec<_>>()
        };
        let object = |properties: &str, required: &str, any: &str| {
            format!(
                r#"{{"type":"object","properties":{properties},"required":{required},"allOf":[{{"anyOf":{any}}}]}}"#
            )
        };
        let token =
            r#"{"type":"string","writeOnly":true,"description":"Token","oauth2":{"scopes":{}}}"#;
        let both = format!(r#"{{"zebra":{token},"login":{token}}}"#);
        let either = r#"[{"required":["login"]},{"required":["zebra"]}]"#;
        assert_eq!(of(&object(&both, "[]", either)), [["zebra", "login"]]);
        let plain = r#"{"type":"string"}"#;
        for schema in [
            // Distinct credentials, or one the object requires anyway.
            object(
                &format!(r#"{{"zebra":{token},"login":{plain}}}"#),
                "[]",
                either,
            ),
            object(&both, r#"["login"]"#, either),
            // An alternative that requires more, or says more.
            object(
                &both,
                "[]",
                r#"[{"required":["login","zebra"]},{"required":["zebra"]}]"#,
            ),
            object(
                &both,
                "[]",
                r#"[{"required":["login"],"title":"Login"},{"required":["zebra"]}]"#,
            ),
            // A member the object does not declare, or only one member.
            object(
                &both,
                "[]",
                r#"[{"required":["login"]},{"required":["key"]}]"#,
            ),
            object(&both, "[]", r#"[{"required":["login"]}]"#),
            // The object's own alternatives, or a part that says more.
            format!(r#"{{"properties":{both},"anyOf":{either}}}"#),
            format!(r#"{{"properties":{both},"allOf":[{{"anyOf":{either},"minProperties":1}}]}}"#),
        ] {
            assert!(of(&schema).is_empty(), "{schema}");
        }
    }
}
