//! An unbound test delegate offering a job and the two descriptor operations.
use serde_json::Value;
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
