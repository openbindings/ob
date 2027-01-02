//! An unbound test delegate offering a job and the two descriptor operations.
use serde_json::{Value, json};
use std::sync::LazyLock;

fn contract(role: &str) -> String {
    let mut doc: Value = serde_json::from_str(role).unwrap();
    let descriptor: Value = serde_json::from_str(include_str!(
        "../../src/install/contracts/kind-descriptor.json"
    ))
    .unwrap();
    doc["name"] = format!("{} with Kind Descriptor", doc["name"].as_str().unwrap()).into();
    doc.as_object_mut().unwrap().remove("version");
    for (key, op) in descriptor["operations"].as_object().unwrap() {
        if key != openbindings_kind_description::CHECK_SOURCE {
            doc["operations"][key] = op.clone();
        }
    }
    for (key, schema) in descriptor["schemas"].as_object().unwrap() {
        doc["schemas"]
            .as_object_mut()
            .unwrap()
            .entry(key)
            .or_insert_with(|| schema.clone());
    }
    serde_json::to_string_pretty(&doc).unwrap()
}

#[allow(dead_code)]
pub fn pull() -> &'static str {
    static DOC: LazyLock<String> =
        LazyLock::new(|| contract(include_str!("../../src/install/contracts/pull.json")));
    &DOC
}

#[allow(dead_code)]
pub fn invoke() -> &'static str {
    static DOC: LazyLock<String> =
        LazyLock::new(|| contract(include_str!("../../src/install/contracts/invoke.json")));
    &DOC
}

/// [pull], with each operation bound to an address where nobody listens. To
/// register it calls nothing.
#[allow(dead_code)]
pub fn callable_pull() -> String {
    let mut obi: Value = serde_json::from_str(pull()).unwrap();
    let any = json!({"content": {"application/json": {"schema": {}}}});
    let mut paths = json!({});
    for key in obi["operations"].as_object().unwrap().clone().keys() {
        let name = key.rsplit('.').next().unwrap();
        let mut post = json!({"responses": {"200": any}});
        post["responses"]["200"]["description"] = "ok".into();
        if name != "listKinds" {
            post["requestBody"] = any.clone();
        }
        paths[format!("/{name}")] = json!({ "post": post });
        let mut data = json!({"path": format!("/{name}"), "method": "post"});
        if name != "listKinds" {
            data["input"] = json!({"body": {"whole":true}});
        }
        obi["bindings"][name] = json!({"operation": key, "source": "http", "data": data});
    }
    obi["sources"] = json!({"http": {"kind": "local.openapi-3.1.r4", "data": {"document": {
        "openapi": "3.1.0", "info": {"title": "Puller", "version": "1"},
        "servers": [{"url": "http://127.0.0.1:9"}], "paths": paths}}}});
    obi.to_string()
}
