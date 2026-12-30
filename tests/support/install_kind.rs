// Test-only kind. A bridge binds each operation to a fixed local function.
// Its source data supplies its advertised kind and the operations it supports.
#[path = "job_contract.rs"]
pub(crate) mod job_contract;
use crate::{
    install::bridge::Task,
    kinds::{CallEnd, Explanation, Provider, Registry},
};
use openbindings::JsonValue;
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CancellationToken, ContextChallenge, INVOKE_BINDING,
    InvocationError, PREFLIGHT_BINDING, ProviderIo,
};
use openbindings_kind_description::{
    CHECK_SOURCE, CheckFailure, CheckResult, CheckSourceRequest, DESCRIBE_KIND,
    DescribeKindRequest, KindDescription, KindDescriptor, KindSummary, LIST_KINDS, SourceChecker,
};
use openbindings_source_pull::{PULL_SOURCE, PullFailure, PullOutcome, PullRequest, SourcePuller};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    future::{Ready, ready},
    rc::Rc,
};

pub(crate) use crate::task_fixture::KIND;
#[derive(Clone, Default)]
pub(crate) struct Local {
    pub calls: Rc<Cell<usize>>,
    pub pull_prefix: Rc<RefCell<Option<String>>>,
    pub prompted: Rc<Cell<usize>>,
    /// Whether the built-in kind's own calls execute what their data names.
    pub executes: bool,
    /// What its transport recorded of the requests of the last call.
    pub record: Rc<RefCell<Explanation>>,
}
impl Local {
    fn context(
        &self,
        kind: &str,
        request: openbindings::JsonRef<'_>,
    ) -> Result<(), InvocationError> {
        let supplied = request.get("context");
        if kind != "test.gated@1" {
            assert!(supplied.is_none(), "a caller context reached the bridge");
            return Ok(());
        }
        if let Some(supplied) = supplied {
            assert_eq!(
                supplied.get("answer").unwrap().as_str().as_deref(),
                Some("for this bridge only")
            );
            self.prompted.set(self.prompted.get() + 1);
            return Ok(());
        }
        Err(InvocationError::challenge(challenge()))
    }
}
fn challenge() -> ContextChallenge {
    ContextChallenge::try_from(exact(json!({
        "message": "The test bridge needs an answer.", "schema": {"type": "object"}
    })))
    .unwrap()
}
pub(crate) fn registry(local: Local) -> Registry {
    let mut registry = Registry::default();
    let record = local.record.clone();
    let local = Rc::new(local);
    registry.register(
        Provider::new(KIND, "built-in", local.clone())
            .with_checker(local.clone())
            .with_puller(local.clone(), 0)
            .with_invoker(local, 0)
            .with_explanation(Rc::new(move |end, _| match end {
                CallEnd::Invocation { .. } => record.borrow().clone(),
                CallEnd::Preflight(..) | CallEnd::Challenge(_) => Explanation::default(),
            })),
    );
    registry
}
fn exact(v: Value) -> JsonValue {
    JsonValue::parse(v.to_string()).unwrap()
}
fn description(kind: &str, operations: &[impl AsRef<str> + serde::Serialize]) -> JsonValue {
    let mut result = json!({"kind":kind,"description":"A test-only kind","supports":operations});
    for (key, short) in [
        (CHECK_SOURCE, "check"),
        (PULL_SOURCE, "pull"),
        (INVOKE_BINDING, "invoke"),
    ] {
        if operations.iter().any(|operation| operation.as_ref() == key) {
            result[short] = json!({"description":"Calls the test fixture.","executes":false});
        }
    }
    exact(result)
}
impl KindDescriptor for Local {
    type Error = InvocationError;
    type List<'a> = Ready<Result<Vec<KindSummary>, Self::Error>>;
    type Describe<'a> = Ready<Result<KindDescription, Self::Error>>;
    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        ready(Ok(vec![
            KindSummary::from_json(exact(
                json!({"kind":KIND,"supports":[CHECK_SOURCE,PULL_SOURCE,INVOKE_BINDING]}),
            ))
            .unwrap(),
        ]))
    }
    fn handle_describe_kind(
        &self,
        r: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        assert_eq!(r.kind().as_str().as_deref(), Some(KIND));
        let mut described: Value = serde_json::from_str(
            &description(KIND, &[CHECK_SOURCE, PULL_SOURCE, INVOKE_BINDING]).text(),
        )
        .unwrap();
        described["invoke"]["executes"] = self.executes.into();
        ready(Ok(KindDescription::from_json(exact(described)).unwrap()))
    }
}
impl SourceChecker for Local {
    type Error = InvocationError;
    type Check<'a> = Ready<Result<CheckResult, CheckFailure<Self::Error>>>;
    fn handle_check_source(&self, r: CheckSourceRequest, _: CancellationToken) -> Self::Check<'_> {
        ready(Ok(
            CheckResult::from_json(r.value().value().clone()).unwrap()
        ))
    }
}
const PULL: &str = r#"{"additions":{},"report":{"exhaustive":true,"added":[],"existing":[{"binding":"echo.remote","status":"current"}]}}"#;
impl SourcePuller for Local {
    type Error = InvocationError;
    type Pull<'a> = Ready<Result<PullOutcome, PullFailure<Self::Error>>>;
    fn handle_pull_source(&self, _: PullRequest, _: CancellationToken) -> Self::Pull<'_> {
        ready(Ok(
            PullOutcome::from_json(JsonValue::parse(PULL).unwrap()).unwrap()
        ))
    }
}
impl BindingInvoker for Local {
    type Invoke<'a> = Task<'a, Result<(), InvocationError>>;
    type Preflight<'a> = Ready<Result<Option<ContextChallenge>, InvocationError>>;
    fn handle_preflight<'a>(
        &'a self,
        _: BindingRequest,
        _: CancellationToken,
    ) -> Self::Preflight<'a> {
        ready(Ok(None))
    }
    fn handle_invoke<'a>(
        &'a self,
        r: BindingRequest,
        mut io: ProviderIo,
        _: CancellationToken,
    ) -> Self::Invoke<'a> {
        Box::pin(async move {
            self.calls.set(self.calls.get() + 1);
            // A call that sends no request records none.
            *self.record.borrow_mut() = Explanation::default();
            assert!(r.context.is_none(), "transport received caller context");
            let binding = r.interface.binding(&r.binding).unwrap();
            let call = binding.data().unwrap();
            let source = binding.source().data().unwrap();
            let kind = source.get("kind").unwrap().as_str().unwrap();
            let supports: Vec<_> = source
                .get("supports")
                .unwrap()
                .elements()
                .unwrap()
                .map(|v| v.as_str().unwrap())
                .collect();
            let operation = call.view().as_str().unwrap();
            let value = match &*operation {
                LIST_KINDS => {
                    assert!(io.next().await.is_none());
                    exact(json!([{"kind":kind,"supports":supports}]))
                }
                DESCRIBE_KIND => {
                    assert_eq!(
                        io.next()
                            .await
                            .unwrap()
                            .get("kind")
                            .unwrap()
                            .as_str()
                            .as_deref(),
                        Some(&*kind)
                    );
                    description(&kind, &supports)
                }
                CHECK_SOURCE => {
                    let request = io.next().await.unwrap();
                    if self.context(&kind, request.view()).is_err() {
                        return io
                            .send(exact(json!({"challenge": challenge().value().value()})))
                            .await;
                    }
                    CheckSourceRequest::new(kind, request.get("data").map(|v| v.to_owned()), None)
                        .unwrap()
                        .value()
                        .value()
                        .clone()
                }
                PULL_SOURCE => {
                    let request = io.next().await.unwrap();
                    *self.pull_prefix.borrow_mut() = request
                        .get("keyPrefix")
                        .and_then(|p| p.as_str())
                        .map(std::borrow::Cow::into_owned);
                    if self.context(&kind, request.view()).is_err() {
                        return io
                            .send(exact(json!({"challenge": challenge().value().value()})))
                            .await;
                    }
                    assert!(request.get("interface").is_some());
                    JsonValue::parse(PULL).unwrap()
                }
                PREFLIGHT_BINDING => {
                    let request = io.next().await.unwrap();
                    assert!(request.get("context").is_none());
                    if kind == "test.gated@1" {
                        challenge().value().value().clone()
                    } else {
                        JsonValue::parse("null").unwrap()
                    }
                }
                INVOKE_BINDING => {
                    let frame = io.next().await.unwrap();
                    assert_eq!(frame.get("kind").unwrap().as_str().as_deref(), Some("open"));
                    if let Err(error) = self.context(&kind, frame.get("input").unwrap()) {
                        let error = error.to_json().unwrap();
                        return io
                            .send(
                                JsonValue::parse(format!(
                                    r#"{{"kind":"error","error":{}}}"#,
                                    error.text()
                                ))
                                .unwrap(),
                            )
                            .await;
                    }
                    while let Some(frame) = io.next().await {
                        match frame.get("kind").unwrap().as_str().as_deref().unwrap() {
                            "input" => {
                                let value = frame.get("value").unwrap().text();
                                io.send(
                                    JsonValue::parse(format!(
                                        r#"{{"kind":"output","value":{value}}}"#
                                    ))
                                    .unwrap(),
                                )
                                .await?;
                            }
                            "close" => break,
                            _ => return Err(InvocationError::frame_protocol()),
                        }
                    }
                    exact(json!({"kind":"complete"}))
                }
                "fail" => return Err(InvocationError::execution_failed()),
                // These ask for a token first, and then say it again in what is no answer:
                // in the words of an error, in two names of its data, or as a member.
                "repeats" | "repeats-in-names" | "unfit" | "call-ends" | "call-unfit" => {
                    let request = io.next().await.unwrap();
                    let is_call = operation.starts_with("call-");
                    let request = request.get("input").unwrap_or(request.view());
                    let Some(given) = request.get("context") else {
                        let schema = json!({"type": "object", "required": ["token"],
                            "properties": {"token": {"type": "string", "writeOnly": true}}});
                        let asks = json!({"message": "A token is needed.", "schema": schema});
                        let error = json!({"code": "CONTEXT_REQUIRED", "data": &asks});
                        let frame = json!({"kind": "error", "error": error});
                        return io.send(exact(if is_call { frame } else { asks })).await;
                    };
                    let token = given.get("token").unwrap().as_str().unwrap().into_owned();
                    let encoded = token.replace('-', "%2D");
                    let data = match &*operation {
                        "unfit" => {
                            let answer = json!({"message": "x", "schema": {}, &token: true});
                            return io.send(exact(answer)).await;
                        }
                        "call-unfit" => {
                            let frame = json!({"kind": "output", "value": 1, &token: true});
                            return io.send(exact(frame)).await;
                        }
                        "repeats-in-names" => json!({&encoded: 1, &token: 2}),
                        _ => format!("nobody has bearer%20{token}").into(),
                    };
                    return Err(InvocationError::new("fixture.unknown", Some(exact(data))).unwrap());
                }
                // The API the delegate is reached through needs credentials.
                "context" => return Err(InvocationError::challenge(challenge())),
                // A refusal that carries nothing: the kind says why through
                // ob's hook.
                "refused" => {
                    self.record.borrow_mut().words = Some(
                        if io.next().await.is_some() {
                            "the test transport carries no value"
                        } else {
                            "the test transport carries no call without a value"
                        }
                        .to_string(),
                    );
                    return Err(InvocationError::refused());
                }
                // Failures that carry nothing, which what the kind's
                // transport recorded says: nothing listens where the
                // delegate should be, or the delegate answered unusably.
                "unsent" => {
                    *self.record.borrow_mut() = Explanation {
                        unreached: true, words: Some("the call was not sent to http://127.0.0.1:9: connection or TLS establishment failed".into()),
                        ..Default::default()
                    };
                    return Err(InvocationError::execution_failed());
                }
                "answered" => {
                    *self.record.borrow_mut() = Explanation {
                        service_answered: true,
                        words: Some("http://127.0.0.1:9 answered with status 500".into()),
                        ..Default::default()
                    };
                    return Err(InvocationError::new("test.status", None).unwrap());
                }
                // A delegate that answers with a value no operation returns.
                "two-answers" => {
                    let _ = io.next().await;
                    io.send(exact(json!([]))).await?;
                    exact(json!([]))
                }
                "garbage" => {
                    let _ = io.next().await;
                    exact(json!({"kind": 5, "added": "x"}))
                }
                // What the built-in OpenAPI kind answers when nothing
                // listens where the delegate should be.
                "down" => {
                    return Err(InvocationError::new(
                        "fixture.openapi.unreachable",
                        Some(
                            JsonValue::string(
                                "Could not connect to 127.0.0.1:9, so the request was not sent.",
                            )
                            .unwrap(),
                        ),
                    )
                    .unwrap());
                }
                // What it answers when the delegate took the call and its
                // process exited before answering.
                "exited" => {
                    let _ = io.next().await;
                    return Err(InvocationError::new(
                        "fixture.openapi.http",
                        Some(
                            JsonValue::string(
                                "The exchange with 127.0.0.1:9 failed before a response arrived.",
                            )
                            .unwrap(),
                        ),
                    )
                    .unwrap());
                }
                // A delegate that answered, unusably, with a message.
                "status" => {
                    return Err(InvocationError::new(
                        "fixture.openapi.status",
                        Some(
                            JsonValue::string(
                                "The API returned HTTP status 500, which the operation does not declare.",
                            )
                            .unwrap(),
                        ),
                    )
                    .unwrap());
                }
                // A delegate that accepts the call and never answers.
                "hang" => {
                    std::future::pending::<()>().await;
                    return Err(InvocationError::execution_failed());
                }
                _ => return Err(InvocationError::frame_protocol()),
            };
            io.send(value).await
        })
    }
}

pub(crate) fn bridge_document(
    name: &str,
    version: &str,
    kind: &str,
    supports: &[&str],
) -> openbindings::ConformantDocument {
    let mut doc: Value = serde_json::from_str(job_contract::invoke()).unwrap();
    let pull: Value = serde_json::from_str(job_contract::pull()).unwrap();
    // checkSource is optional for a delegate: carry it only where the bridge checks.
    let check: Value =
        serde_json::from_str(include_str!("../fixtures/install/check-source.json")).unwrap();
    let optional = if supports.contains(&CHECK_SOURCE) {
        Some(&check)
    } else {
        None
    };
    for k in ["operations", "schemas"] {
        for part in std::iter::once(&pull).chain(optional) {
            doc[k]
                .as_object_mut()
                .unwrap()
                .extend(part[k].as_object().unwrap().clone());
        }
    }
    doc["name"] = name.into();
    doc["version"] = version.into();
    doc["sources"] = json!({"local":{"kind":KIND,"data":{"kind":kind,"supports":supports}}});
    let ops: Vec<_> = doc["operations"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    for op in ops {
        doc["bindings"][&op] = json!({"operation":op,"source":"local","data":op});
    }
    openbindings::validate_document(doc.to_string().as_bytes())
        .unwrap()
        .conformant()
        .unwrap()
}
/// An invoke delegate for test.remote@1 whose own binding for invokeBinding
/// has `data`: the way the test transport ends that call. Some ways are for
/// preflightBinding.
pub(crate) fn bridge_carrying(data: &str) -> openbindings::ConformantDocument {
    let document = bridge_document("Echo", "1", "test.remote@1", &[INVOKE_BINDING]);
    let mut document: Value = serde_json::from_slice(&document.as_bytes()).unwrap();
    let operation = match data {
        "repeats" | "repeats-in-names" | "unfit" => PREFLIGHT_BINDING,
        _ => INVOKE_BINDING,
    };
    document["bindings"][operation]["data"] = data.into();
    if data.ends_with("unfit") {
        // The answer reaches ob unchecked then.
        let operation = &mut document["operations"][operation];
        operation.as_object_mut().unwrap().remove("output");
    }
    openbindings::validate_document(document.to_string().as_bytes())
        .unwrap()
        .conformant()
        .unwrap()
}

/// An inconsistent descriptor for the command guards a conformant built-in never reaches.
pub(crate) struct RefusingDescriptor(pub Option<Vec<KindSummary>>);
impl KindDescriptor for RefusingDescriptor {
    type Error = std::io::Error;
    type List<'a> = Ready<Result<Vec<KindSummary>, Self::Error>>;
    type Describe<'a> = Ready<Result<KindDescription, Self::Error>>;
    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        ready(
            self.0
                .clone()
                .ok_or_else(|| std::io::Error::other("fixture list unavailable")),
        )
    }
    fn handle_describe_kind(
        &self,
        _: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        ready(Err(std::io::Error::other("fixture descriptor unavailable")))
    }
}
