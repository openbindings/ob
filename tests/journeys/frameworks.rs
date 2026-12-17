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
    refused_response_media: Option<String>,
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
        if framework == "FastAPI" {
            let mut doc = j.obi();
            doc["operations"][&case.operation]["aliases"] = json!(["save_reading_alias"]);
            j.file(DOC, doc.to_string());
            let missing = j.run(&["invoke", DOC, "save_reading", "-Fjson"], 2);
            missing.says(&["did you mean save_reading_readings_post or save_reading_alias, an alias of save_reading_readings_post?"]);
            assert!(missing.out.is_empty());
            doc["operations"][&case.operation]["aliases"] = json!(
                (0..20)
                    .map(|i| format!("save_reading_alias_{i}"))
                    .collect::<Vec<_>>()
            );
            j.file(DOC, doc.to_string());
            let many = j.run(&["invoke", DOC, "save_reading"], 2);
            assert!(!many.err.contains("did you mean"));
        }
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
        let input = case.input.map(|v| v.to_string());
        let args = input
            .as_deref()
            .map(|s| vec!["--input", s])
            .unwrap_or_default();
        if let Some(alternate) = case.refused_response_media {
            service.expect(
                wire.clone(),
                Reply::new(200, expected.to_string()).field("Content-Type", &alternate),
            );
            let refused = call(&j, &case.operation, &args, 1);
            assert!(refused.out.is_empty());
            let named = format!("its media type \"{alternate}\" does not match");
            refused.says(&[
                named.as_str(),
                "the binding's responseMedia",
                "(OA31-117)",
                &format!(r#"To accept this response, set responseMedia to "{alternate}"."#),
            ]);
        }
        service.expect(
            wire,
            Reply::new(200, expected.to_string()).field("Content-Type", media),
        );
        assert_eq!(call(&j, &case.operation, &args, 0).json(), expected);
        j.finish();
    }
}

#[test]
#[ignore = "requires a loopback socket to validate the translated pattern before dispatch"]
fn identity_escape() {
    let j = Journey::new("pull a publisher's escaped underscore pattern", 1);
    let host = &j.servers[0];
    let mut op = empty("find");
    op["parameters"] =
        json!([{"in":"query","name":"code","schema":{"type":"string","pattern":r"^[A-Z\_]+$"}}]);
    add(&j, &api("3.1.1", &host.url, json!({"/find":{"get":op}})));
    host.expect(
        Wire::new("GET", "/find?code=A_B", "*/*"),
        Reply::new(204, ""),
    );
    call(&j, "find", &["--input", r#"{"code":"A_B"}"#], 0);
    assert_eq!(
        j.obi()["operations"]["find"]["input"]["properties"]["code"]["pattern"],
        "^[A-Z_]+$"
    );
    j.run(
        &[
            "validate",
            DOC,
            "--operation",
            "find",
            "--input",
            r#"{"code":"12"}"#,
        ],
        1,
    )
    .says(&["/code", "pattern"]);
    host.expect(
        Wire::new("GET", "/find?code=12", "*/*"),
        Reply::new(204, ""),
    );
    call(&j, "find", &["--input", r#"{"code":"12"}"#], 0);
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket to send a composed multipart form"]
fn nullable_multipart() {
    let j = Journey::new("send a FastAPI multipart form with a caption", 1);
    let host = &j.servers[0];
    let mut op = empty("upload");
    body(
        &mut op,
        "multipart/form-data",
        json!({"type":"object","required":["file"],"properties":{
            "file":{"type":"string","format":"binary"},"caption":{"anyOf":[{"type":"string"},{"type":"null"}]}
        }}),
    );
    add(&j, &api("3.1.0", &host.url, json!({"/photo":{"post":op}})));
    assert!(
        j.obi()["bindings"]["upload.kiln"].is_object(),
        "upload omitted"
    );
    let expected = "--{boundary}\r\nContent-Disposition: form-data; name=\"caption\"\r\nContent-Type: text/plain\r\n\r\nclay\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"blob\"\r\nContent-Type: application/octet-stream\r\n\r\nCLAY\r\n--{boundary}--\r\n";
    host.expect(
        Wire::new("POST", "/photo", "*/*").multipart(expected),
        Reply::new(204, ""),
    );
    call(
        &j,
        "upload",
        &[
            "--input",
            r#"{"payload":{"caption":"clay","file":"Q0xBWQ=="}}"#,
        ],
        0,
    );
    j.finish();
}

#[test]
#[ignore = "requires a loopback socket for a FastAPI file upload"]
fn fastapi_upload_file() {
    for (version, file_headers, file_bytes) in [
        (
            "3.1.0",
            "name=\"file\"; filename=\"blob\"\r\nContent-Type: application/octet-stream",
            "\0A",
        ),
        (
            "3.1.1",
            "name=\"file\"; filename=\"blob\"\r\nContent-Type: application/octet-stream",
            "\0A",
        ),
        ("3.1.2", "name=\"file\"\r\nContent-Type: text/plain", "AEE="),
    ] {
        let j = Journey::new(format!("send a FastAPI UploadFile on {version}"), 1);
        let host = &j.servers[0];
        let mut op = empty("upload");
        body(
            &mut op,
            "multipart/form-data",
            json!({"$ref":"#/components/schemas/Upload"}),
        );
        let mut spec = api(version, &host.url, json!({"/upload":{"post":op}}));
        spec["components"] = json!({"schemas":{"Upload":{
            "type":"object","required":["file"],"properties":{
                "file":{"type":"string","format":"binary"},"alt_text":{"title":"Alt Text"}
            }
        }}});
        let pulled = add(&j, &spec);
        assert!(j.obi()["bindings"]["upload.kiln"].is_object());
        assert_eq!(
            pulled.err.contains("form-legacy-binary-format"),
            version == "3.1.2",
            "{}",
            pulled.err
        );

        for with_alt_text in [false, true] {
            let mut input = json!({"payload":{"file":"AEE="}});
            let mut expected = String::new();
            if with_alt_text {
                input["payload"]["alt_text"] = json!("Y2F0");
                expected.push_str("--{boundary}\r\nContent-Disposition: form-data; name=\"alt_text\"; filename=\"blob\"\r\nContent-Type: application/octet-stream\r\n\r\ncat\r\n");
            }
            expected.push_str(&format!("--{{boundary}}\r\nContent-Disposition: form-data; {file_headers}\r\n\r\n{file_bytes}\r\n--{{boundary}}--\r\n"));
            host.expect(
                Wire::new("POST", "/upload", "*/*").multipart(&expected),
                Reply::new(204, ""),
            );
            call(&j, "upload", &["--input", &input.to_string()], 0);
        }
        j.finish();
    }
}

#[test]
#[ignore = "requires a loopback socket to send a nullable form field as text"]
fn fastapi_login_form() {
    let j = Journey::new("send a nullable FastAPI grant_type as text", 1);
    let host = &j.servers[0];
    let mut op = empty("login");
    let media = "application/x-www-form-urlencoded";
    body(
        &mut op,
        media,
        json!({"type":"object","properties":{"grant_type":{"anyOf":[{"type":"string","pattern":"^password$"},{"type":"null"}]}}}),
    );
    add(&j, &api("3.1.0", &host.url, json!({"/login":{"post":op}})));
    host.expect(
        Wire::new("POST", "/login", "*/*").body(media, "grant_type=password"),
        Reply::new(204, ""),
    );
    call(
        &j,
        "login",
        &["--input", r#"{"payload":{"grant_type":"password"}}"#],
        0,
    );
    j.finish();
}
