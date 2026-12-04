//! Hand-written descriptions and the independent wire examples for their generator shapes.
use super::{
    http::{Reply, Wire},
    openapi::*,
    runner::{DOC, Journey},
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Example {
    operation: String,
    method: String,
    path: String,
    accept: String,
    input: Option<Value>,
    body: Option<(String, String)>,
    security: Option<String>,
    response: (String, Value),
    document: Value,
}

#[test]
#[ignore = "requires a loopback socket for framework-shaped services"]
fn generated_shapes() {
    for (framework, script) in [
        ("FastAPI", include_str!("frameworks/fastapi.json")),
        ("springdoc", include_str!("frameworks/springdoc.json")),
        ("NestJS", include_str!("frameworks/nestjs.json")),
        ("Swashbuckle", include_str!("frameworks/swashbuckle.json")),
        ("Huma", include_str!("frameworks/huma.json")),
        (
            "drf-spectacular",
            include_str!("frameworks/drf-spectacular.json"),
        ),
    ] {
        let mut j = Journey::new(framework, 1);
        j.protect(&["journey-shape-key"]);
        let service = &j.servers[0];
        let mut case: Example = serde_json::from_str(script).unwrap();
        if let Some(servers) = case
            .document
            .get_mut("servers")
            .and_then(Value::as_array_mut)
        {
            servers[0]["url"] = json!(&service.url);
        }
        service.expect(
            description_request("/openapi.json"),
            json_reply(&case.document),
        );
        j.run(
            &[
                "source",
                "add",
                DOC,
                "kiln",
                "--from",
                &format!("{}/openapi.json", service.url),
                "--pull",
            ],
            0,
        )
        .says(&[&case.operation]);
        validate(&j);
        let mut wire = Wire::new(&case.method, &case.path, &case.accept);
        if let Some((media, bytes)) = case.body {
            wire = wire.body(&media, bytes);
        }
        if let Some(scheme) = case.security {
            let held = json!({"security":[&scheme],"credentials":{(&service.url):{(&scheme):"journey-shape-key"}}});
            j.input(
                &["context", "set", DOC, "kiln", "-"],
                Some(&held.to_string()),
                0,
            );
            wire = if scheme == "cookieAuth" {
                wire.field("cookie", "session=journey-shape-key")
            } else {
                wire.field("authorization", "Bearer journey-shape-key")
            };
        }
        let (media, expected) = case.response;
        service.expect(
            wire,
            Reply::new(200, expected.to_string()).field("Content-Type", media),
        );
        let input = case.input.map(|v| v.to_string());
        let args = input
            .as_deref()
            .map(|s| vec!["--input", s])
            .unwrap_or_default();
        assert_eq!(call(&j, &case.operation, &args, 0).json(), expected);
        j.finish();
    }
}
