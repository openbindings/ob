//! Whether an OpenAPI binding gives one value or a series. Its answer decides that by
//! its media type (OA32-034, and OA31-137 before 3.2), and what the description
//! declares says before the call which answers there can be.
use super::bound;
use dynamic_openapi_client::{Cancellation, exact::Value, inspect::Edition};
use openbindings::{Binding, JsonRef};

/// Whether a call gives a series. None where the answer decides between that and one
/// value, or nothing is declared.
pub(crate) fn several_outputs(edition: Edition, binding: &Binding) -> Option<bool> {
    let data = binding.data()?;
    let records = data.get("responseRecords").is_some();
    // No content comes with an answer to HEAD (OA31-119).
    let head = data.get("method").and_then(JsonRef::as_str).as_deref() == Some("head");
    if head || edition != Edition::OpenApi32 && !records {
        return Some(false);
    }
    let series = match data.get("responseMedia") {
        // The call fails with a success of any other type (OA31-117).
        Some(_) if edition == Edition::Swagger20 => {
            let responses = declared(edition, binding)?;
            decide(edition, &responses, records)
        }
        Some(media) => is_series(edition, &media.as_str()?),
        None => {
            let plain = (edition != Edition::Swagger20).then(|| plainly_declared(binding));
            let declared = plain.flatten().or_else(|| declared(edition, binding))?;
            decide(edition, &declared, records)
        }
    };
    // What `failure` reads gives one value, whatever a success gives (OA31-046).
    series.filter(|series| !series || data.get("failure").is_none())
}

/// The status of each response, and the media types that it declares.
type Declared = Vec<(String, Vec<String>)>;

fn decide(edition: Edition, responses: &Declared, records: bool) -> Option<bool> {
    let named = |name: &str| responses.iter().find(|(status, _)| status == name);
    // The code itself comes before its range, and `default` covers the rest (OA31-105).
    let answers = (200..300).filter_map(|status: u16| {
        let answer = named(&status.to_string()).or_else(|| named("2XX"));
        Some((status, &answer.or_else(|| named("default"))?.1))
    });
    let mut answers = answers.peekable();
    answers.peek()?;
    let mut kinds = answers
        // These have no content (OA31-119).
        .filter(|(status, _)| !matches!(status, 204 | 205))
        .flat_map(|(_, media)| media)
        .map(|media| is_series(edition, media));
    let Some(first) = kinds.next() else {
        // Whoever asks for records expects content that is not declared.
        return (!records).then_some(false);
    };
    first.filter(|first| kinds.all(|other| other == Some(*first)))
}

/// Whether content of this type is read item by item. None for a range that has such
/// types and others.
fn is_series(edition: Edition, media: &str) -> Option<bool> {
    let essence = super::forms::essence(media);
    match &*essence {
        // Even a range such as model/* can contain a +json-seq
        // subtype and an ordinary value. The received subtype decides.
        range if range.ends_with("/*") => None,
        "multipart/mixed" if edition == Edition::OpenApi32 => Some(true),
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

fn declared(edition: Edition, binding: &Binding) -> Option<Declared> {
    let (description, operation) = bound(binding)?;
    let described = operation.describe_for_negotiation(&Cancellation::default());
    let responses = described.ok()?.responses.into_iter();
    if edition == Edition::Swagger20 {
        // One list for all that has a schema, but a file is one value (OA20-041, OA20-042).
        let produces = operation.value().get("produces");
        let produces = produces.or_else(|| description.root().get("produces"));
        let listed = produces.as_ref().and_then(Value::elements);
        let listed: Vec<String> = (listed.into_iter().flatten())
            .filter_map(|media| Some(media.as_str()?.to_owned()))
            .collect();
        let data = binding.data()?;
        let selected = data.get("responseMedia").and_then(JsonRef::as_str);
        let responses = responses.map(|(status, response)| {
            let file = openbindings_openapi::swagger_file_response(
                &description,
                &response.target,
                &Cancellation::default(),
            )
            .ok()?;
            let media = if file {
                vec!["application/octet-stream".into()]
            } else if let Some(media) = selected.as_deref() {
                vec![media.to_owned()]
            } else if response.target.get("schema").is_none() {
                vec![]
            } else {
                listed.clone()
            };
            Some((status, media))
        });
        return responses.collect();
    }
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
    let says = |edition, responses: &Json, more: &Json, as_text: bool| {
        let mut document = json!({"openapi": "3.2.0", "info": {"title": "t", "version": "1"},
            "components": {"responses": {
                "feed": {"description": "d", "content": {"application/jsonl": {}}},
                "again": {"$ref": "#/components/responses/feed"}}},
            "paths": {"/log": {"get": {"responses": responses}, "head": {"responses": responses}}}});
        match edition {
            Edition::Swagger20 => {
                document = json!({"swagger": "2.0", "info": {"title": "t", "version": "1"},
                    "paths": {"/log": {"get": {"responses": responses}}}});
                document["definitions"] = json!({"download":{"type":"file"}});
                if let Some(produces) = more.get("produces") {
                    document["produces"] = produces.clone();
                }
            }
            Edition::OpenApi30 => document["openapi"] = "3.0.4".into(),
            Edition::OpenApi31 => document["openapi"] = "3.1.2".into(),
            _ => {}
        }
        if as_text {
            document = document.to_string().into();
        }
        let mut data = json!({"path": "/log", "method": "get"});
        for (name, value) in more.as_object().unwrap() {
            data[name] = value.clone();
        }
        let obi = json!({"openbindings": "0.2.0", "operations": {"log": {}},
            "sources": {"api": {"kind": "local.test", "data": {"document": document}}},
            "bindings": {"log.api": {"operation": "log", "source": "api", "data": data}}});
        let obi = openbindings::validate_document(obi.to_string())
            .unwrap()
            .conformant()
            .unwrap();
        several_outputs(edition, &obi.binding("log.api").unwrap())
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
            json!({"200":with(&["Multipart/Mixed; boundary=z"])}),
            None,
            Some(true),
        ),
        (json!({"200":with(&["multipart/*"])}), None, None),
        (json!({"200":with(&["multipart/mixed",json])}), None, None),
        (
            json!({"200":with(&["multipart/mixed",json])}),
            Some("multipart/mixed"),
            Some(true),
        ),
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
        (json!({"200": with(&["image/*"])}), None, None),
        (json!({"200": with(&["model/*"])}), None, None),
        (
            json!({"200": with(&["model/example+json-seq"])}),
            None,
            Some(true),
        ),
        (
            json!({"200": with(&["model/example+json"])}),
            None,
            Some(false),
        ),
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
        // `default` also covers a 201, and `2XX` leaves it only errors.
        (
            json!({"200": with(&[events]), "default": with(&[json])}),
            None,
            None,
        ),
        (
            json!({"200": with(&[json]), "default": with(&[events])}),
            None,
            None,
        ),
        (
            json!({"200": with(&[events]), "2XX": with(&[events]), "default": with(&[json])}),
            None,
            Some(true),
        ),
        (
            json!({"200": with(&[json]), "2XX": with(&[json]), "default": with(&[events])}),
            None,
            Some(false),
        ),
        (
            json!({"200": with(&[events]), "default": with(&[json])}),
            Some(events),
            Some(true),
        ),
        // What has no content does not count, and neither does another error.
        (
            json!({"200": with(&[events]), "default": none()}),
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
            let more = media.map_or(json!({}), |it| json!({"responseMedia": it}));
            let found = says(Edition::OpenApi32, &responses, &more, as_text);
            assert_eq!(found, expected, "{responses} {media:?} {as_text}");
        }
    }

    for edition in [Edition::OpenApi30, Edition::OpenApi31] {
        assert_eq!(
            says(
                edition,
                &json!({"200":with(&["multipart/mixed"])}),
                &json!({"responseRecords":true}),
                false
            ),
            Some(false)
        );
    }
    // Every code from 200 to 299 leaves `default` only errors too.
    let mut all: serde_json::Map<_, _> = (200..300)
        .map(|status| (status.to_string(), with(&[events])))
        .collect();
    all.insert("default".into(), with(&[json]));
    let mut most = all.clone();
    most.remove("299");
    let v32 = Edition::OpenApi32;
    assert_eq!(says(v32, &all.into(), &json!({}), false), Some(true));
    assert_eq!(says(v32, &most.into(), &json!({}), false), None);

    // An answer that `failure` reads is one value, and HEAD has no content.
    let feed = json!({"200": with(&[events]), "404": with(&[json])});
    for (more, expected) in [
        (json!({"failure": ["404"]}), None),
        (json!({"failure": "$"}), None),
        (json!({"failure": ["404"], "responseMedia": events}), None),
        (json!({"method": "head"}), Some(false)),
    ] {
        assert_eq!(says(v32, &feed, &more, false), expected, "{more}");
    }
    let one = json!({"200": with(&[json])});
    let more = json!({"failure": ["404"]});
    assert_eq!(says(v32, &one, &more, false), Some(false));

    // Before 3.2 the binding asks for records, and gets them only in these types.
    for edition in [Edition::OpenApi30, Edition::OpenApi31] {
        for (responses, more, expected) in [
            (&feed, json!({}), Some(false)),
            (&feed, json!({"responseRecords": true}), Some(true)),
            (&one, json!({"responseRecords": true}), Some(false)),
            (
                &json!({"200": with(&[json, events])}),
                json!({"responseRecords": true}),
                None,
            ),
            (
                &json!({"200": with(&[json, events])}),
                json!({"responseRecords": true, "responseMedia": json}),
                Some(false),
            ),
            (
                &json!({"200": with(&[json, events])}),
                json!({"responseRecords": true, "responseMedia": events}),
                Some(true),
            ),
            (
                &json!({"200": with(&[events]), "default": with(&[json])}),
                json!({"responseRecords": true}),
                None,
            ),
            // The description says nothing of the content.
            (
                &json!({"200": none()}),
                json!({"responseRecords": true}),
                None,
            ),
            (
                &feed,
                json!({"responseRecords": true, "failure": ["404"]}),
                None,
            ),
        ] {
            for as_text in [false, true] {
                let found = says(edition, responses, &more, as_text);
                assert_eq!(found, expected, "{edition:?} {responses} {more} {as_text}");
            }
        }
    }

    // Swagger 2.0 has one list of types for all answers with a schema.
    let answer = |kind: &str| json!({"description": "d", "schema": {"type": kind}});
    let text = json!({"200": answer("string")});
    for (responses, produces, expected) in [
        (&text, json!([json]), Some(false)),
        (&text, json!([events]), Some(true)),
        (&text, json!([json, events]), None),
        (&text, json!([]), None),
        (
            &json!({"200": answer("file")}),
            json!([events]),
            Some(false),
        ),
        // It has no ranges, so this names no answer.
        (&json!({"2XX": answer("string")}), json!([events]), None),
    ] {
        let more = json!({"responseRecords": true, "produces": produces});
        let found = says(Edition::Swagger20, responses, &more, true);
        assert_eq!(found, expected, "{responses} {produces}");
    }

    let selected = json!({"responseRecords":true,"responseMedia":"application/x-ndjson","produces":["application/x-ndjson"]});
    for schema in [
        json!({"type":"file"}),
        json!({"$ref":"#/definitions/download"}),
    ] {
        let files = json!({"200":{"description":"d","schema":schema}});
        assert_eq!(
            says(Edition::Swagger20, &files, &selected, true),
            Some(false)
        );
    }
    assert_eq!(says(Edition::Swagger20, &text, &selected, true), Some(true));
    let either = json!({"200":answer("file"),"201":answer("string")});
    assert_eq!(says(Edition::Swagger20, &either, &selected, true), None);
}
