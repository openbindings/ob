//! The command treats no selector words as a request for every entry.
use super::{FILE, Value, json};
use openbindings::JsonValue;

// The historical partial caller used embedded programs. Keep it as a migration
// negative only. Exercise the current serialized maps for invocation.
#[test]
fn closed_and_nonempty_are_checked_on_every_delivery() {
    let cli = ob_usage::read(FILE.as_bytes()).unwrap();
    let doc: Value = serde_json::from_slice(&super::document().unwrap()).unwrap();
    let parse = |value: Value| JsonValue::parse(value.to_string()).unwrap();
    let data = |op: &str| parse(doc["bindings"][op]["data"].clone());
    let copy = data("copyOperations");
    let binding = ob_usage::Binding::new(&cli, Some(copy.view())).unwrap();
    let first = parse(json!({"file":"t","from":"d","operations":["a"]}));
    for bad in [json!({"operations":[]}), json!({"operation":null})] {
        assert!(
            binding
                .run_values(&[first.clone(), parse(bad)], None)
                .is_err()
        );
    }
    let call = data("callOperation");
    let binding = ob_usage::Binding::new(&cli, Some(call.view())).unwrap();
    let first = parse(json!({"file":"a","operation":"b"}));
    let second = parse(json!({"input":null}));
    let run = binding
        .run_values(&[first.clone(), second.clone()], None)
        .unwrap();
    assert_eq!(run.input.as_deref(), Some(&b"null"[..]));
    assert_eq!(
        run.words
            .iter()
            .filter(|w| w.starts_with("--input"))
            .count(),
        1
    );
    assert!(
        binding
            .run_values(&[first, second.clone(), second], None)
            .is_err()
    );
    let remove = data("removeContext");
    let binding = ob_usage::Binding::new(&cli, Some(remove.view())).unwrap();
    let extra = parse(json!({"file":"t","source":"s","operation":"read"}));
    assert!(binding.run(Some(&extra), None).is_err());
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
        assert!(refusal.message.contains("at least one item"));
        // Only the operation can explain the effect of omitting its selector.
        let guide = doc["operations"][operation]["description"]
            .as_str()
            .unwrap();
        assert!(guide.contains(&format!("Omit {member} for all")));
    }
}
