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
    if let Some(expression) = projection(name, &shape)? {
        data["input"] = Value::String(expression);
    }
    Ok(json!({"input":shape}))
}

// In these calls, dropping a selector or option can perform an unwanted write
// or run a different operation. Declare the accepted names once when writing
// the file. A consumer evaluates the resulting binding on its own.
fn projection(name: &str, shape: &Value) -> Result<Option<String>> {
    let (guide, selector, target) = match name {
        "copyOperations" => (
            "Omit operations for all, or give one or more names.",
            Some("operations"),
            "{'args': {'obi': file, 'from': from}, 'flags': {'operation': operations}}",
        ),
        "embedSchemas" => (
            "Omit schemas for all, or give one or more URIs.",
            Some("schemas"),
            "{'args': {'obi': file, 'uri': schemas}}",
        ),
        "addSource" => (
            "This adds the source to the file.",
            None,
            "{'args': {'obi': file, 'key': key}, 'flags': {'from': from}}",
        ),
        "addShortcut" => (
            "This saves a shortcut for the file.",
            None,
            "{'args': {'word': word, 'obi': file}}",
        ),
        "removeShortcut" => (
            "This removes the shortcut.",
            None,
            "{'args': {'word': word}}",
        ),
        "addDelegate" => (
            "Give one or more jobs for the delegate.",
            Some("jobs"),
            "{'args': {'delegate-obi': '-'}, 'flags': {'job': jobs}, 'stdin': document}",
        ),
        "removeDelegate" => ("This removes the delegate.", None, "{'args': {'id': id}}"),
        "pullSource" => (
            "Omit key for all sources, or give one or more names.",
            Some("key"),
            "{'args': {'obi': file, 'key': key}}",
        ),
        "removeContext" => (
            "This removes the full context for the source.",
            None,
            "{'args': {'obi': file, 'source': source}}",
        ),
        "getDocument" => (
            "Omit file for the default destination.",
            None,
            "{'args': {'address': address, 'file': file}}",
        ),
        // Keep nested JSON on stdin, including a single null or array.
        // No input member means no --input flag.
        "callOperation" => (
            "This runs the operation. Omit input to send no value.",
            None,
            concat!(
                "{'args': {'obi': file, 'operation': operation}, ",
                "'flags': {'input': $exists(input) ? '-', 'no-input': true}, ",
                "'stdin': input}"
            ),
        ),
        _ => return Ok(None),
    };
    let mut fields: Vec<_> = shape["properties"]
        .as_object()
        .ok_or_else(|| Error::usage("missing fields in a built-in input declaration"))?
        .keys()
        .map(String::as_str)
        .collect();
    fields.sort_unstable();
    let check = selector.map_or_else(String::new, |key| {
        format!(" and ($not($exists({key})) or $count({key}) > 0)")
    });
    let names = fields.join(", ");
    // The union of the two key sets has exactly this size only when
    // every supplied field is allowed. Inspect keys, including those
    // holding null. A filter over keys can make the evaluator decline
    // an exact integer even where we only copy a nested input to stdin.
    let mut allowed = json!({});
    for field in &fields {
        allowed[*field] = Value::Null;
    }
    let size = fields.len();
    Ok(Some(format!(
        "/* Use only {names}. {guide} */ \
         ($type($) = 'object' and $count($keys($merge([$, {allowed}]))) = {size}{check}) \
         ? {target} : $error('unexpected input member or empty selection')"
    )))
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
