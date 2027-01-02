//! MCP-018 uses the fixed empty object at the MCP-029 join site.
use openbindings::JsonValue;
use openbindings_mcp::request::{Bound, Unplaced, read_request};

#[test]
fn both_tool_spellings_join_one_object_without_losing_repeated_names() {
    for binding in [
        r#"{"tool":"echo","input":"arguments","output":"structured"}"#,
        r#"{"request":"tools/call","params":{"name":"echo","arguments":{}},"input":{"to":"/arguments"},"output":{"from":"/structuredContent"}}"#,
    ] {
        let data = JsonValue::parse(binding).unwrap();
        let Bound::Request(req) = read_request(Some(&data)).unwrap() else {
            panic!("request")
        };
        for bad in [
            r#"{"x":1,"x":2}"#,
            r#"{"x":1,"\u0078":1}"#,
            "false",
            "null",
            "[]",
        ] {
            let value = JsonValue::parse(bad).unwrap();
            assert!(
                matches!(req.place(Some(&value)), Err(Unplaced::Value)),
                "{binding} {bad}"
            );
        }
        for object in [None, Some("{}"), Some(r#"{"x":1,"y":9007199254740993}"#)] {
            let value = object.map(|s| JsonValue::parse(s).unwrap());
            let placed = req.place(value.as_ref()).unwrap();
            assert_eq!(
                placed.get("arguments").unwrap().text(),
                object.unwrap_or("{}")
            );
        }
    }
}

#[test]
fn member_names_are_literal_and_a_present_null_is_not_absent() {
    for (member, pointer) in [("", "/arguments/"), ("a/~", "/arguments/a~1~0")] {
        for binding in [
            format!(r#"{{"tool":"echo","input":{{"member":"{member}"}},"output":"structured"}}"#),
            format!(r#"{{"request":"tools/call","params":{{"name":"echo","arguments":{{}}}},"input":{{"to":"{pointer}"}},"output":{{"from":"/structuredContent"}}}}"#),
        ] {
            let data = JsonValue::parse(&binding).unwrap();
            let Bound::Request(req) = read_request(Some(&data)).unwrap() else { panic!("request") };
            let absent = req.place(None).unwrap();
            assert_eq!(absent.get("arguments").unwrap().text(), "{}");
            let null = JsonValue::parse("null").unwrap();
            let placed = req.place(Some(&null)).unwrap();
            assert_eq!(placed.get("arguments").unwrap().get(member).unwrap().text(), "null");
        }
    }
}

#[test]
fn marked_parameters_still_require_safe_integers() {
    use openbindings_mcp::wire::parameter_fields;
    let marked = vec![("Count".to_owned(), "/count".to_owned())];
    for (token, allowed) in [
        ("-9007199254740992", false),
        ("-9007199254740991", true),
        ("9007199254740991", true),
        ("9007199254740992", false),
    ] {
        let args = JsonValue::parse(format!(r#"{{"count":{token}}}"#)).unwrap();
        assert_eq!(parameter_fields(&marked, Some(&args)).is_ok(), allowed);
    }
}
