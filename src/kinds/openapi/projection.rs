use super::*;
use dynamic_openapi_client::{
    Operation, ParameterLocation,
    exact::Value,
    inspect::{EffectiveOperationDescription as Description, MediaDescription},
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[derive(PartialEq, Eq)]
pub(super) enum InputShape {
    Body,
    Path,
    Fields,
}

pub(super) fn shape(d: &Description) -> InputShape {
    if d.parameters.is_empty() && d.request_body.is_some() {
        InputShape::Body
    } else if d.request_body.is_none()
        && d.parameters.len() == 1
        && d.parameters[0].location() == ParameterLocation::Path
    {
        InputShape::Path
    } else {
        InputShape::Fields
    }
}

/// Finite representations whose declared bytes this kind can decode.
pub(super) fn media_essence(value: &str) -> Option<&str> {
    let mut parts = value.split(';');
    let essence = parts.next()?.trim();
    if let Some(parameter) = parts.next() {
        let (name, value) = parameter.split_once('=')?;
        let value = value.trim();
        let charset = value
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(value);
        if !name.trim().eq_ignore_ascii_case("charset")
            || !charset.eq_ignore_ascii_case("utf-8")
            || parts.next().is_some()
        {
            return None;
        }
    }
    if essence.eq_ignore_ascii_case("text/plain")
        || essence.eq_ignore_ascii_case("application/json")
    {
        return Some(essence);
    }
    let (top, sub) = essence.split_once('/')?;
    let (prefix, suffix) = sub.rsplit_once('+')?;
    let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'+-.^_`|~".contains(&b);
    (top.eq_ignore_ascii_case("application")
        && !prefix.is_empty()
        && prefix.bytes().all(token)
        && suffix.eq_ignore_ascii_case("json"))
    .then_some(essence)
}

pub(super) fn text_media(value: &str) -> bool {
    media_essence(value).is_some_and(|s| s.eq_ignore_ascii_case("text/plain"))
}

/// Named forms, whose fields the engine encodes from the input object.
pub(super) fn form_media(value: &str) -> bool {
    let essence = value.split(';').next().unwrap_or_default().trim();
    essence.eq_ignore_ascii_case("application/x-www-form-urlencoded")
        || essence.eq_ignore_ascii_case("multipart/form-data")
}

/// The Accept header: each representable response media type, once, in
/// declaration order. None when no response declares content.
pub(super) fn accept(d: &Description) -> Option<String> {
    let mut media: Vec<&str> = Vec::new();
    for m in d.responses.iter().flat_map(|r| &r.media) {
        if let Some(essence) = media_essence(&m.media_type)
            && !media.iter().any(|s| s.eq_ignore_ascii_case(essence))
        {
            media.push(essence);
        }
    }
    (!media.is_empty()).then(|| media.join(", "))
}

pub(super) fn request_media(d: &Description) -> Result<Option<&MediaDescription>> {
    d.request_body
        .as_ref()
        .map(|b| {
            b.media
                .iter()
                .find(|m| {
                    media_essence(&m.media_type)
                        .is_some_and(|s| s.eq_ignore_ascii_case("application/json"))
                })
                .or_else(|| {
                    b.media.iter().find(|m| {
                        media_essence(&m.media_type).is_some() || form_media(&m.media_type)
                    })
                })
                .ok_or(PROFILE)
        })
        .transpose()
}

pub(super) fn describe(op: &Operation) -> Result<Description> {
    if op.value().get("callbacks").is_some() {
        return Err(Problem(
            "example.openapi.callbacks",
            "Callbacks require a receiver.",
        ));
    }
    let d = op.describe().map_err(|_| PROFILE)?;
    request_media(&d)?;
    let complete = |value: &Value, count: usize| {
        value.get("content").map_or(count == 0, |content| {
            content.members().is_some_and(|items| items.len() == count)
        })
    };
    if d.request_body
        .as_ref()
        .is_some_and(|body| !complete(&body.declaration.target, body.media.len()))
        || d.responses
            .iter()
            .any(|r| !complete(&r.declaration.target, r.media.len()))
    {
        return Err(PROFILE);
    }
    // Media the kind cannot decode are left out beside a representable one.
    // A response that offers none of them could not yield its value.
    if d.responses.is_empty()
        || d.responses.iter().any(|r| {
            !r.media.is_empty()
                && !r
                    .media
                    .iter()
                    .any(|m| media_essence(&m.media_type).is_some())
        })
    {
        return Err(PROFILE);
    }
    let mut names = BTreeSet::new();
    if d.request_body.is_some() {
        names.insert("body");
    }
    if d.parameters.iter().any(|p| !names.insert(p.name())) {
        return Err(PROFILE);
    }
    super::context::supported(&d)?;
    Ok(d)
}

type Fields = BTreeMap<String, JsonValue>;

pub(super) const INVALID_SCHEMA: Problem = Problem(
    "example.openapi.invalid-schema",
    "The projected schema does not conform to JSON Schema 2020-12.",
);

/// Check the projected slots in isolation. Only destinations are needed here.
/// The catalog separately verifies each real component and its dependencies.
pub(super) fn validate_slots(operation: JsonValue, needs: &BTreeSet<String>) -> Result<()> {
    let names = needs
        .iter()
        .map(|name| (name, true))
        .collect::<BTreeMap<_, _>>();
    let root = object([
        ("openbindings", exact(&"0.2.0")?),
        ("operations", object([("probe", operation)])?),
        ("schemas", exact(&names)?),
    ])?;
    let proof = openbindings::Document::from_json(root)
        .validate_with_limits(openbindings::ValidationLimits {
            max_findings: 0,
            max_pointer_bytes: 0,
        })
        .map_err(|_| PROFILE)?;
    match proof.report().conclusion {
        openbindings::Conformance::Conformant => Ok(()),
        openbindings::Conformance::NonConformant => Err(INVALID_SCHEMA),
        openbindings::Conformance::Undetermined => Err(PROFILE),
    }
}

pub(super) struct Offer {
    pub input: JsonValue,
    pub output: Option<JsonValue>,
    pub needs: BTreeSet<String>,
    /// Source-puller losses: response media left out of the output.
    pub lossy: Vec<serde_json::Value>,
}
impl Offer {
    pub fn operation(&self) -> Result<JsonValue> {
        let mut slots = Fields::from([("input".into(), self.input.clone())]);
        if let Some(output) = &self.output {
            slots.insert("output".into(), output.clone());
        }
        exact(&slots)
    }
}

pub(super) fn offer(d: &Description) -> Result<Offer> {
    let mut needs = BTreeSet::new();
    let input = input_schema(d, &mut needs)?;
    let mut outputs: Vec<JsonValue> = Vec::new();
    let mut size: usize = input.bytes().len();
    let mut lossy = Vec::new();
    for response in &d.responses {
        let mut dropped = Vec::new();
        for media in &response.media {
            if media_essence(&media.media_type).is_none() {
                dropped.push(media.media_type.as_str());
                continue;
            }
            // Alternatives keep declaration order; one equal as JSON to an
            // earlier alternative is not repeated.
            let schema = media_schema(media, &mut needs)?;
            if !outputs.iter().any(|o| o.semantic_eq(&schema) == Some(true)) {
                size = size.saturating_add(schema.bytes().len());
                if size > MAX_BYTES {
                    return Err(CARRIER);
                }
                outputs.push(schema);
            }
        }
        if !dropped.is_empty() {
            lossy.push(json!({
                "reasonCode": "example.openapi.media",
                "message": "Response media this implementation cannot decode are left out of the output and not requested.",
                "details": {"status": response.status, "media": dropped}
            }));
        }
    }
    let output = match outputs.len() {
        0 => None,
        1 => outputs.pop(),
        _ => Some(object([("anyOf", exact(&outputs)?)])?),
    };
    let offer = Offer {
        input,
        output,
        needs,
        lossy,
    };
    validate_slots(offer.operation()?, &offer.needs)?;
    Ok(offer)
}

pub(super) fn input_schema(d: &Description, needs: &mut BTreeSet<String>) -> Result<JsonValue> {
    let media = request_media(d)?;
    let mut properties = Fields::new();
    let mut required = Vec::new();
    if let Some(m) = media {
        let schema = media_schema(m, needs)?;
        if shape(d) == InputShape::Body {
            return Ok(schema);
        }
        properties.insert("body".into(), schema);
        if d.request_body.as_ref().is_some_and(|b| b.required) {
            required.push("body");
        }
    }
    let mut bytes: usize = properties.values().map(|v| v.bytes().len()).sum();
    for p in &d.parameters {
        let schema = p
            .schema_description()
            .as_ref()
            .map(|s| schema_value(s, needs))
            .transpose()?
            .unwrap_or(exact(&true)?);
        if shape(d) == InputShape::Path {
            return Ok(schema);
        }
        bytes = bytes
            .saturating_add(schema.bytes().len())
            .saturating_add(p.name().len());
        if bytes > MAX_BYTES {
            return Err(CARRIER);
        }
        properties.insert(p.name().into(), schema);
        if p.required() {
            required.push(p.name());
        }
    }
    if properties.is_empty() {
        return exact(&json!({"type":"object","maxProperties":0}));
    }
    let mut fields = Fields::from([
        ("type".into(), exact(&"object")?),
        ("properties".into(), exact(&properties)?),
        ("additionalProperties".into(), exact(&false)?),
    ]);
    if !required.is_empty() {
        fields.insert("required".into(), exact(&required)?);
    }
    exact(&fields)
}

fn media_schema(media: &MediaDescription, needs: &mut BTreeSet<String>) -> Result<JsonValue> {
    let schema = media
        .schema
        .as_ref()
        .map(|s| schema_value(s, needs))
        .transpose()?;
    if text_media(&media.media_type) {
        let string = exact(&json!({"type":"string"}))?;
        return match schema {
            Some(s) => object([("allOf", exact(&[string, s])?)]),
            None => Ok(string),
        };
    }
    schema.map(Ok).unwrap_or_else(|| exact(&true))
}

fn schema_value(
    s: &dynamic_openapi_client::schema::SchemaDescription,
    needs: &mut BTreeSet<String>,
) -> Result<JsonValue> {
    use dynamic_openapi_client::schema::SchemaProfile;
    if !matches!(&s.profile, SchemaProfile::JsonSchema { dialect_uri } if dialect(dialect_uri)) {
        return Err(PROFILE);
    }
    relocate(&s.value, needs)
}

fn dialect(uri: &str) -> bool {
    matches!(
        uri,
        "https://json-schema.org/draft/2020-12/schema"
            | "https://spec.openapis.org/oas/3.1/dialect/base"
            | "https://spec.openapis.org/oas/3.1/dialect/2024-11-10"
    )
}

// The engine caps authored nesting before this schema walk. Relocate only at
// subschema positions. A "$ref" in a const, example or annotation is data.
pub(super) fn relocate(schema: &Value, needs: &mut BTreeSet<String>) -> Result<JsonValue> {
    if schema.as_bool().is_some() {
        return JsonValue::parse(schema.raw()).map_err(|_| PROFILE);
    }
    let mut out = Fields::new();
    for (k, v) in schema.members().ok_or(PROFILE)? {
        let field = match k {
            "$ref" => {
                let name = v
                    .as_str()
                    .and_then(|r| r.strip_prefix("#/components/schemas/"))
                    .filter(|name| component_name(name))
                    .ok_or(PROFILE)?;
                needs.insert(name.to_owned());
                exact(&format!("#/schemas/{name}"))?
            }
            "$id" | "$dynamicRef" | "$anchor" | "$dynamicAnchor" | "$vocabulary" => {
                return Err(PROFILE);
            }
            "$schema" if v.as_str().is_some_and(dialect) => continue,
            "$schema" => return Err(PROFILE),
            "properties" | "patternProperties" | "$defs" | "definitions" | "dependentSchemas"
            | "dependencies" => {
                let mut map = Fields::new();
                for (name, child) in v.members().ok_or(PROFILE)? {
                    let projected = if k == "dependencies" && child.elements().is_some() {
                        JsonValue::parse(child.raw()).map_err(|_| PROFILE)?
                    } else {
                        relocate(&child, needs)?
                    };
                    map.insert(name.into(), projected);
                }
                exact(&map)?
            }
            "allOf" | "anyOf" | "oneOf" | "prefixItems" => {
                let array = v
                    .elements()
                    .ok_or(PROFILE)?
                    .map(|c| relocate(&c, needs))
                    .collect::<Result<Vec<_>>>()?;
                exact(&array)?
            }
            "items"
            | "contains"
            | "additionalProperties"
            | "unevaluatedProperties"
            | "unevaluatedItems"
            | "not"
            | "if"
            | "then"
            | "else"
            | "propertyNames"
            | "contentSchema" => relocate(&v, needs)?,
            _ => JsonValue::parse(v.raw()).map_err(|_| PROFILE)?,
        };
        out.insert(k.into(), field);
    }
    exact(&out)
}

pub(super) fn component_name(name: &str) -> bool {
    openbindings::is_valid_name(name)
}
