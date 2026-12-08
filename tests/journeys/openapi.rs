//! Vocabulary shared by journeys for the two built-in OpenAPI kinds.
use super::{
    http::{Reply, Wire},
    runner::{DOC, Journey, Report},
};
use serde_json::{Value, json};
pub const JSON: &str = "application/json";
pub const KIND31: &str = "local.openapi-3.1.r3";

pub fn api(version: &str, server: &str, paths: Value) -> Value {
    json!({"openapi":version,"info":{"title":"Kiln ledger","version":"1"},"servers":[{"url":server}],"paths":paths})
}
pub fn empty(id: &str) -> Value {
    json!({"operationId":id,"responses":{"204":{"description":"Recorded"}}})
}
pub fn output(id: &str, media: &str, schema: Value) -> Value {
    json!({"operationId":id,"responses":{"200":{"description":"Reading","content":{(media):{"schema":schema}}}}})
}
pub fn body(op: &mut Value, media: &str, schema: Value) {
    op["requestBody"] = json!({"required":true,"content":{(media):{"schema":schema}}});
}
pub fn add(j: &Journey, spec: &Value) -> Report {
    j.file("service.json", spec.to_string());
    j.run(
        &[
            "source",
            "add",
            DOC,
            "kiln",
            "--from",
            "service.json",
            "--pull",
        ],
        0,
    )
}
pub fn validate(j: &Journey) {
    let report = j.run(&["validate", DOC, "--kinds", "-F", "json"], 0).json();
    let doc = &report["documents"][0];
    assert_eq!(doc["conclusion"], "conformant");
    let checks = doc["kinds"].as_array().unwrap();
    assert!(!checks.is_empty());
    assert!(
        checks.iter().all(|v| v["outcome"] == "satisfies"),
        "{checks:?}"
    );
}
pub fn call(j: &Journey, operation: &str, args: &[&str], code: i32) -> Report {
    let mut command = vec!["invoke", DOC, operation, "--no-input"];
    command.extend(args);
    j.run(&command, code)
}
pub fn description_request(path: &str) -> Wire {
    Wire::new("GET", path, "*/*").field("accept-encoding", "gzip, identity")
}
pub fn json_reply(value: &Value) -> Reply {
    Reply::new(200, value.to_string()).field("Content-Type", JSON)
}
