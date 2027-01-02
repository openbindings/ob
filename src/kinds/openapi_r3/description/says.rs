//! What a description says of one call that can decide what the call sends. Where two
//! versions say the same of it, a sign-in that was given for the call as it was goes
//! out for it as it is. So this leaves out only what cannot matter: words for a
//! reader, other operations, and what a service answers. Where it cannot tell, it
//! says nothing, and the whole description is compared.
use openbindings::{JsonKind, JsonRef, JsonValue};
use std::collections::BTreeMap;

/// What an operation and the whole description can each say, and of the servers also
/// its path. The nearest one counts, so a change of another one is none.
const INHERITED: [&str; 5] = ["security", "servers", "schemes", "consumes", "produces"];
/// Members whose own members have names that an author chose.
const NAMED: [&str; 10] = [
    "properties",
    "patternProperties",
    "$defs",
    "definitions",
    "dependentSchemas",
    "content",
    "headers",
    "encoding",
    "variables",
    "mapping",
];
/// Values, in which no name has a meaning for the description.
const VALUES: [&str; 5] = ["default", "enum", "const", "security", "dependentRequired"];
/// Words for a reader, and what a call does not send.
const ASIDE: [&str; 13] = [
    "description",
    "summary",
    "title",
    "example",
    "examples",
    "externalDocs",
    "tags",
    "deprecated",
    "operationId",
    "$comment",
    "scopes",
    "callbacks",
    "links",
];
/// They give a reference another meaning than its place in the description.
const ELSEWHERE: [&str; 3] = ["$id", "$dynamicRef", "$recursiveRef"];
/// The most levels that are looked through.
const DEEPEST: usize = 200;

fn quoted(text: &str) -> String {
    serde_json::to_string(text).expect("strings serialize")
}

pub(in crate::kinds::openapi_r3) fn says(
    source: JsonRef<'_>,
    binding: JsonRef<'_>,
) -> Option<JsonValue> {
    let document = source.get("document")?;
    if document.members().is_none() || document.to_owned().has_duplicate_names() {
        return None;
    }
    let item = document
        .get("paths")?
        .get(&binding.get("path")?.as_str()?)?;
    if item.get("$ref").is_some() {
        return None;
    }
    let operation = match (binding.get("method"), binding.get("additionalMethod")) {
        (Some(method), None) => item.get(&method.as_str()?),
        (None, Some(method)) => (item.get("additionalOperations")?).get(&method.as_str()?),
        _ => None,
    }?;

    let mut told = Told {
        document,
        parts: BTreeMap::new(),
        open: vec![],
    };
    let raw = |value: JsonRef<'_>| value.text().into_owned();
    for member in source.members()? {
        let name = member.name.as_str()?;
        if name != "document" && !name.starts_with("x-") {
            told.tells(format!("source {name}"), raw(member.value));
        }
    }
    for name in [
        "openapi",
        "swagger",
        "$self",
        "jsonSchemaDialect",
        "host",
        "basePath",
    ] {
        if let Some(value) = document.get(name) {
            told.tells(name.to_owned(), raw(value));
        }
    }
    for name in INHERITED {
        let path = (name == "servers").then_some(item);
        let nearest = [Some(operation), path, Some(document)];
        for (level, of) in nearest.into_iter().flatten().enumerate() {
            let Some(value) = of.get(name) else {
                continue;
            };
            let text = told.plain(value, name == "security", false, 0)?;
            told.tells(format!("{name} {level}"), text);
            if name == "security" {
                told.logins(value)?;
            }
            // An empty one can also mean that the next one counts.
            if value.is_empty() != Some(true) {
                break;
            }
        }
    }
    if let Some(parameters) = item.get("parameters") {
        let text = told.plain(parameters, false, false, 0)?;
        told.tells("path parameters".into(), text);
    }
    for member in operation.members()? {
        let name = member.name.as_str()?;
        let is_told = INHERITED.contains(&&*name) || ASIDE.contains(&&*name);
        if is_told || name.starts_with("x-") {
            continue;
        }
        let text = match &*name {
            "responses" => told.answers(member.value)?,
            _ => told.plain(member.value, false, false, 0)?,
        };
        told.tells(format!("operation {name}"), text);
    }
    told.whole()
}

struct Told<'a> {
    document: JsonRef<'a>,
    /// Each part as JSON, by a name of its own.
    parts: BTreeMap<String, String>,
    /// The places in the description that some part refers to.
    open: Vec<String>,
}
impl<'a> Told<'a> {
    fn tells(&mut self, part: String, text: String) {
        self.parts.insert(part, text);
    }
    /// All parts, with those that they refer to.
    fn whole(mut self) -> Option<JsonValue> {
        while let Some(place) = self.open.pop() {
            if self.parts.contains_key(&place) {
                continue;
            }
            if self.is_elsewhere(&place) {
                return None;
            }
            let text = self.plain(self.document.at(&place)?, false, false, 0)?;
            self.tells(place, text);
        }
        let parts = self.parts.iter();
        let parts: Vec<_> = parts
            .map(|(name, text)| format!("{}:{text}", quoted(name)))
            .collect();
        JsonValue::parse(format!("{{{}}}", parts.join(","))).ok()
    }
    /// The place that a reference leads to. None for one in another document.
    fn place(&self, reference: JsonRef<'_>) -> Option<String> {
        let place = reference.as_str()?.strip_prefix('#')?.to_owned();
        (place.starts_with('/') && !place.contains('%')).then_some(place)
    }
    /// Whether something above the place gives references within it another meaning.
    fn is_elsewhere(&self, place: &str) -> bool {
        (place.match_indices('/'))
            .filter_map(|(end, _)| self.document.at(&place[..end]))
            .any(|above| above.get("$id").is_some())
    }
    /// How each login is described that a requirement names.
    fn logins(&mut self, security: JsonRef<'_>) -> Option<()> {
        // Each edition has one place for them, and a call passes over the other.
        let all = match self.document.get("swagger") {
            Some(_) => self.document.get("securityDefinitions"),
            None => (self.document.get("components")).and_then(|it| it.get("securitySchemes")),
        };
        for requirement in security.elements()? {
            for login in requirement.members()? {
                let name = login.name.as_str()?;
                let text = self.plain(all?.get(&name)?, false, false, 0)?;
                self.tells(format!("login {name}"), text);
            }
        }
        Some(())
    }
    /// The media types of the answers, which a call asks for.
    fn answers(&mut self, responses: JsonRef<'_>) -> Option<String> {
        let mut told = vec![];
        for member in responses.members()? {
            let status = member.name.as_str()?;
            if status.starts_with("x-") {
                continue;
            }
            let mut response = member.value;
            for _ in 0..DEEPEST {
                let Some(reference) = response.get("$ref") else {
                    break;
                };
                response = self.document.at(&self.place(reference)?)?;
            }
            let media = response.get("content").and_then(JsonRef::members);
            let media: Vec<_> = (media.into_iter().flatten())
                .map(|member| Some(quoted(&member.name.as_str()?)))
                .collect::<Option<_>>()?;
            told.push(format!("{}:[{}]", quoted(&status), media.join(",")));
        }
        Some(format!("{{{}}}", told.join(",")))
    }
    /// The value without what cannot matter. `is_named`: its members have names that
    /// an author chose, so that one named `example` is no example.
    fn plain(
        &mut self,
        value: JsonRef<'_>,
        is_value: bool,
        is_named: bool,
        depth: usize,
    ) -> Option<String> {
        if is_value {
            return Some(value.text().into_owned());
        }
        if depth > DEEPEST {
            return None;
        }
        match value.kind() {
            JsonKind::Array => {
                let all = value.elements()?;
                let all: Option<Vec<_>> = all
                    .map(|one| self.plain(one, false, false, depth + 1))
                    .collect();
                Some(format!("[{}]", all?.join(",")))
            }
            JsonKind::Object => {
                let mut told = vec![];
                for member in value.members()? {
                    let name = member.name.as_str()?;
                    let of = member.value;
                    if !is_named {
                        if ELSEWHERE.contains(&&*name) {
                            return None;
                        }
                        if ASIDE.contains(&&*name)
                            || name.starts_with("x-")
                            || is_default(value, &name, of)
                        {
                            continue;
                        }
                        if name == "$ref" {
                            let place = self.place(of)?;
                            self.open.push(place);
                        }
                        if name == "mapping" {
                            for target in of.members()? {
                                // It can also be the name of a schema.
                                self.open.extend(self.place(target.value));
                            }
                        }
                    }
                    let (is_value, named) = match is_named {
                        true => (false, false),
                        false => (VALUES.contains(&&*name), NAMED.contains(&&*name)),
                    };
                    let text = self.plain(of, is_value, named, depth + 1)?;
                    told.push(format!("{}:{text}", quoted(&name)));
                }
                Some(format!("{{{}}}", told.join(",")))
            }
            _ => Some(value.text().into_owned()),
        }
    }
}
/// Whether it says what would hold without it.
fn is_default(of: JsonRef<'_>, name: &str, value: JsonRef<'_>) -> bool {
    let text = |name: &str| of.get(name).and_then(JsonRef::as_str);
    match name {
        "required" | "allowEmptyValue" => value.as_bool() == Some(false),
        // For a part of a body, that it is there at all decides how it is written.
        "allowReserved" => of.get("in").is_some() && value.as_bool() == Some(false),
        "collectionFormat" => value.as_str().as_deref() == Some("csv"),
        "style" | "explode" => {
            let usual = match text("in").as_deref() {
                Some("query" | "cookie") => "form",
                Some("path" | "header") => "simple",
                _ => return false,
            };
            match name {
                "style" => value.as_str().as_deref() == Some(usual),
                _ => {
                    let style = text("style");
                    let is_form = matches!(style.as_deref().unwrap_or(usual), "form" | "cookie");
                    value.as_bool() == Some(is_form)
                }
            }
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    type Change = fn(&mut Value);

    /// Whether what is said of `POST /tasks` is the same after the change.
    fn is_same(document: &Value, change: Change) -> bool {
        let binding = json!({"path": "/tasks", "method": "post"});
        let binding = JsonValue::from_serializable(&binding).unwrap();
        let said = |document: &Value| {
            let source = json!({"document": document});
            let source = JsonValue::from_serializable(&source).unwrap();
            says(source.view(), binding.view())
        };
        let mut changed = document.clone();
        change(&mut changed);
        assert_ne!(*document, changed);
        let was = said(document).unwrap();
        said(&changed).is_some_and(|is| was.semantic_eq(&is) == Some(true))
    }

    fn three() -> Value {
        json!({
            "openapi": "3.1.0",
            "info": {"title": "Tasks", "version": "1"},
            "servers": [{"url": "https://a.test", "description": "live"}],
            "security": [{"key": []}],
            "paths": {
                "/tasks": {
                    "parameters": [{"$ref": "#/components/parameters/Team"}],
                    "get": {"responses": {}},
                    "post": {
                        "summary": "Adds a task",
                        "parameters": [{"name": "tag", "in": "query", "schema": {"type": "array"}}],
                        "requestBody": {"content": {"application/json": {
                            "schema": {"$ref": "#/components/schemas/Task"}}}},
                        "responses": {"200": {"$ref": "#/components/responses/Task"}}
                    }
                }
            },
            "components": {
                "securitySchemes": {
                    "key": {"type": "apiKey", "in": "header", "name": "X-Key"},
                    "other": {"type": "http", "scheme": "basic"}
                },
                "parameters": {"Team": {"name": "team", "in": "header", "schema": {}}},
                "responses": {"Task": {"description": "Done", "content": {"application/json": {
                    "schema": {"$ref": "#/components/schemas/Task"}}}}},
                "schemas": {
                    "Task": {"type": "object", "properties": {
                        "example": {"type": "string"}, "owner": {"$ref": "#/components/schemas/Person"}}},
                    "Person": {"type": "object"}
                }
            }
        })
    }

    #[test]
    fn what_cannot_change_the_request_is_no_change() {
        let changes: [Change; 12] = [
            |api| api["info"] = json!({"title": "Your tasks", "version": "2"}),
            |api| api["servers"][0]["description"] = json!("in use"),
            |api| api["paths"]["/tasks"]["post"]["summary"] = json!("Makes a task"),
            |api| api["paths"]["/tasks"]["post"]["x-code"] = json!("make()"),
            |api| api["paths"]["/tasks"]["get"]["security"] = json!([]),
            |api| api["paths"]["/new"] = json!({"get": {"responses": {}}}),
            |api| api["components"]["schemas"]["Task"]["example"] = json!({"example": "a"}),
            |api| api["components"]["securitySchemes"]["other"]["scheme"] = json!("bearer"),
            |api| api["components"]["responses"]["Task"]["content"]["application/json"] = json!({}),
            |api| api["paths"]["/tasks"]["post"]["parameters"][0]["style"] = json!("form"),
            |api| api["paths"]["/tasks"]["post"]["parameters"][0]["explode"] = json!(true),
            |api| api["components"]["parameters"]["Team"]["required"] = json!(false),
        ];
        for (at, change) in changes.into_iter().enumerate() {
            assert!(is_same(&three(), change), "change {at}");
        }
    }

    #[test]
    fn what_can_change_the_request_is_a_change() {
        let changes: [Change; 17] = [
            |api| api["servers"][0]["url"] = json!("https://b.test"),
            |api| api["paths"]["/tasks"]["servers"] = json!([{"url": "https://b.test"}]),
            |api| api["security"] = json!([{"other": []}]),
            |api| api["components"]["securitySchemes"]["key"]["in"] = json!("query"),
            |api| api["paths"]["/tasks"]["post"]["parameters"][0]["explode"] = json!(false),
            |api| api["paths"]["/tasks"]["post"]["parameters"][0]["schema"]["default"] = json!([]),
            // Behind a reference, and behind one more.
            |api| api["components"]["parameters"]["Team"]["name"] = json!("everyone"),
            |api| api["components"]["schemas"]["Person"]["type"] = json!("string"),
            // It is the name of a member, and no example.
            |api| api["components"]["schemas"]["Task"]["properties"]["example"] = json!({}),
            |api| {
                let content = &mut api["components"]["responses"]["Task"]["content"];
                *content = json!({"text/plain": {}});
            },
            |api| {
                let body = &mut api["paths"]["/tasks"]["post"]["requestBody"]["content"];
                *body = json!({"multipart/form-data": body["application/json"]});
            },
            |api| {
                let parameters = &mut api["paths"]["/tasks"]["post"]["parameters"];
                let all = json!({"name": "all", "in": "query", "schema": {}});
                parameters.as_array_mut().unwrap().push(all);
            },
            // A copy in the place that another edition has for it hides nothing.
            |api| {
                let logins = &mut api["components"]["securitySchemes"];
                let was = logins.clone();
                logins["key"]["name"] = json!("X-Other");
                api["securityDefinitions"] = was;
            },
            |api| {
                let content = &mut api["paths"]["/tasks"]["post"]["requestBody"]["content"];
                content["application/json"]["encoding"] =
                    json!({"owner": {"allowReserved": false}});
            },
            // It cannot be told what these say.
            |api| api["paths"]["/tasks"]["$ref"] = json!("#/paths/~1other"),
            |api| api["components"]["schemas"]["Person"]["$ref"] = json!("https://a.test/p"),
            |api| api["components"]["schemas"]["Person"]["$dynamicRef"] = json!("#p"),
        ];
        for (at, change) in changes.into_iter().enumerate() {
            assert!(!is_same(&three(), change), "change {at}");
        }
    }

    #[test]
    fn a_cookie_is_written_like_a_form() {
        let mut api = three();
        api["paths"]["/tasks"]["post"]["parameters"][0] =
            json!({"name": "tag", "in": "cookie", "style": "cookie", "schema": {"type": "array"}});
        fn explode(api: &mut Value, value: bool) {
            api["paths"]["/tasks"]["post"]["parameters"][0]["explode"] = json!(value);
        }
        assert!(is_same(&api, |api| explode(api, true)));
        assert!(!is_same(&api, |api| explode(api, false)));
    }

    #[test]
    fn a_place_below_an_identifier_is_not_told() {
        let mut api = three();
        api["components"]["schemas"]["Person"] = json!({"$defs": {"Name": {}}});
        api["components"]["schemas"]["Task"]["properties"]["owner"]["$ref"] =
            json!("#/components/schemas/Person/$defs/Name");
        // The control: without the identifier it can be told.
        assert!(is_same(&api, |api| api["info"]["title"] = json!("Your tasks")));
        assert!(!is_same(&api, |api| {
            api["components"]["schemas"]["Person"]["$id"] = json!("https://a.test/p");
        }));
    }

    /// Swagger 2.0 writes a form as parameters, and media types where a whole
    /// description can give them.
    #[test]
    fn a_form_of_swagger_and_inherited_media_types_are_told() {
        let two = || {
            json!({
                "swagger": "2.0",
                "host": "a.test",
                "consumes": ["application/x-www-form-urlencoded"],
                "securityDefinitions": {"key": {"type": "apiKey", "in": "header", "name": "K"}},
                "security": [{"key": []}],
                "parameters": {"tags": {"name": "tags", "in": "formData", "type": "array"}},
                "paths": {"/tasks": {"post": {
                    "parameters": [
                        {"name": "names", "in": "formData", "type": "array"},
                        {"$ref": "#/parameters/tags"}
                    ],
                    "responses": {}
                }}}
            })
        };
        let changes: [Change; 5] = [
            |api| api["parameters"]["tags"]["collectionFormat"] = json!("multi"),
            |api| {
                let names = &mut api["paths"]["/tasks"]["post"]["parameters"][0];
                names["collectionFormat"] = json!("multi");
            },
            |api| api["consumes"] = json!(["multipart/form-data"]),
            |api| api["host"] = json!("b.test"),
            |api| api["securityDefinitions"]["key"]["in"] = json!("query"),
        ];
        for (at, change) in changes.into_iter().enumerate() {
            assert!(!is_same(&two(), change), "change {at}");
        }
        assert!(is_same(&two(), |api| {
            api["parameters"]["tags"]["collectionFormat"] = json!("csv");
        }));
        // The operation has its own, so that of the whole description is not used.
        let mut own = two();
        own["paths"]["/tasks"]["post"]["consumes"] = json!(["multipart/form-data"]);
        let whole: Change = |api| api["consumes"] = json!(["text/plain"]);
        assert!(is_same(&own, whole));
        // An empty list may stand for none, so then both count.
        own["paths"]["/tasks"]["post"]["consumes"] = json!([]);
        assert!(!is_same(&own, whole));
    }
}
