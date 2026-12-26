//! The form of a Swagger 2.0 operation, and which of its two media types an
//! author names. A file goes as a file only in `multipart/form-data`. In
//! URL-encoded content its Base64 text is an ordinary field (OA20-029).
use super::{OpenApi, ReferenceKind, Value, bound, swagger};
use crate::text;
use dynamic_openapi_client::Operation;
use openbindings::Binding;
use std::collections::BTreeMap;

pub(crate) const URL_ENCODED: &str = "application/x-www-form-urlencoded";
pub(crate) const MULTIPART: &str = "multipart/form-data";

/// Whether the form of `binding`'s operation has a file, when its description
/// lets the form go as either type.
pub(crate) fn open_form_has_file(binding: &Binding) -> Option<bool> {
    let (description, operation) = bound(binding)?;
    let fields = fields(&description, &operation)?;
    takes_multipart(&description, &operation).then(|| fields.values().any(|file| *file))
}

/// A file a call of `binding` can send as text, though the service also takes
/// the form with the file itself.
pub(crate) fn file_as_text(binding: &Binding) -> Option<String> {
    let data = binding.data()?;
    if essence(&data.get("media")?.as_str()?) != URL_ENCODED {
        return None;
    }
    let (description, operation) = bound(binding)?;
    let fields = fields(&description, &operation)?;
    if !takes_multipart(&description, &operation) {
        return None;
    }
    // Without a map, the input can hold every field.
    let map = data.get("input").map(|input| input.get("formData"));
    let sent = |name: &str| map.is_none_or(|map| map.is_some_and(|map| map.get(name).is_some()));
    let files: Vec<_> = fields
        .iter()
        .filter(|(name, file)| **file && sent(name))
        .map(|(name, _)| text::quoted(name))
        .collect();
    let named = text::series(&files, "and");
    let what = match files.len() {
        0 => return None,
        1 => format!("the file {named} goes as Base64 text in an ordinary form field"),
        _ => format!("the files {named} go as Base64 text in ordinary form fields"),
    };
    Some(format!(
        "{what}, since the binding's media names {URL_ENCODED}. The service also takes {MULTIPART}, which sends a file as a file"
    ))
}

/// The effective `formData` parameters by name, and whether each is a file.
fn fields(description: &OpenApi, operation: &Operation) -> Option<BTreeMap<String, bool>> {
    if !swagger(description) {
        return None;
    }
    let declared = operation.inspect();
    let mut fields = BTreeMap::new();
    // The operation's own parameter replaces the path's of the same name.
    for list in [declared.path_parameters, declared.parameters] {
        for entry in list.iter().filter_map(Value::elements).flatten() {
            let Some(parameter) = resolved(description, &entry) else {
                continue;
            };
            let is = |member: &str, value: &str| {
                parameter
                    .get(member)
                    .is_some_and(|v| v.as_str() == Some(value))
            };
            if is("in", "formData")
                && let Some(name) = parameter.get("name")
                && let Some(name) = name.as_str()
            {
                fields.insert(name.to_owned(), is("type", "file"));
            }
        }
    }
    (!fields.is_empty()).then_some(fields)
}

fn resolved(description: &OpenApi, entry: &Value) -> Option<Value> {
    if entry.get("$ref").is_none() {
        return Some(entry.clone());
    }
    let id = entry.source_context().id;
    let resource = description
        .resources()
        .find(|resource| resource.root().source_context().id == id)?;
    let site = resource
        .protocol_at(&entry.location().pointer, ReferenceKind::Parameter)
        .ok()?;
    Some(description.resolve_protocol(&site).ok()?.target)
}

/// Whether the effective `consumes` admits multipart content, as it does when
/// it lists nothing.
fn takes_multipart(description: &OpenApi, operation: &Operation) -> bool {
    let consumes =
        (operation.value().get("consumes")).or_else(|| description.root().get("consumes"));
    let listed: Vec<_> = (consumes.as_ref().and_then(Value::elements))
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.as_str().map(essence))
        .collect();
    listed.is_empty()
        || (listed.iter()).any(|media| [MULTIPART, "multipart/*", "*/*"].contains(&media.as_str()))
}

/// A media type without its parameters, in lower case.
pub(super) fn essence(media: &str) -> String {
    let essence = media.split(';').next().unwrap_or_default();
    essence.trim().to_ascii_lowercase()
}

#[cfg(test)]
#[test]
fn a_file_is_text_only_where_media_names_the_url_encoded_type_and_multipart_is_open() {
    use serde_json::{Value as Json, json};
    let note = |consumes: Option<Json>, own: Json, mut data: Json| {
        let mut document = json!({"swagger":"2.0","info":{"title":"t","version":"1"},
            "host":"kiln.example","parameters":{"scan":{"in":"formData","name":"scan","type":"file"}},
            "paths":{"/jars":{"parameters":[{"$ref":"#/parameters/scan"}],"post":{
                "parameters":own,"responses":{"204":{"description":"Stored"}}}}}});
        if let Some(consumes) = consumes {
            document["consumes"] = consumes;
        }
        data["path"] = json!("/jars");
        data["method"] = json!("post");
        let obi = json!({"openbindings":"0.2.0","operations":{"add":{}},
            "sources":{"kiln":{"kind":"local.test","data":{"document":document}}},
            "bindings":{"add.kiln":{"operation":"add","source":"kiln","data":data}}});
        let obi = openbindings::validate_document(obi.to_string())
            .unwrap()
            .conformant()
            .unwrap();
        file_as_text(&obi.binding("add.kiln").unwrap())
    };
    let both = || Some(json!([URL_ENCODED, MULTIPART]));
    let text = json!([{"in":"formData","name":"glaze","type":"string"}]);
    let named = || json!({"media":URL_ENCODED});
    let mapped = |field: &str| json!({"media":URL_ENCODED,"input":{"formData":{(field):"value"}}});

    let said = note(both(), text.clone(), named()).unwrap();
    assert!(
        said.starts_with("the file \"scan\" goes as Base64 text"),
        "{said}"
    );
    assert!(note(None, text.clone(), named()).is_some());
    assert!(note(Some(json!(["*/*"])), text.clone(), named()).is_some());
    assert!(note(both(), text.clone(), mapped("scan")).is_some());
    let other_case = json!({"media":"Application/X-WWW-Form-Urlencoded; charset=utf-8"});
    assert!(note(both(), text.clone(), other_case).is_some());

    // Only the URL-encoded type is offered, so there is no other choice.
    assert_eq!(
        note(Some(json!([URL_ENCODED])), text.clone(), named()),
        None
    );
    assert_eq!(note(both(), text.clone(), mapped("glaze")), None);
    assert_eq!(note(both(), text.clone(), json!({"media":MULTIPART})), None);
    assert_eq!(note(both(), text, json!({})), None);
    let replaced = json!([{"in":"formData","name":"scan","type":"string"}]);
    assert_eq!(note(both(), replaced, named()), None);
}
