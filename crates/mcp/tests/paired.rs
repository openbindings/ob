//! Both catalogs go through the same MCP server. Only the adapter projects the 'n' member.
use mcp_protocol::{
    opening::{Opening, Said},
    server::{Catalog, Declaration, Decoded, result},
};
use openbindings::{Document, JsonValue};
use openbindings_mcp::{
    Revision,
    data::{Input, Output, Server},
    expose::{About, Encoder, Entry, Values, generate},
};

fn json(s: &str) -> JsonValue {
    JsonValue::parse(s).unwrap()
}

fn compare<C: Catalog>(catalog: &C, rev: Revision) -> JsonValue {
    let offer =
        Opening::new(json(r#"{"name":"probe","version":"1"}"#).view(), &[rev], None).unwrap();
    let Said::Result(listed) = offer.answer(rev, "tools/list", None, catalog, None, None) else {
        panic!()
    };
    for bad in [r#"{"name":"echo","arguments":[]}"#, r#"{"name":"missing","arguments":{}}"#] {
        assert!(matches!(catalog.decode(&json(bad), rev), Decoded::RpcError { code: -32602, .. }));
    }
    listed
}

#[test]
fn catalogs_share_protocol_and_reject_malformed_calls_before_mapping() {
    let doc=Document::from_json(json(r#"{"openbindings":"0.2.0","operations":{"echo":{"input":{"type":"integer"},"output":{"type":"integer"}}}}"#)).validate().unwrap().conformant().unwrap();
    let endpoint = Server::Command { command: "unstarted".into(), args: vec![] }.into();
    let entry = Entry {
        operation: "echo".into(),
        tool: None,
        key: None,
        input: Input::Member("n".into()),
        output: Output::Member("n".into()),
        values: Some(Values::One),
        include_failure_data: false,
        task: None,
        parameter_headers: vec![],
        about: About::default(),
    };
    let req = json(r#"{"name":"echo","arguments":{"n":9007199254740993}}"#);
    for rev in Revision::ALL {
        let mapped = generate(&doc, std::slice::from_ref(&entry), &[rev], &endpoint).unwrap();
        let listed = compare(&mapped, rev);
        let plain =
            vec![Declaration::new(listed.view().at("/tools/0").unwrap().to_owned()).unwrap()];
        assert_eq!(compare(&plain, rev).text(), listed.text());
        let Decoded::Invoke { input: Some(raw), .. } = plain.decode(&req, rev) else { panic!() };
        let Decoded::Invoke { input, exposed } = mapped.decode(&req, rev) else { panic!() };
        let n = input.into_value().unwrap();
        assert_eq!(n.text(), "9007199254740993");
        let mut encoder = Encoder::new(exposed, rev).checking(|x| x.text() == "9007199254740993");
        assert!(encoder.value(n).is_none());
        let encoded = encoder.end(Ok(()));
        let plain_reply = result(rev, None, Some(&raw), false);
        assert_eq!(
            encoded.get("structuredContent").unwrap().text(),
            plain_reply.get("structuredContent").unwrap().text()
        );
        let extra = json(r#"{"name":"echo","arguments":{"n":1,"extra":2}}"#);
        assert!(matches!(mapped.decode(&extra, rev), Decoded::Answer(_)));
    }
}
