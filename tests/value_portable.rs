use openbindings::{ConformantDocument, Document, JsonValue};
use openbindings_invocation::{
    BindingInvoker, CanActOnKind, CancellationToken, DefaultOperationInvoker, InvocationError,
    InvocationLimits, OperationAddress, OperationRequest, OutputEvent,
};
use openbindings_json_literal::Literal;
use openbindings_jsonata_binding::Jsonata;
use std::{collections::BTreeSet, time::Duration};
fn document(text: &str) -> ConformantDocument {
    Document::parse(text)
        .unwrap()
        .validate()
        .unwrap()
        .conformant()
        .unwrap()
}
fn field(row: &JsonValue, name: &str) -> String {
    row.get(name)
        .map(|v| format!(",\"data\":{}", v.text()))
        .unwrap_or_default()
}
fn case(kind: &str, row: &JsonValue) -> ConformantDocument {
    document(&format!(
        r#"{{"openbindings":"0.2.0","operations":{{"ask":{{}}}},"sources":{{"s":{{"kind":"{kind}"{}}}}},"bindings":{{"b":{{"operation":"ask","source":"s"{}}}}}}}"#,
        field(row, "sourceData"),
        field(row, "data")
    ))
}
fn string(row: &JsonValue, key: &str) -> Option<String> {
    row.get(key).map(|v| v.as_str().unwrap().into_owned())
}
fn list(row: &JsonValue, k: &str) -> Vec<JsonValue> {
    row.get(k)
        .unwrap()
        .elements()
        .unwrap()
        .map(|x| x.to_owned())
        .collect()
}
fn fault(e: &InvocationError) -> String {
    assert_eq!(e.code(), "ERR_REFUSED");
    string(e.data().unwrap(), "reason").unwrap()
}
async fn cases<P: BindingInvoker + CanActOnKind>(
    provider: P,
    kind: &str,
    raw: &str,
    count: usize,
    literal: bool,
) {
    let rows = JsonValue::parse(raw).unwrap();
    assert!(!rows.has_duplicate_names());
    let mut limits = InvocationLimits::default();
    limits.input_capacity = 8;
    let invoker = DefaultOperationInvoker::new(provider)
        .with_limits(limits)
        .unwrap();
    let mut ids = BTreeSet::new();
    let mut differences = vec![];
    for row in rows.view().elements().unwrap() {
        let r = row.to_owned();
        let id = string(&r, "id").unwrap();
        assert!(ids.insert(id.clone()));
        let doc = case(kind, &r);
        let address = OperationAddress::Operation {
            name: "ask".into(),
            selection: None,
        };
        assert_eq!(invoker.select(&doc, &address).unwrap().key(), "b");
        let req = || OperationRequest::operation(doc.clone(), "ask");
        let check = invoker
            .preflight(req(), CancellationToken::new())
            .unwrap()
            .await;
        if let Ok(ok) = &check {
            assert_eq!(ok.binding, "b");
            assert!(ok.challenge.is_none());
        }
        let rejected = check.as_ref().err().map(fault);
        let call = invoker.invoke(req(), CancellationToken::new()).unwrap();
        let control = call.control();
        let (mut tx, mut rx) = call.split();
        let inputs = list(&r, "input");
        let second = string(&r, "refuseOnSecond");
        if second.is_some() {
            assert_eq!(inputs.len(), 2);
            assert!(rejected.is_none());
        }
        for (i, v) in inputs.iter().enumerate() {
            tx.send(v.clone()).await.unwrap();
            if i == 0 && second.is_some() {
                assert!(
                    tokio::time::timeout(Duration::from_secs(1), rx.next())
                        .await
                        .is_err(),
                    "premature refusal: {id}"
                );
            }
        }
        if !literal && rejected.is_none() && second.is_none() {
            assert!(
                tokio::time::timeout(Duration::from_secs(1), rx.next())
                    .await
                    .is_err(),
                "premature: {id}"
            );
            tx.close();
        }
        let mut answers = vec![];
        let mut reason = None;
        let mut author = None;
        loop {
            match tokio::time::timeout(Duration::from_secs(5), rx.next())
                .await
                .unwrap()
                .unwrap()
            {
                OutputEvent::Complete => break,
                OutputEvent::Error(e) => {
                    reason = Some(fault(&e));
                    author = string(e.data().unwrap(), "error");
                    break;
                }
                OutputEvent::Output(v) => answers.push(v),
                other => panic!("{id} {other:?}"),
            }
        }
        assert!(rx.next().await.is_none());
        if literal {
            assert_eq!(control.undelivered_inputs(), Some(inputs.len()));
        }
        let output = list(&r, "output");
        let correct = answers.len() == output.len()
            && answers
                .iter()
                .zip(&output)
                .all(|(v, w)| v.semantic_eq(w) == Some(true))
            && rejected == string(&r, "reject")
            && reason
                == string(&r, "reject")
                    .or(second)
                    .or_else(|| string(&r, "failure"))
            && author == string(&r, "error");
        println!(
            "PORTABLE\t{id}\t{correct}\t{rejected:?}\t{reason:?}\t{author:?}\t{:?}",
            answers.iter().map(|v| v.text()).collect::<Vec<_>>()
        );
        if !correct {
            differences.push(id);
        }
    }
    assert_eq!(ids.len(), count);
    assert!(differences.is_empty(), "{differences:?}");
}
#[tokio::test(start_paused = true)]
async fn literals() {
    cases(
        Literal,
        openbindings_json_literal::KIND,
        include_str!("fixtures/json-literal/cases.json"),
        15,
        true,
    )
    .await;
}
#[tokio::test(start_paused = true)]
async fn expressions() {
    cases(
        Jsonata,
        openbindings_jsonata_binding::KIND,
        include_str!("fixtures/jsonata/cases.json"),
        87,
        false,
    )
    .await;
}
#[tokio::test(start_paused = true)]
async fn interrupted_is_not_clean_close() {
    for cancel in [true, false] {
        let row = JsonValue::parse(r#"{"data":"$error('must not execute')"}"#).unwrap();
        let invoker = DefaultOperationInvoker::new(Jsonata);
        let req =
            OperationRequest::operation(case(openbindings_jsonata_binding::KIND, &row), "ask");
        let call = invoker.invoke(req, CancellationToken::new()).unwrap();
        let control = call.control();
        let (mut tx, mut rx) = call.split();
        tx.send(JsonValue::parse("null").unwrap()).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(1), rx.next())
                .await
                .is_err()
        );
        if cancel {
            control.cancel()
        } else {
            drop(tx)
        }
        match rx.next().await.unwrap() {
            OutputEvent::Error(e) => assert_eq!(e.code(), "ERR_CANCELLED"),
            other => panic!("{other:?}"),
        }
        assert!(rx.next().await.is_none());
        assert!(control.diagnostic().is_none());
    }
}
#[tokio::test(start_paused = true)]
async fn complete_author_text_is_not_cut_at_encoded_16k() {
    for (text, keep) in [
        ("a".repeat(16384), true),
        ("\"".repeat(12000), true),
        ("b".repeat(16385), false),
        ("\0".repeat(12000), false),
    ] {
        let row = JsonValue::parse(r#"{"data":"$error($)"}"#).unwrap();
        let invoker = DefaultOperationInvoker::new(Jsonata);
        let req =
            OperationRequest::operation(case(openbindings_jsonata_binding::KIND, &row), "ask");
        let call = invoker.invoke(req, CancellationToken::new()).unwrap();
        let (mut tx, mut rx) = call.split();
        tx.send(JsonValue::parse(serde_json::to_string(&text).unwrap()).unwrap())
            .await
            .unwrap();
        tx.close();
        let Some(OutputEvent::Error(error)) = rx.next().await else {
            panic!("wanted refusal")
        };
        assert_eq!(fault(&error), "failed");
        let author = string(error.data().unwrap(), "error");
        println!(
            "MESSAGE {} {} {:?}",
            text.len(),
            keep,
            author.as_ref().map(String::len)
        );
        assert!(author == keep.then_some(text));
        assert!(rx.next().await.is_none());
    }
}
