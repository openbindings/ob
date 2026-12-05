//! Cases with an agreed outcome that can be run independently of the green gate.
use super::{
    http::Wire,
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
