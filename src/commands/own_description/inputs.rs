//! Per-value inputs for the forms of the commands that these bindings offer.
//! A document sent over text stdin is text even when its contents are invalid.
//! Invocation does not validate these schemas or require a value to be sent.
use super::{Error, Result, Value, json};

fn object(required: &[&str], optional: &[&str]) -> Value {
    let mut shape = json!({"type":"object", "properties":{}, "additionalProperties":false});
    for &name in required.iter().chain(optional) {
        shape["properties"][name] = json!({"type":"string"});
    }
    if !required.is_empty() {
        shape["required"] = json!(required);
    }
    shape
}

fn repeated(item: Value) -> Value {
    json!({"oneOf":[item, {"type":"array", "minItems":1, "items":item}]})
}

fn selection(required: &[&str], field: &str) -> Value {
    let mut shape = object(required, &[]);
    // Omission selects all. An empty repetition would also send no words.
    // Do not advertise an empty list as a way to select nothing.
    shape["properties"][field] = repeated(json!({"type":"string"}));
    shape
}

pub(super) fn operation(name: &str, data: &mut Value) -> Result<Value> {
    let shape = match name {
        "createDocument" => object(&[], &["name"]),
        "getDocument" => object(&["address"], &["file"]),
        "showDocument" => object(&["document"], &["part"]),
        "checkDocument" | "formatDocument" => object(&["document"], &[]),
        "compareDocuments" => object(&["document", "contract"], &[]),
        "copyOperations" => selection(&["file", "from"], "operations"),
        "embedSchemas" => selection(&["file"], "schemas"),
        "addSource" => object(&["file", "key", "from"], &[]),
        "pullSource" => selection(&["file"], "key"),
        "callOperation" => {
            let mut shape = object(&["file", "operation"], &[]);
            // A single nested value can itself be null, an object or an array.
            shape["properties"]["input"] = json!({});
            shape
        }
        "listKinds" => object(&[], &["kind"]),
        "listContexts" | "describeInterface" => object(&[], &["file"]),
        "removeContext" => object(&["file", "source"], &[]),
        "listFolder" => object(&[], &["folder"]),
        "addShortcut" => object(&["word", "file"], &[]),
        "removeShortcut" => object(&["word"], &[]),
        "addDelegate" => {
            let mut shape = object(&["document", "jobs"], &[]);
            shape["properties"]["jobs"] = repeated(json!({"enum":["pull","invoke"]}));
            shape
        }
        "listDelegates" => return Ok(json!({})),
        "removeDelegate" => object(&["id"], &[]),
        "printCompletion" => {
            let mut shape = object(&["shell"], &[]);
            shape["properties"]["shell"] = json!({"enum":["bash","zsh","fish","powershell"]});
            shape
        }
        _ => return Err(Error::usage("missing built-in command input declaration")),
    };
    if let Some(map) = placement(name) {
        data["input"] = map;
    }
    let mut operation = json!({"input":shape});
    let guide = match name {
        "copyOperations" => Some("Omit operations for all, or give one or more names."),
        "embedSchemas" => Some("Omit schemas for all, or give one or more URIs."),
        "pullSource" => Some("Omit key for all sources, or give one or more names."),
        "removeContext" => Some("This removes the full context for the source."),
        "callOperation" => Some("This runs the operation. Omit input to send no value."),
        _ => None,
    };
    if let Some(guide) = guide {
        operation["description"] = json!(guide);
    }
    Ok(operation)
}

// Unexpected selectors must never widen a write. A missing selector may
// intentionally mean all, while an explicit empty repetition never does.
fn placement(name: &str) -> Option<Value> {
    let repeated = |member: &str| json!({"member":member,"nonempty":true});
    let mut map = match name {
        "copyOperations" => {
            json!({"args":{"obi":"file","from":"from"},"flags":{"operation":repeated("operations")}})
        }
        "embedSchemas" => json!({"args":{"obi":"file","uri":repeated("schemas")}}),
        "addSource" => json!({"args":{"obi":"file","key":"key"},"flags":{"from":"from"}}),
        "addShortcut" => json!({"args":{"word":"word","obi":"file"}}),
        "removeShortcut" => json!({"args":{"word":"word"}}),
        "addDelegate" => {
            json!({"args":{"delegate-obi":{"const":"-"}},"flags":{"job":repeated("jobs")},"stdin":"document"})
        }
        "removeDelegate" => json!({"args":{"id":"id"}}),
        "pullSource" => json!({"args":{"obi":"file","key":repeated("key")}}),
        "removeContext" => json!({"args":{"obi":"file","source":"source"}}),
        "getDocument" => json!({"args":{"address":"address","file":"file"}}),
        "callOperation" => json!({"args":{"obi":"file","operation":"operation"},
            "flags":{"input":{"withStdin":"-"},"no-input":{"const":true}},"stdin":"input"}),
        _ => return None,
    };
    map["closed"] = json!(true);
    Some(map)
}

#[test]
fn describe_only_the_inputs_these_bindings_offer() {
    let doc: Value = serde_json::from_slice(&super::document().unwrap()).unwrap();
    let operations = &doc["operations"];
    for (name, _) in super::FILE_BINDINGS {
        let value = &operations[name];
        if name == "listDelegates" {
            assert!(value.get("input").is_none());
            continue;
        }
        let shape = &value["input"];
        assert_eq!(shape["type"], "object", "{name}");
        assert_eq!(shape["additionalProperties"], false, "{name}");
        assert!(shape["properties"].is_object(), "{name}");
        for key in shape["required"].as_array().into_iter().flatten() {
            assert!(
                shape["properties"].get(key.as_str().unwrap()).is_some(),
                "{name}"
            );
        }
    }
    let input = |op: &str| &operations[op]["input"];
    assert_eq!(input("getDocument")["required"], json!(["address"]));
    assert_eq!(input("callOperation")["properties"]["input"], json!({}));
    assert_eq!(
        input("checkDocument")["properties"]["document"]["type"],
        "string"
    );
    assert!(input("addSource")["properties"].get("native").is_none());
    assert!(input("pullSource")["properties"].get("apply").is_none());
    for (op, field) in [
        ("copyOperations", "operations"),
        ("embedSchemas", "schemas"),
        ("pullSource", "key"),
    ] {
        let shape = input(op);
        assert_eq!(shape["properties"][field]["oneOf"][1]["minItems"], 1);
        assert!(
            shape["required"]
                .as_array()
                .unwrap()
                .iter()
                .all(|k| k != field)
        );
    }
}
