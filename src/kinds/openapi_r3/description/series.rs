//! Whether an OpenAPI 3.2 binding gives one value or a series. Its answer decides
//! that by its media type (OA32-034), and what the description declares says before
//! the call which answers there can be.
use super::bound;
use dynamic_openapi_client::Cancellation;
use openbindings::{Binding, JsonRef};

/// Whether a call can give several values. None where one value and a series are
/// both declared, or nothing is.
pub(crate) fn several_outputs(binding: &Binding) -> Option<bool> {
    let data = binding.data()?;
    if let Some(media) = data.get("responseMedia") {
        // The call fails with an answer of any other type (OA31-117).
        return is_series(&media.as_str()?);
    }
    let declared = plainly_declared(binding).or_else(|| declared(binding))?;
    decide(&declared)
}

/// The status of each response, and the media types that it declares.
type Declared = Vec<(String, Vec<String>)>;

fn decide(responses: &Declared) -> Option<bool> {
    let is_success = |status: &str| status.len() == 3 && status.starts_with('2');
    let mut successes = responses.iter().filter(|(status, _)| is_success(status));
    let mut media: Vec<_> = (successes.clone())
        // These have no content (OA31-119).
        .filter(|(status, _)| !matches!(&**status, "204" | "205"))
        .flat_map(|(_, media)| media)
        .collect();
    if media.is_empty() {
        let default = responses.iter().find(|(status, _)| status == "default");
        if successes.next().is_none() && default.is_none() {
            return None;
        }
        media.extend(default.into_iter().flat_map(|(_, media)| media));
    }
    let mut kinds = media.into_iter().map(|media| is_series(media));
    let Some(first) = kinds.next() else {
        return Some(false);
    };
    first.filter(|first| kinds.all(|other| other == Some(*first)))
}

/// Whether content of this type is read item by item. None for a range that has such
/// types and others.
fn is_series(media: &str) -> Option<bool> {
    let essence = super::forms::essence(media);
    match &*essence {
        "*/*" | "application/*" | "text/*" => None,
        "text/event-stream"
        | "application/jsonl"
        | "application/x-ndjson"
        | "application/json-seq" => Some(true),
        _ => Some(essence.ends_with("+json-seq")),
    }
}

/// What a description says that is embedded as an object, without a reference that
/// leads further than to its own components. Reading the whole description again takes
/// seconds for a large one.
fn plainly_declared(binding: &Binding) -> Option<Declared> {
    let data = binding.data()?;
    let source = binding.source();
    let document = source.value().at("/data/document")?;
    let item = document.get("paths")?.get(&data.get("path")?.as_str()?)?;
    let operation = match data.get("additionalMethod") {
        Some(token) => item.get("additionalOperations")?.get(&token.as_str()?)?,
        None => item.get(&data.get("method")?.as_str()?)?,
    };
    let refers = |it: JsonRef<'_>| it.get("$ref").is_some();
    if refers(item) || refers(operation) {
        return None;
    }
    let Some(responses) = operation.get("responses") else {
        return Some(Vec::new());
    };
    let own = |response: JsonRef<'_>| match response.get("$ref") {
        None => Some(media_of(response)),
        Some(to) => {
            let to = to.as_str()?;
            let name = to.strip_prefix("#/components/responses/")?;
            if name.contains(['/', '~', '%']) {
                return None;
            }
            let components = document.get("components")?;
            let named = components.get("responses")?.get(name)?;
            (!refers(named)).then(|| media_of(named))
        }
    };
    let responses = responses.members()?;
    let responses = responses.map(|it| Some((it.name.as_str()?.into_owned(), own(it.value)?)));
    responses.collect()
}
fn media_of(response: JsonRef<'_>) -> Vec<String> {
    let content = response.get("content").and_then(JsonRef::members);
    (content.into_iter().flatten())
        .filter_map(|it| Some(it.name.as_str()?.into_owned()))
        .collect()
}

fn declared(binding: &Binding) -> Option<Declared> {
    let (_, operation) = bound(binding)?;
    let described = operation.describe_for_negotiation(&Cancellation::default());
    let responses = described.ok()?.responses.into_iter();
    let responses = responses.map(|(status, response)| {
        let content = response.target.get("content");
        let members = content.as_ref().and_then(|content| content.members());
        let media = (members.into_iter().flatten()).map(|(media, _)| media.to_owned());
        (status, media.collect())
    });
    Some(responses.collect())
}

#[cfg(test)]
#[test]
fn what_is_declared_says_whether_a_call_gives_a_series() {
    use serde_json::{Value as Json, json};
    let says = |responses: &Json, media: Option<&str>, as_text: bool| {
        let mut document = json!({"openapi": "3.2.0", "info": {"title": "t", "version": "1"},
            "components": {"responses": {
                "feed": {"description": "d", "content": {"application/jsonl": {}}},
                "again": {"$ref": "#/components/responses/feed"}}},
            "paths": {"/log": {"get": {"responses": responses}}}});
        if as_text {
            document = document.to_string().into();
        }
        let mut data = json!({"path": "/log", "method": "get"});
        if let Some(media) = media {
            data["responseMedia"] = media.into();
        }
        let obi = json!({"openbindings": "0.2.0", "operations": {"log": {}},
            "sources": {"api": {"kind": "local.test", "data": {"document": document}}},
            "bindings": {"log.api": {"operation": "log", "source": "api", "data": data}}});
        let obi = openbindings::validate_document(obi.to_string())
            .unwrap()
            .conformant()
            .unwrap();
        several_outputs(&obi.binding("log.api").unwrap())
    };
    let with = |media: &[&str]| {
        let content: serde_json::Map<_, _> = media
            .iter()
            .map(|it| ((*it).to_owned(), json!({})))
            .collect();
        json!({"description": "d", "content": content})
    };
    let none = || json!({"description": "d"});
    let (json, events) = ("application/json", "text/event-stream");
    for (responses, media, expected) in [
        (json!({"200": with(&[json])}), None, Some(false)),
        (
            json!({"200": with(&["Text/Event-Stream; charset=utf-8"])}),
            None,
            Some(true),
        ),
        (
            json!({"200": with(&["application/geo+json-seq"])}),
            None,
            Some(true),
        ),
        (json!({"200": with(&[json, events])}), None, None),
        (
            json!({"200": with(&[json]), "2XX": with(&[events])}),
            None,
            None,
        ),
        (json!({"200": with(&["application/*"])}), None, None),
        (json!({"200": with(&["image/*"])}), None, Some(false)),
        // Any other answer than that one fails.
        (
            json!({"200": with(&[json, events])}),
            Some(events),
            Some(true),
        ),
        (
            json!({"200": with(&[json, events])}),
            Some(json),
            Some(false),
        ),
        // What an error looks like does not count, and neither does what has no content.
        (
            json!({"200": with(&[events]), "default": with(&[json])}),
            None,
            Some(true),
        ),
        (
            json!({"200": with(&[events]), "204": none(), "404": with(&[json])}),
            None,
            Some(true),
        ),
        (json!({"204": none()}), None, Some(false)),
        (json!({"default": with(&[events])}), None, Some(true)),
        (json!({"404": with(&[json])}), None, None),
        (json!({}), None, None),
        (
            json!({"200": {"$ref": "#/components/responses/feed"}}),
            None,
            Some(true),
        ),
        (
            json!({"200": {"$ref": "#/components/responses/again"}}),
            None,
            Some(true),
        ),
        (
            json!({"200": {"$ref": "https://docs.example/a.json#/feed"}}),
            None,
            None,
        ),
    ] {
        for as_text in [false, true] {
            let found = says(&responses, media, as_text);
            assert_eq!(found, expected, "{responses} {media:?} {as_text}");
        }
    }
}
