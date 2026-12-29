//! The command treats no selector words as a request for every entry.
use super::{FILE, Value, json};
#[path = "../../../tests/support/partial_bindings.rs"]
mod partial;
use openbindings::JsonValue;

#[test]
fn empty_selection_and_absent_selection_are_distinct() {
    let cli = ob_usage::read(FILE.as_bytes()).unwrap();
    for (operation, member) in [
        ("copyOperations", "operations"),
        ("pullSource", "key"),
        ("embedSchemas", "schemas"),
    ] {
        let data: Value = serde_json::from_str(partial::binding(operation).unwrap()).unwrap();
        let parsed = JsonValue::parse(data.to_string()).unwrap();
        let binding = ob_usage::Binding::new(&cli, Some(parsed.view())).unwrap();
        let run = |input: Value| {
            let input = JsonValue::parse(input.to_string()).unwrap();
            binding.run(Some(&input), None)
        };
        let base = json!({"file": "target", "from": "donor"});
        let omitted = run(base.clone()).unwrap();
        let selected = |value: Value| {
            let mut obj = base.clone();
            obj[member] = value;
            run(obj)
        };
        let one = selected(json!("[]")).unwrap();
        assert_ne!(one.words, omitted.words);
        assert_eq!(selected(json!(["[]"])).unwrap().words, one.words);
        let several = selected(json!(["left", "right"])).unwrap();
        assert_ne!(several.words, omitted.words);
        assert_ne!(several.words, one.words);
        let mut partial = base.clone();
        partial["unrelated"] = json!(true);
        assert_eq!(run(partial).unwrap().words, omitted.words);
        assert!(run(json!([base])).is_err(), "{operation}");
        for bad in [json!(null), json!([null]), json!([["left"]]), json!([])] {
            assert!(selected(bad.clone()).is_err(), "{operation}: {bad}");
        }
    }
}

#[test]
fn written_selectors_preserve_scalar_and_array_names() {
    let cli = ob_usage::read(FILE.as_bytes()).unwrap();
    let doc: Value = serde_json::from_slice(&super::document().unwrap()).unwrap();
    for (operation, member, base) in [
        (
            "copyOperations",
            "operations",
            json!({"file":"target","from":"donor"}),
        ),
        ("pullSource", "key", json!({"file":"target"})),
        ("embedSchemas", "schemas", json!({"file":"target"})),
    ] {
        let parsed = JsonValue::parse(doc["bindings"][operation]["data"].to_string()).unwrap();
        let binding = ob_usage::Binding::new(&cli, Some(parsed.view())).unwrap();
        let run = |input: Value| {
            let input = JsonValue::parse(input.to_string()).unwrap();
            binding.run(Some(&input), None)
        };
        let omitted = run(base.clone()).unwrap();
        let selected = |value: Value| {
            let mut obj = base.clone();
            obj[member] = value;
            run(obj)
        };
        let literal = selected(json!("[]")).unwrap();
        assert_ne!(literal.words, omitted.words);
        assert_eq!(selected(json!(["[]"])).unwrap().words, literal.words);
        let pair = selected(json!(["left", "right"])).unwrap();
        assert_ne!(pair.words, omitted.words);
        assert_ne!(pair.words, literal.words);
        for bad in [json!(null), json!([null]), json!([["left"]]), json!([])] {
            assert!(selected(bad.clone()).is_err(), "{operation}: {bad}");
        }
        assert!(run(json!([base])).is_err());
        let Err(refusal) = selected(json!([])) else {
            panic!("{operation}")
        };
        assert!(refusal.message.contains(&format!("Omit {member} for all")));
    }
}
