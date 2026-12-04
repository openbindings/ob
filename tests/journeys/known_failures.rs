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
