use mcp_protocol::{
    JsonValue, Revision,
    client::Cursor,
    output::{OutputSchema, Problem},
    server::Declaration,
    tasks::{Called, NewTask, Tasks, Waiting},
};

fn json(s: &str) -> JsonValue {
    JsonValue::parse(s).unwrap()
}
#[test]
fn repeat_cursor_is_not_an_instruction_to_repeat() {
    let mut cursor = Cursor::default();
    let page = json(r#"{"nextCursor":"opaque"}"#);
    assert!(cursor.advance(&page).unwrap());
    assert!(cursor.advance(&page).is_err());
}
#[test]
fn cancellation_ends_one_pending_task_and_discards_late_completion() {
    let catalog=vec![Declaration::new(json(r#"{"name":"echo","inputSchema":{"type":"object"},"execution":{"taskSupport":"optional"}}"#)).unwrap()];
    let mut tasks = Tasks::new(&catalog, 1, false).unwrap();
    let req = json(r#"{"name":"echo","arguments":{},"task":{"ttl":10000}}"#);
    let now = || "2026-12-30T00:00:00Z".to_string();
    let call = tasks.call(&catalog, &req, Revision::Legacy2025, |ttl| NewTask {
        id: "probe".into(),
        whose: "local".into(),
        now: now(),
        ttl,
    });
    assert!(matches!(call, Called::Begun { work: Some(_), .. }));
    let params = json(r#"{"taskId":"probe"}"#);
    let mut send = |id: &str, method| {
        tasks
            .answer(
                Waiting { session: 1, id: id.into() },
                "local",
                method,
                Some(params.view()),
                now(),
            )
            .unwrap()
    };
    assert!(send("1", "tasks/result").replies.is_empty());
    let ended = send("2", "tasks/cancel");
    assert!(ended.cancels);
    assert_eq!(ended.replies.len(), 2);
    assert_eq!(ended.replies[1].to.id, "1");
    assert!(!send("3", "tasks/cancel").cancels);
    assert!(tasks.finished("probe", Ok(json("{}")), now()).is_empty());
}

#[test]
fn checked_value_has_all_members_and_its_exact_number() {
    let declaration = json(r#"{"outputSchema":{"type":"object"}}"#);
    let schema = OutputSchema::from_tool(&declaration);
    let value =
        json(r#"{"structuredContent":{"n":9007199254740993,"unexpected":1}}"#).as_object().unwrap();
    let missing = json("{}").as_object().unwrap();
    for rev in Revision::ALL {
        assert_eq!(
            schema.check_with(
                &value,
                rev,
                || Ok(()),
                |schema, value| {
                    assert_eq!(schema.text(), r#"{"type":"object"}"#);
                    assert_eq!(value.get("n").unwrap().text(), "9007199254740993");
                    if value.get("unexpected").is_some() { Err(Problem::Mismatch) } else { Ok(()) }
                }
            ),
            Err(Problem::Mismatch)
        );
        assert_eq!(
            schema.check_with(&missing, rev, || Ok(()), |_, _| panic!()),
            Err(Problem::Missing)
        );
    }
}
