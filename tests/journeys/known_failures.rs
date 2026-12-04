//! Cases with an agreed outcome that can be run independently of the green gate.
use super::{
    http::{Reply, Wire},
    openapi::*,
    runner::{DOC, Journey},
};
use serde_json::json;

#[test]
#[ignore = "known failure AL-076: pull offers a required non-object form no caller can send"]
fn known_failure_nonobject_form() {
    let j = Journey::new("pull a catalogue containing an impossible form", 1);
    let mut op = empty("upload");
    body(
        &mut op,
        "application/x-www-form-urlencoded",
        json!({"type":"array","items":{"type":"string"}}),
    );
    let report = add(
        &j,
        &api("3.1.0", &j.servers[0].url, json!({"/load":{"post":op}})),
    );
    assert!(
        j.obi()["bindings"].get("upload.kiln").is_none(),
        "non-object form offered"
    );
    report.says(&["form", "object"]);
    j.finish();
}

#[test]
#[ignore = "known failure AL-054: projection keeps an identity escape forbidden by Unicode mode"]
fn known_failure_identity_escape() {
    let j = Journey::new("pull a publisher's escaped underscore pattern", 1);
    let host = &j.servers[0];
    let mut op = empty("find");
    op["parameters"] =
        json!([{"in":"query","name":"code","schema":{"type":"string","pattern":r"^[A-Z\_]+$"}}]);
    let pulled = add(&j, &api("3.1.1", &host.url, json!({"/find":{"get":op}})));
    host.expect(
        Wire::new("GET", "/find?code=A_B", "*/*"),
        Reply::new(204, ""),
    );
    call(&j, "find", &["--input", r#"{"code":"A_B"}"#], 0);
    pulled.says(&["pattern"]);
    call(&j, "find", &["--input", r#"{"code":"12"}"#], 3).says(&["/code", "pattern"]);
    j.finish();
}

#[test]
#[ignore = "known failure AL-025: a file with a relative schema identifier lacks its schema-only base"]
fn known_failure_relative_id() {
    let j = Journey::new(
        "resolve a schema identifier inside an embedded description",
        1,
    );
    let host = &j.servers[0];
    let mut spec = api(
        "3.1.2",
        &host.url,
        json!({"/tile":{"get":output("tile",JSON,json!({"$ref":"tile.json"}))}}),
    );
    spec["components"] = json!({"schemas":{"Tile":{"$id":"tile.json","type":"integer"}}});
    add(&j, &spec);
    host.expect(
        Wire::new("GET", "/tile", JSON),
        json_reply(&json!("not a count")),
    );
    let result = call(&j, "tile", &[], 1);
    assert!(result.out.is_empty());
    result.says(&["integer"]);
    j.finish();
}

#[test]
#[ignore = "known failure AL-058: a renamed path variable leaves the previous binding unmatched"]
fn known_failure_renamed_path_variable() {
    let j = Journey::new(
        "follow an unchanged wire path through a parameter rename",
        1,
    );
    let host = &j.servers[0];
    let description = |name: &str| {
        let mut op = empty("read");
        op["parameters"] =
            json!([{"name":name,"in":"path","required":true,"schema":{"type":"string"}}]);
        api(
            "3.1.1",
            &host.url,
            json!({(format!("/pots/{{{name}}}")):{"get":op}}),
        )
    };
    add(&j, &description("pot"));
    host.expect(Wire::new("GET", "/pots/ochre", "*/*"), Reply::new(204, ""));
    call(&j, "read", &["--input", r#"{"pot":"ochre"}"#], 0);
    j.file("next.json", description("id").to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "next.json",
            "--replace",
        ],
        0,
    );
    j.run(&["source", "pull", DOC, "--apply"], 0);
    j.run(&["source", "pull", DOC, "--check"], 0);
    assert_eq!(
        j.obi()["bindings"]["read.kiln"]["data"]["path"],
        "/pots/{id}"
    );
    host.expect(Wire::new("GET", "/pots/ochre", "*/*"), Reply::new(204, ""));
    call(&j, "read", &["--input", r#"{"pot":"ochre"}"#], 0);
    j.finish();
}

#[test]
#[ignore = "known failure AL-057: pull omits a multipart upload with a nullable string part"]
fn known_failure_nullable_multipart() {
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
    let expected = "--{boundary}\r\nContent-Disposition: form-data; name=\"caption\"\r\nContent-Type: text/plain\r\n\r\nclay\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"\r\nContent-Type: text/plain\r\n\r\nCLAY\r\n--{boundary}--\r\n";
    host.expect(
        Wire::new("POST", "/photo", "*/*").multipart(expected),
        Reply::new(204, ""),
    );
    call(
        &j,
        "upload",
        &["--input", r#"{"body":{"caption":"clay","file":"CLAY"}}"#],
        0,
    );
    j.finish();
}

#[test]
#[ignore = "known failure AL-016: the same operationId at its new path has no retarget proposal"]
fn known_failure_moved_operation() {
    let j = Journey::new("follow the same published operation to a different path", 1);
    let host = &j.servers[0];
    let description = |path: &str| api("3.1.0", &host.url, json!({(path):{"get":empty("count")}}));
    add(&j, &description("/pots"));
    host.expect(Wire::new("GET", "/pots", "*/*"), Reply::new(204, ""));
    call(&j, "count", &[], 0);
    j.file("next.json", description("/inventory/count").to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "next.json",
            "--replace",
        ],
        0,
    );
    j.run(&["source", "pull", DOC, "--apply=bindings/count.kiln"], 0);
    host.expect(
        Wire::new("GET", "/inventory/count", "*/*"),
        Reply::new(204, ""),
    );
    call(&j, "count", &[], 0);
    j.finish();
}

#[test]
#[ignore = "known failure AL-056: nullable string form field is decoded as Base64"]
fn known_failure_fastapi_login_form() {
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
        &["--input", r#"{"body":{"grant_type":"password"}}"#],
        0,
    );
    j.finish();
}

// The adapter supplies a response-reading reason (openapi#30). Pin what the
// caller should see separately until ob presents that reason (AL-070).
#[test]
#[ignore = "known failure AL-070: ob omits the adapter's malformed JSON response diagnosis"]
fn known_failure_malformed_response() {
    let j = Journey::new("diagnose malformed JSON", 1);
    let host = &j.servers[0];
    add(
        &j,
        &api(
            "3.1.1",
            &host.url,
            json!({"/samples":{"get":output("samples",JSON,json!({}))}}),
        ),
    );
    host.expect(
        Wire::new("GET", "/samples", JSON),
        Reply::new(200, "{").field("Content-Type", JSON),
    );
    call(&j, "samples", &[], 1).says(&["status 200", "not well-formed JSON"]);
    j.finish();
}
