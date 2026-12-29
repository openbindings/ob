//! Successful calls of these commands usually write only to stderr.
//! Empty text on stdout is one value under US77-070. US77-052 lets
//! an output expression leave it out while keeping any other text.
#[cfg(test)]
use super::{FILE, document};
use super::{Value, json};

pub(super) fn for_command(data: &mut Value) {
    if matches!(
        data["command"].as_str(),
        Some("shortcut add" | "shortcut remove" | "delegate remove" | "context remove")
    ) {
        data["output"] = json!("$ != '' ? $");
    }
}

#[test]
fn only_empty_text_on_a_successful_silent_command_gives_no_output() {
    use ob_tool::{Outcome, Status, Tail};
    use openbindings::{JsonLimits, JsonValue};
    let cli = ob_usage::read(FILE.as_bytes()).unwrap();
    let doc: Value = serde_json::from_slice(&document().unwrap()).unwrap();
    for key in [
        "addShortcut",
        "removeShortcut",
        "removeDelegate",
        "removeContext",
    ] {
        let parsed = JsonValue::parse(doc["bindings"][key]["data"].to_string()).unwrap();
        let bound = ob_usage::Binding::new(&cli, Some(parsed.view())).unwrap();
        let result = |status, text: &str| {
            bound.answer(
                &Outcome {
                    status: Status::Exit(status),
                    output: Ok(text.as_bytes().to_vec()),
                    messages: Tail {
                        bytes: b"ordinary diagnostic".to_vec(),
                        omitted: 0,
                    },
                },
                JsonLimits::default(),
            )
        };
        assert!(result(0, "").unwrap().is_none());
        for text in ["雪", "\n", "0", "0\n", "  ", "a\nb"] {
            let value = result(0, text).unwrap().unwrap();
            assert_eq!(value.view().as_str().as_deref(), Some(text));
        }
        assert_eq!(result(2, "unexpected").unwrap_err().code, ob_usage::STATUS);
    }
}
