use super::*;
use dynamic_openapi_client::{
    Cancellation, Header, Outcome,
    transport::{
        BodyState, HeaderDelivery, HostCapabilities, PreparedRequest, Provenance, ResponseInput,
        TransportResult, UploadState,
    },
};
use openbindings::{ConformantDocument, Document};
use openbindings_context::Context;
use openbindings_invocation::{
    BindingInvokerExt, BindingRequest, CancellationToken, InvocationError, OutputEvent,
};
use openbindings_kind_description::{
    CheckFailure, CheckSourceRequest, KindError, SourceCheckerExt,
};
use openbindings_source_pull::{PullRequest, SourcePullerExt};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::VecDeque};

const SPEC: &str = include_str!("../fixtures/kinds/tasks.openapi.json");
const URL: &str = "https://api.example.com/openapi.json";
const EXACT: &str = r#"{"id":1234567890123456789012345678901234567890,"scale":1.2300e-9}"#;

struct Reply {
    status: u16,
    ty: &'static str,
    body: Vec<u8>,
    state: BodyState,
    /// No response: the transport failed with this fixed detail.
    failed: Option<&'static str>,
}
impl Reply {
    fn json(status: u16, body: &str) -> Self {
        Self {
            status,
            ty: "application/json",
            body: body.as_bytes().to_vec(),
            state: BodyState::Complete,
            failed: None,
        }
    }
    /// The native transport's failure, with its fixed detail.
    fn failed(detail: &'static str) -> Self {
        Self {
            failed: Some(detail),
            ..Self::json(0, "")
        }
    }
}
#[derive(Default)]
struct Memory {
    replies: RefCell<VecDeque<Reply>>,
    requests: RefCell<Vec<PreparedRequest>>,
}
impl Memory {
    fn reply(&self, r: Reply) {
        self.replies.borrow_mut().push_back(r);
    }
    fn calls(&self) -> usize {
        self.requests.borrow().len()
    }
}
impl http::Transport for Memory {
    async fn send(&self, request: &PreparedRequest, token: Cancellation) -> Result<Outcome> {
        Ok(request
            .invoke(token, &HostCapabilities::programmable(), |prepared, _| {
                self.requests.borrow_mut().push(prepared);
                let r = self
                    .replies
                    .borrow_mut()
                    .pop_front()
                    .expect("unexpected HTTP request");
                if let Some(detail) = r.failed {
                    return std::future::ready(TransportResult {
                        response: None,
                        upload: UploadState::Unknown,
                        error_detail: Some(detail.into()),
                    });
                }
                let mut response = ResponseInput::new(
                    r.status,
                    vec![Header::new("Content-Type", r.ty)],
                    r.body.into(),
                    r.state,
                    Provenance::Wire,
                );
                response.header_delivery = HeaderDelivery::Complete;
                std::future::ready(TransportResult {
                    response: Some(response),
                    upload: UploadState::Complete,
                    error_detail: None,
                })
            })
            .await)
    }
}
fn api() -> OpenApi<Memory> {
    OpenApi(Memory::default(), source::Kept::default())
}
fn doc(data: Value) -> ConformantDocument {
    Document::parse(
        json!({"openbindings":"0.2.0","operations":{},"sources":{"api":{"kind":KIND,"data":data}}})
            .to_string(),
    )
    .unwrap()
    .validate()
    .unwrap()
    .conformant()
    .unwrap()
}
fn checked(data: Value) -> CheckSourceRequest {
    CheckSourceRequest::new(
        KIND,
        Some(JsonValue::parse(data.to_string()).unwrap()),
        None,
    )
    .unwrap()
}
fn ctx(value: Value) -> Context {
    Context::try_from(JsonValue::parse(value.to_string()).unwrap()).unwrap()
}
fn spec() -> Value {
    serde_json::from_str(SPEC).unwrap()
}
async fn pulled(api: &OpenApi<Memory>, source: Value) -> ConformantDocument {
    api.pull_source(
        PullRequest::new(doc(source), "api"),
        CancellationToken::new(),
    )
    .await
    .unwrap()
    .1
}
async fn invoke<P: openbindings_invocation::BindingInvoker>(
    api: &P,
    req: BindingRequest,
    inputs: &[&str],
) -> std::result::Result<Vec<JsonValue>, InvocationError> {
    let (mut tx, mut rx) = api.invoke(req, CancellationToken::new()).unwrap().split();
    let send = async {
        for v in inputs {
            if tx.send(JsonValue::parse(v).unwrap()).await.is_err() {
                break;
            }
        }
        tx.close();
    };
    let drain = async {
        let mut values = Vec::new();
        while let Some(e) = rx.next().await {
            match e {
                OutputEvent::Output(v) => values.push(v),
                OutputEvent::Complete => return Ok(values),
                OutputEvent::Error(e) => return Err(e),
                _ => (),
            }
        }
        panic!("missing terminal frame")
    };
    tokio::join!(send, drain).1
}
#[tokio::test]
async fn fetch_embeds_once_origin_reads_each_time_and_preflight_never_dispatches_an_operation() {
    let api = api();
    api.0.reply(Reply::json(200, SPEC));
    let entry = api
        .check_source(checked(json!({"fetch":URL})), CancellationToken::new())
        .await
        .unwrap();
    let data: Value = serde_json::from_slice(entry.data().unwrap().bytes()).unwrap();
    assert_eq!(data, json!({"artifact":spec()}));
    let document = pulled(&api, data).await;
    let req = BindingRequest::new(document, "createTask.api");
    assert!(
        api.preflight(req.clone(), CancellationToken::new())
            .unwrap()
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(api.0.calls(), 1);
    api.0.reply(Reply::json(201, EXACT));
    let outputs = invoke(&api, req, &[EXACT]).await.unwrap();
    assert_eq!(outputs[0].text(), EXACT);
    {
        let requests = api.0.requests.borrow();
        assert_eq!(requests[0].target(), URL);
        assert_eq!(requests[0].method().as_str(), "GET");
        assert_eq!(requests[1].target(), "https://api.example.com/v1/tasks");
        assert_eq!(requests[1].body().unwrap().as_ref(), EXACT.as_bytes());
    }
    let data = json!({"origin":URL});
    for _ in 0..3 {
        api.0.reply(Reply::json(200, SPEC));
    }
    let entry = api
        .check_source(checked(data.clone()), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        entry
            .data()
            .unwrap()
            .semantic_eq(&JsonValue::parse(data.to_string()).unwrap()),
        Some(true)
    );
    let document = pulled(&api, data).await;
    let req = BindingRequest::new(document, "listTasks.api");
    assert!(
        api.preflight(req.clone(), CancellationToken::new())
            .unwrap()
            .await
            .unwrap()
            .is_none()
    );
    // The invocation after a preflight uses the document the preflight read;
    // an invocation on its own reads it afresh.
    api.0.reply(Reply::json(200, "[]"));
    assert_eq!(
        invoke(&api, req.clone(), &[]).await.unwrap()[0].text(),
        "[]"
    );
    api.0.reply(Reply::json(200, SPEC));
    api.0.reply(Reply::json(200, "[]"));
    assert_eq!(invoke(&api, req, &[]).await.unwrap()[0].text(), "[]");
    let requests = api.0.requests.borrow();
    let targets = requests[2..]
        .iter()
        .map(|r| r.target().replace(URL, "document"))
        .collect::<Vec<_>>();
    assert_eq!(
        targets,
        [
            "document",
            "document",
            "document",
            "https://api.example.com/v1/tasks",
            "document",
            "https://api.example.com/v1/tasks"
        ]
    );
}

#[tokio::test]
async fn no_execution_or_dispatch_on_invalid_multiplicity_context_challenge_or_bad_target() {
    let api = api();
    let mut s = spec();
    s["components"]["securitySchemes"] = json!({"apiKey":{"type":"apiKey","in":"header","name":"X-Api-Key"},"accessToken":{"type":"http","scheme":"bearer"}});
    s["security"] = json!([{"accessToken":[]},{"apiKey":[]}]);
    let doc = pulled(&api, json!({"artifact":s})).await;
    let req = BindingRequest::new(doc, "createTask.api");
    let challenge = api
        .preflight(req.clone(), CancellationToken::new())
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert!(challenge.value().value().text().contains("writeOnly"));
    let error = invoke(&api, req.clone(), &[]).await.unwrap_err();
    assert_eq!(error.code(), "CONTEXT_REQUIRED");
    let req = req.with_context(ctx(json!({"apiKey":"test-only"})));
    assert!(
        api.preflight(req.clone(), CancellationToken::new())
            .unwrap()
            .await
            .unwrap()
            .is_none()
    );
    assert!(invoke(&api, req.clone(), &["{}", "{}"]).await.is_err());
    assert!(invoke(&api, req.clone(), &[]).await.is_err());
    assert_eq!(api.0.calls(), 0);
    api.0.reply(Reply::json(400, r#"{"problem":"invalid"}"#));
    assert_eq!(
        invoke(&api, req, &[r#"{"title":""}"#]).await.unwrap()[0].text(),
        r#"{"problem":"invalid"}"#
    );
    let reqs = api.0.requests.borrow();
    assert!(
        reqs[0]
            .headers()
            .iter()
            .any(|h| h.name().eq_ignore_ascii_case("X-Api-Key") && h.value() == b"test-only")
    );
}

#[tokio::test]
async fn source_credentials_are_challenged_and_never_reused_as_api_credentials() {
    let api = api();
    api.0.reply(Reply::json(401, "{}"));
    let result = api
        .check_source(checked(json!({"origin": URL})), CancellationToken::new())
        .await
        .unwrap_err();
    let KindError::Provider(CheckFailure::ContextRequired(c)) = result else {
        panic!("expected a challenge")
    };
    assert!(c.value().value().text().contains("documentToken"));
    let c = ctx(json!({"documentToken":"test-document-secret","apiKey":"test-operation-secret"}));
    api.0.reply(Reply::json(200, SPEC));
    let data = JsonValue::parse(json!({"origin":URL}).to_string()).unwrap();
    let entry = api
        .check_source(
            CheckSourceRequest::new(KIND, Some(data), Some(c)).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!entry.value().value().text().contains("secret"));
    let requests = api.0.requests.borrow();
    assert!(
        !requests[0]
            .headers()
            .iter()
            .any(|h| h.name().eq_ignore_ascii_case("authorization"))
    );
    assert!(
        requests[1]
            .headers()
            .iter()
            .any(|h| h.value() == b"Bearer test-document-secret")
    );
    assert!(
        !requests[1]
            .headers()
            .iter()
            .any(|h| h.value() == b"test-operation-secret")
    );
}

#[tokio::test]
async fn mutable_artifact_cannot_redirect_source_context_to_another_host() {
    let api = api();
    let mut s = spec();
    s["servers"] = json!([{"url":"https://other.example/v1"}]);
    s["security"] = json!([{"accessToken":[]}]);
    s["components"]["securitySchemes"] = json!({"accessToken":{"type":"http","scheme":"bearer"}});
    let data = json!({"origin":URL});
    api.0.reply(Reply::json(200, &s.to_string()));
    let doc = pulled(&api, data).await;
    api.0.reply(Reply::json(200, &s.to_string()));
    let req = BindingRequest::new(doc, "listTasks.api")
        .with_context(ctx(json!({"accessToken":"test-only"})));
    let challenge = api
        .preflight(req.clone(), CancellationToken::new())
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert!(challenge.value().value().text().contains("serverOrigin"));
    assert_eq!(
        invoke(&api, req.clone(), &[]).await.unwrap_err().code(),
        "CONTEXT_REQUIRED"
    );
    assert!(api.0.requests.borrow().iter().all(
        |r| r.target() == URL && !r.headers().iter().any(|h| h.value() == b"Bearer test-only")
    ));
    let scoped = req.with_context(ctx(
        json!({"accessToken":"test-only","serverOrigin":"https://other.example"}),
    ));
    api.0.reply(Reply::json(200, &s.to_string()));
    api.0.reply(Reply::json(200, "[]"));
    assert_eq!(invoke(&api, scoped, &[]).await.unwrap()[0].text(), "[]");
    let requests = api.0.requests.borrow();
    let sent = requests.last().unwrap();
    assert_eq!(sent.target(), "https://other.example/v1/tasks");
    assert!(
        sent.headers()
            .iter()
            .any(|h| h.value() == b"Bearer test-only")
    );
}

#[tokio::test]
async fn a_live_document_cannot_send_anonymous_calls_to_another_origin() {
    for server in [
        json!({"url":"https://other.example/v1"}),
        json!({"url":"https://{host}/v1","variables":{"host":{"default":"other.example"}}}),
        json!({"url":"//other.example/v1"}),
    ] {
        let api = api();
        let mut s = spec();
        api.0.reply(Reply::json(200, SPEC));
        let doc = pulled(&api, json!({"origin":URL})).await;
        s["servers"] = json!([server]);
        let req = BindingRequest::new(doc, "listTasks.api");
        api.0.reply(Reply::json(200, &s.to_string()));
        let predicted = api
            .preflight(req.clone(), CancellationToken::new())
            .unwrap()
            .await
            .unwrap();
        // Preflight predicts the destination from an absolute server; the
        // prepared target is authoritative and checked on every call.
        if !server["url"].as_str().unwrap().starts_with("//") {
            let text = predicted.unwrap().value().value().text().to_owned();
            assert!(text.contains("serverOrigin") && text.contains("another origin"));
        }
        let error = invoke(&api, req.clone(), &[]).await.unwrap_err();
        assert_eq!(error.code(), "CONTEXT_REQUIRED");
        assert!(api.0.requests.borrow().iter().all(|r| r.target() == URL));
        let allowed = req.with_context(ctx(json!({"serverOrigin":"https://other.example"})));
        api.0.reply(Reply::json(200, &s.to_string()));
        api.0.reply(Reply::json(200, "[]"));
        assert_eq!(invoke(&api, allowed, &[]).await.unwrap()[0].text(), "[]");
        assert_eq!(
            api.0.requests.borrow().last().unwrap().target(),
            "https://other.example/v1/tasks"
        );
    }
}

#[tokio::test]
async fn relative_servers_use_only_the_retained_origin_and_a_lone_path_parameter_is_bare() {
    let api = api();
    let mut s = spec();
    s["servers"] = json!([{"url":"/v2"}]);
    api.0.reply(Reply::json(200, &s.to_string()));
    let doc = pulled(&api, json!({"origin":URL})).await;
    api.0.reply(Reply::json(200, &s.to_string()));
    api.0.reply(Reply::json(204, ""));
    assert!(
        invoke(
            &api,
            BindingRequest::new(doc, "completeTask.api"),
            &[r#""a/b""#]
        )
        .await
        .unwrap()
        .is_empty()
    );
    assert_eq!(
        api.0.requests.borrow()[2].target(),
        "https://api.example.com/v2/tasks/a%2Fb/done"
    );
    let doc = pulled(&api, json!({"artifact":s})).await;
    assert!(
        invoke(
            &api,
            BindingRequest::new(doc, "completeTask.api"),
            &[r#""123""#]
        )
        .await
        .is_err()
    );
    assert_eq!(api.0.calls(), 3);
}

#[tokio::test]
async fn incomplete_invalid_and_undeclared_responses_never_produce_a_value() {
    let api = api();
    let doc = pulled(&api, json!({"artifact":spec()})).await;
    let req = BindingRequest::new(doc, "listTasks.api");
    for reply in [
        Reply::json(502, "[]"),
        Reply::json(200, "["),
        Reply {
            ty: "text/html",
            ..Reply::json(200, "[]")
        },
        Reply {
            state: BodyState::Truncated,
            ..Reply::json(200, "[]")
        },
    ] {
        api.0.reply(reply);
        assert!(invoke(&api, req.clone(), &[]).await.is_err());
    }
}

#[tokio::test]
async fn representable_query_on_artifact_url_is_sent_verbatim() {
    let api = api();
    api.0.reply(Reply::json(200, SPEC));
    let url = "https://api.example.com/specs/api.json?edition=3.1&env=staging&env=preview";
    api.check_source(checked(json!({"origin":url})), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(api.0.requests.borrow()[0].target(), url);
}

#[tokio::test]
async fn embedded_relative_server_uses_context_and_protected_artifact_preflight_returns_a_challenge()
 {
    let api = api();
    let mut s = spec();
    s["servers"] = json!([{"url":"/v2"}]);
    let embedded = pulled(&api, json!({"artifact":s})).await;
    let req = BindingRequest::new(embedded, "listTasks.api");
    let challenge = api
        .preflight(req.clone(), CancellationToken::new())
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert!(challenge.value().value().text().contains("serverOrigin"));
    for base in [
        "https://api.example/path",
        "https://host////",
        "ftp://host",
        "https://user@host",
    ] {
        let invalid = req.clone().with_context(ctx(json!({"serverOrigin":base})));
        assert!(
            api.preflight(invalid, CancellationToken::new())
                .unwrap()
                .await
                .is_err()
        );
    }
    assert_eq!(api.0.calls(), 0);
    let ready = req.with_context(ctx(json!({"serverOrigin":"https://embedded.example/"})));
    assert!(
        api.preflight(ready.clone(), CancellationToken::new())
            .unwrap()
            .await
            .unwrap()
            .is_none()
    );
    api.0.reply(Reply::json(200, "[]"));
    assert_eq!(invoke(&api, ready, &[]).await.unwrap()[0].text(), "[]");
    assert_eq!(
        api.0.requests.borrow()[0].target(),
        "https://embedded.example/v2/tasks"
    );

    api.0.reply(Reply::json(200, SPEC));
    let live = pulled(&api, json!({"origin":URL})).await;
    api.0.reply(Reply::json(401, "{}"));
    let challenge = api
        .preflight(
            BindingRequest::new(live, "listTasks.api"),
            CancellationToken::new(),
        )
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert!(challenge.value().value().text().contains("documentToken"));
    assert_eq!(api.0.requests.borrow()[2].target(), URL);
    assert_eq!(api.0.calls(), 3);
}

#[tokio::test]
async fn path_query_header_and_text_body_share_one_input_object() {
    let api = api();
    let mut s = spec();
    s["paths"] = json!({"/echo/{id}":{"post":{
        "operationId":"echo", "parameters":[
            {"name":"id","in":"path","required":true,"schema":{"type":"string"}},
            {"name":"q","in":"query","schema":{"type":"string"}},
            {"name":"X-Note","in":"header","schema":{"type":"string"}}
        ],"requestBody":{"required":true,"content":{"Text/Plain; charset=utf-8":{"schema":{"type":"string"}}}},
        "responses":{"200":{"description":"echo","content":{"text/plain":{"schema":{"type":"string"}}}},
                     "422":{"description":"problem","content":{"Application/Problem+Json":{}}}}
    }}});
    let doc = pulled(&api, json!({"artifact":s})).await;
    let req = BindingRequest::new(doc, "echo.api");
    for input in [
        r#"{"id":"a","extra":"ignored","body":"x"}"#,
        r#"{"id":"a"}"#,
        r#"{"id":"a","body":42}"#,
    ] {
        assert!(invoke(&api, req.clone(), &[input]).await.is_err());
    }
    assert_eq!(api.0.calls(), 0);
    let input = r#"{"id":"a/b","q":"x y","X-Note":"a note","body":"café"}"#;
    api.0.reply(Reply {
        ty: "text/plain; charset=utf-8",
        ..Reply::json(200, "café")
    });
    let out = invoke(&api, req.clone(), &[input]).await.unwrap();
    assert_eq!(out[0].view().as_str(), Some("café"));
    api.0.reply(Reply {
        ty: "application/problem+json",
        ..Reply::json(422, EXACT)
    });
    assert_eq!(invoke(&api, req, &[input]).await.unwrap()[0].text(), EXACT);
    let requests = api.0.requests.borrow();
    assert_eq!(
        requests[0].target(),
        "https://api.example.com/v1/echo/a%2Fb?q=x%20y"
    );
    assert!(
        requests[0]
            .headers()
            .iter()
            .any(|h| h.name().eq_ignore_ascii_case("X-Note") && h.value() == b"a note")
    );
    assert_eq!(requests[0].body().unwrap().as_ref(), "café".as_bytes());
    // Accept names the declared media the kind decodes, in declaration order.
    let accept = |r: &PreparedRequest| {
        r.headers()
            .iter()
            .filter(|h| h.name().eq_ignore_ascii_case("accept"))
            .map(|h| String::from_utf8(h.value().to_vec()).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        accept(&requests[0]),
        ["text/plain, Application/Problem+Json"]
    );
}

#[tokio::test]
async fn invalid_source_targets_make_no_requests_and_safe_authority_normalization_is_allowed() {
    let api = api();
    for url in [
        "https://api.example.com/a/../secret",
        "https://api.example.com/p%2Fq?k=x&between=y&k=z",
        "https://api.example.com/openapi.json#fragment",
        "file:///some-file",
        "http://127.1/spec",
        "http://0x7f000001/spec",
        "https://user@api.example.com/spec",
    ] {
        assert!(
            api.check_source(checked(json!({"origin":url})), CancellationToken::new())
                .await
                .is_err()
        );
    }
    assert_eq!(api.0.calls(), 0);
    api.0.reply(Reply::json(200, SPEC));
    api.check_source(
        checked(json!({"origin":"HTTPS://API.EXAMPLE.COM:443"})),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(
        api.0.requests.borrow()[0].target(),
        "https://api.example.com/"
    );
}

#[tokio::test]
async fn pull_proposes_completing_a_hand_authored_fetch_without_editing_its_source() {
    let api = api();
    let before = doc(json!({"fetch": URL}));
    api.0.reply(Reply::json(200, SPEC));
    let (result, added) = api
        .pull_source(
            PullRequest::new(before.clone(), "api"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    for root in [before, added] {
        let source = root.source("api").unwrap();
        assert_eq!(
            source.data().unwrap().get("fetch").unwrap().as_str(),
            Some(URL)
        );
    }
    let r: Value = serde_json::from_slice(result.value().value().bytes()).unwrap();
    let source = r["report"]["existing"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["source"] == "api")
        .unwrap();
    assert_eq!(source["proposal"]["data"], json!({"artifact":spec()}));
    assert_eq!(source["status"], "stale");
    assert_eq!(api.0.calls(), 1);
}

#[tokio::test]
async fn cancelling_an_in_flight_artifact_read_cancels_the_engine_token() {
    #[derive(Default)]
    struct Waiting(RefCell<Option<Cancellation>>);
    impl http::Transport for Waiting {
        async fn send(&self, _: &PreparedRequest, cancel: Cancellation) -> Result<Outcome> {
            self.0.replace(Some(cancel));
            std::future::pending().await
        }
    }
    let api = OpenApi(Waiting::default(), source::Kept::default());
    let control = CancellationToken::new();
    let reading = api.check_source(checked(json!({"origin":URL})), control.clone());
    let stop = async {
        // poll both on the current-thread runtime
        while api.0.0.borrow().is_none() {
            tokio::task::yield_now().await;
        }
        control.cancel();
    };
    let (result, ()) = tokio::join!(reading, stop);
    assert!(matches!(result, Err(KindError::Cancelled)));
    assert!(api.0.0.borrow().as_ref().unwrap().is_cancelled());
}

#[tokio::test]
async fn null_is_a_json_output_and_an_empty_declared_response_has_no_output() {
    let api = api();
    let mut spec = spec();
    spec["paths"]["/tasks"]["get"]["responses"]["200"]["content"]["application/json"]["schema"] =
        json!({"type":"null"});
    let doc = pulled(&api, json!({"artifact":spec})).await;
    let json_response = BindingRequest::new(doc.clone(), "listTasks.api");
    api.0.reply(Reply::json(200, "null"));
    let out = invoke(&api, json_response.clone(), &[]).await.unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].text(), "null");
    api.0.reply(Reply::json(200, ""));
    assert!(invoke(&api, json_response, &[]).await.is_err());
    let empty = BindingRequest::new(doc, "completeTask.api");
    api.0.reply(Reply::json(204, ""));
    assert!(
        invoke(&api, empty.clone(), &[r#""id""#])
            .await
            .unwrap()
            .is_empty()
    );
    api.0.reply(Reply::json(204, "null"));
    assert!(invoke(&api, empty, &[r#""id""#]).await.is_err());
}

const YAML: &str = "openapi: 3.1.0
info:
  title: Task Manager API
  version: 1.4.0
servers:
  - url: https://api.example.com/v1
paths:
  /tasks:
    get:
      operationId: listTasks
      responses:
        '200':
          description: Task list
          content:
            application/json:
              schema:
                type: array
                items: {type: integer}
";

#[tokio::test]
async fn yaml_documents_are_read_live_and_embedded_as_json() {
    let api = api();
    let yaml = |api: &OpenApi<Memory>| {
        api.0.reply(Reply {
            ty: "application/yaml",
            ..Reply::json(200, YAML)
        })
    };
    yaml(&api);
    let entry = api
        .check_source(checked(json!({"origin":URL})), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        entry.description().unwrap().as_str(),
        Some("Task Manager API 1.4.0")
    );
    yaml(&api);
    let entry = api
        .check_source(checked(json!({"fetch":URL})), CancellationToken::new())
        .await
        .unwrap();
    let data: Value = serde_json::from_slice(entry.data().unwrap().bytes()).unwrap();
    assert_eq!(
        data["artifact"]["paths"]["/tasks"]["get"]["responses"]["200"]["content"]["application/json"]
            ["schema"],
        json!({"type":"array","items":{"type":"integer"}})
    );
    assert_eq!(data["artifact"]["info"]["version"], "1.4.0");
    yaml(&api);
    let live = pulled(&api, json!({"origin":URL})).await;
    yaml(&api);
    api.0.reply(Reply::json(200, "[1,2]"));
    let out = invoke(&api, BindingRequest::new(live, "listTasks.api"), &[])
        .await
        .unwrap();
    assert_eq!(out[0].text(), "[1,2]");
}

#[tokio::test]
async fn size_limit_hits_have_their_own_code() {
    let api = api();
    let truncated = |status| Reply {
        state: BodyState::Truncated,
        ..Reply::json(status, "[")
    };
    api.0.reply(truncated(200));
    let KindError::Provider(CheckFailure::Operational(e)) = api
        .check_source(checked(json!({"origin":URL})), CancellationToken::new())
        .await
        .unwrap_err()
    else {
        panic!("expected an operational failure")
    };
    assert_eq!(
        e.to_string(),
        "The OpenAPI document from api.example.com:443 exceeds the 4 MiB limit."
    );
    let mut big = spec();
    big["info"]["description"] = json!("x".repeat(MAX_BYTES));
    let KindError::Provider(CheckFailure::Rejected(r)) = api
        .check_source(checked(json!({"artifact":big})), CancellationToken::new())
        .await
        .unwrap_err()
    else {
        panic!("expected a rejection")
    };
    let r: Value = serde_json::from_slice(r.value().value().bytes()).unwrap();
    assert_eq!(r["code"], "example.openapi.too-large");
    let doc = pulled(&api, json!({"artifact":spec()})).await;
    api.0.reply(truncated(200));
    let e = invoke(&api, BindingRequest::new(doc, "listTasks.api"), &[])
        .await
        .unwrap_err();
    assert_eq!(e.code(), "example.openapi.too-large");
    assert_eq!(
        e.data().unwrap().view().as_str(),
        Some("The response from api.example.com:443 (HTTP 200) exceeds the 4 MiB limit.")
    );
}

#[tokio::test]
async fn input_failures_name_the_parameter_or_body_from_the_document() {
    let api = api();
    let mut s = spec();
    s["paths"]["/echo/{id}"] = json!({"post":{"operationId":"echo","parameters":[
        {"name":"id","in":"path","required":true,"schema":{"type":"string"}},
        {"name":"q","in":"query","schema":{"type":"string"}}],
        "requestBody":{"required":true,"content":{"application/json":{}}},
        "responses":{"204":{"description":"done"}}}});
    let doc = pulled(&api, json!({"artifact":s})).await;
    // Nothing was sent, so each is a refusal: the call had no effect.
    let message = |e: InvocationError| {
        assert_eq!(e.code(), "ERR_REFUSED");
        e.data().unwrap().view().as_str().unwrap().to_owned()
    };
    for (binding, input, expected) in [
        (
            "createTask.api",
            None,
            "The input lacks the required request body.",
        ),
        (
            "completeTask.api",
            None,
            "The input lacks the required parameter id.",
        ),
        (
            "echo.api",
            Some(r#"{"body":{}}"#),
            "The input lacks the required parameter id.",
        ),
        (
            "echo.api",
            Some(r#"{"id":"1"}"#),
            "The input lacks the required request body.",
        ),
        (
            "echo.api",
            Some(r#"{"id":"1","body":{},"bogus":1}"#),
            "The operation has no parameter or body named bogus.",
        ),
    ] {
        let req = BindingRequest::new(doc.clone(), binding);
        let inputs: Vec<&str> = input.into_iter().collect();
        assert_eq!(
            message(invoke(&api, req, &inputs).await.unwrap_err()),
            expected
        );
    }
    assert_eq!(api.0.calls(), 0);
}

#[tokio::test]
async fn context_challenges_offer_titled_one_of_branches_with_the_needed_scopes() {
    let challenge = |schemes: Value, security: Value| async move {
        let api = api();
        let mut s = spec();
        s["components"]["securitySchemes"] = schemes;
        s["security"] = security;
        let doc = pulled(&api, json!({"artifact":s})).await;
        let c = api
            .preflight(
                BindingRequest::new(doc, "listTasks.api"),
                CancellationToken::new(),
            )
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        serde_json::from_slice::<Value>(c.value().value().bytes()).unwrap()["schema"].clone()
    };
    let oauth = json!({"type":"oauth2","description":"A bearer token for api.example.com.","flows":{
        "clientCredentials":{"tokenUrl":"https://auth.example.com/cc","scopes":{}},
        "authorizationCode":{"authorizationUrl":"https://auth.example.com/authorize",
            "tokenUrl":"https://auth.example.com/token",
            "scopes":{"tasks:read":"Read tasks","tasks:write":"Create and change tasks"}}}});
    let key = json!({"type":"apiKey","in":"header","name":"X-Api-Key","description":"Create one under Settings."});
    let schema = challenge(
        json!({"accessToken":oauth,"apiKey":key}),
        json!([{"accessToken":["tasks:read"]},{"apiKey":[]}]),
    )
    .await;
    // Each member has a title a prompt can show, and a bearer token's
    // description says the token is given alone.
    assert_eq!(
        schema,
        json!({"oneOf":[
            {"title":"Access token","type":"object","required":["accessToken"],"properties":{"accessToken":{
                "type":"string","minLength":1,"writeOnly":true,"title":"Access token",
                "description":"A bearer token for api.example.com. The token alone, without \"Bearer \".",
                "oauth2":{"authorizationUrl":"https://auth.example.com/authorize","tokenUrl":"https://auth.example.com/token",
                    "scopes":{"tasks:read":"Read tasks"}}}}},
            {"title":"API key","type":"object","required":["apiKey"],"properties":{"apiKey":{
                "type":"string","minLength":1,"writeOnly":true,"title":"API key","description":"Create one under Settings."}}}
        ]})
    );
    let bearer = json!({"type":"http","scheme":"bearer","description":"Issued at sign-in"});
    let schema = challenge(
        json!({"user":bearer,"service":{"type":"http","scheme":"bearer"}}),
        json!([{"user":[],"service":[]}]),
    )
    .await;
    assert_eq!(
        schema["properties"],
        json!({
            "service":{"type":"string","minLength":1,"writeOnly":true,"title":"Access token (service)",
                "description":"The token alone, without \"Bearer \"."},
            "user":{"type":"string","minLength":1,"writeOnly":true,"title":"Access token (user)",
                "description":"Issued at sign-in. The token alone, without \"Bearer \"."}})
    );
    let machine = json!({"type":"oauth2","flows":{"clientCredentials":{"tokenUrl":"https://auth.example.com/cc","scopes":{}}}});
    let schema = challenge(
        json!({"first":key,"second":key,"machine":machine}),
        json!([{"first":[]},{"second":[]},{"first":[],"machine":[]}]),
    )
    .await;
    let titles = schema["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["title"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        titles,
        [
            "API key (first)",
            "API key (second)",
            "API key and access token"
        ]
    );
    assert_eq!(
        schema["oneOf"][2]["properties"]["machine"]["oauth2"],
        json!({"tokenUrl":"https://auth.example.com/cc"})
    );
    // An alternative naming a scheme the description does not declare
    // lists no requirement, yet is no anonymous one: only the key is asked.
    let schema = challenge(json!({"apiKey":key}), json!([{"nosuch":[]},{"apiKey":[]}])).await;
    assert_eq!(schema["required"], json!(["apiKey"]), "{schema}");
}

#[tokio::test]
async fn form_request_bodies_carry_the_input_object_as_fields() {
    let api = api();
    let mut s = spec();
    let fields = json!({"type":"object","required":["title"],
        "properties":{"title":{"type":"string"},"tags":{"type":"array","items":{"type":"string"}},
            "meta":{"type":"object"}}});
    s["paths"]["/form"] = json!({"post":{"operationId":"form",
        "requestBody":{"required":true,"content":{"application/x-www-form-urlencoded":{"schema":{
            "type":"object","properties":{"title":{"type":"string"},"tags":{"type":"array","items":{"type":"string"}}}}}}},
        "responses":{"204":{"description":"done"}}}});
    s["paths"]["/upload"] = json!({"post":{"operationId":"upload",
        "requestBody":{"content":{"multipart/form-data":{"schema":fields}}},
        "responses":{"204":{"description":"done"}}}});
    let (report, doc) = api
        .pull_source(
            PullRequest::new(doc(json!({"artifact":s})), "api"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let report: Value = serde_json::from_slice(report.value().value().bytes()).unwrap();
    assert_eq!(report["additions"]["operations"]["upload"]["input"], fields);
    api.0.reply(Reply::json(204, ""));
    let input = r#"{"title":"Plan the release","tags":["a b","c"]}"#;
    assert!(
        invoke(&api, BindingRequest::new(doc.clone(), "form.api"), &[input])
            .await
            .unwrap()
            .is_empty()
    );
    api.0.reply(Reply::json(204, ""));
    let input = r#"{"title":"Plan","meta":{"n":1}}"#;
    invoke(&api, BindingRequest::new(doc, "upload.api"), &[input])
        .await
        .unwrap();
    let requests = api.0.requests.borrow();
    let ty = |r: &PreparedRequest| {
        r.headers()
            .iter()
            .find(|h| h.name().eq_ignore_ascii_case("content-type"))
            .map(|h| String::from_utf8(h.value().to_vec()).unwrap())
            .unwrap()
    };
    assert_eq!(ty(&requests[0]), "application/x-www-form-urlencoded");
    assert_eq!(
        requests[0].body().unwrap().as_ref(),
        b"title=Plan+the+release&tags=a+b&tags=c"
    );
    assert!(ty(&requests[1]).starts_with("multipart/form-data; boundary="));
    let body = String::from_utf8(requests[1].body().unwrap().to_vec()).unwrap();
    assert!(
        body.contains("name=\"title\"\r\nContent-Type: text/plain\r\n\r\nPlan\r\n"),
        "{body}"
    );
    assert!(body.contains("{\"n\":1}"), "{body}");
}

#[tokio::test]
async fn every_request_names_ob_as_its_user_agent() {
    let api = api();
    api.0.reply(Reply::json(200, SPEC));
    let doc = pulled(&api, json!({"origin":URL})).await;
    api.0.reply(Reply::json(200, SPEC));
    api.0.reply(Reply::json(200, "[]"));
    invoke(&api, BindingRequest::new(doc, "listTasks.api"), &[])
        .await
        .unwrap();
    let mut s = spec();
    s["paths"]["/tasks"]["get"]["parameters"] =
        json!([{"in":"header","name":"User-Agent","schema":{"type":"string"}}]);
    let own = pulled(&api, json!({"artifact":s})).await;
    for input in [r#"{"User-Agent":"their-client/1"}"#, "{}"] {
        api.0.reply(Reply::json(200, "[]"));
        invoke(
            &api,
            BindingRequest::new(own.clone(), "listTasks.api"),
            &[input],
        )
        .await
        .unwrap();
    }
    let agents = api
        .0
        .requests
        .borrow()
        .iter()
        .map(|r| {
            r.headers()
                .iter()
                .filter(|h| h.name().eq_ignore_ascii_case("user-agent"))
                .map(|h| String::from_utf8(h.value().to_vec()).unwrap())
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let ob = format!("ob/{}", env!("CARGO_PKG_VERSION"));
    assert_eq!(
        agents,
        [
            vec![ob.clone()],
            vec![ob.clone()],
            vec![ob.clone()],
            vec!["their-client/1".to_owned()],
            vec![ob]
        ]
    );
}

#[tokio::test]
async fn a_kept_read_serves_only_the_next_invocation_with_the_same_document_token() {
    let api = api();
    api.0.reply(Reply::json(200, SPEC));
    let doc = pulled(&api, json!({"origin":URL})).await;
    let with = |token: &str| {
        BindingRequest::new(doc.clone(), "listTasks.api")
            .with_context(ctx(json!({"documentToken":token})))
    };
    api.0.reply(Reply::json(200, SPEC));
    assert!(
        api.preflight(with("first"), CancellationToken::new())
            .unwrap()
            .await
            .unwrap()
            .is_none()
    );
    // Another token reads afresh, and discards the kept read.
    api.0.reply(Reply::json(200, SPEC));
    api.0.reply(Reply::json(200, "[]"));
    invoke(&api, with("second"), &[]).await.unwrap();
    api.0.reply(Reply::json(200, SPEC));
    api.0.reply(Reply::json(200, "[]"));
    invoke(&api, with("first"), &[]).await.unwrap();
    let tokens = api
        .0
        .requests
        .borrow()
        .iter()
        .filter(|r| r.target() == URL)
        .map(|r| {
            r.headers()
                .iter()
                .find(|h| h.name().eq_ignore_ascii_case("authorization"))
                .map(|h| String::from_utf8(h.value().to_vec()).unwrap())
        })
        .collect::<Vec<_>>();
    assert_eq!(
        tokens,
        [
            None,
            Some("Bearer first".to_owned()),
            Some("Bearer second".to_owned()),
            Some("Bearer first".to_owned())
        ]
    );
}

/// One binding of operation `op` to source `api`, with this target.
fn bound(source: Value, target: &str) -> ConformantDocument {
    Document::parse(
        json!({"openbindings":"0.2.0","operations":{"op":{}},
            "sources":{"api":{"kind":KIND,"data":source}},
            "bindings":{"op.api":{"operation":"op","source":"api","data":{"target":target}}}})
        .to_string(),
    )
    .unwrap()
    .validate()
    .unwrap()
    .conformant()
    .unwrap()
}
fn said(e: &InvocationError) -> (String, String) {
    (
        e.code().to_owned(),
        e.data()
            .and_then(|d| d.view().as_str().map(str::to_owned))
            .unwrap_or_default(),
    )
}
fn pair(code: &str, message: &str) -> (String, String) {
    (code.to_owned(), message.to_owned())
}

#[tokio::test]
async fn failures_before_the_request_is_sent_are_refusals_that_name_their_cause() {
    let api = api();
    let embedded = json!({"artifact":spec()});
    for (target, message) in [
        (
            "#/paths/~1nope/get",
            "The OpenAPI document has no path /nope.",
        ),
        (
            "#/paths/~1tasks/put",
            "The OpenAPI document has no PUT operation at /tasks.",
        ),
    ] {
        let req = BindingRequest::new(bound(embedded.clone(), target), "op.api");
        let e = invoke(&api, req.clone(), &[]).await.unwrap_err();
        assert_eq!(said(&e), pair("ERR_REFUSED", message));
        // Invocation would refuse the same request, so preflight says so.
        let e = api
            .preflight(req, CancellationToken::new())
            .unwrap()
            .await
            .unwrap_err();
        assert_eq!(said(&e), pair("ERR_REFUSED", message));
    }
    let doc = pulled(&api, embedded).await;
    let create = BindingRequest::new(doc.clone(), "createTask.api");
    let e = invoke(&api, create, &["{}", "{}"]).await.unwrap_err();
    assert_eq!(
        said(&e),
        pair(
            "ERR_REFUSED",
            "The operation takes one input value, and a second one arrived."
        )
    );
    assert_eq!(api.0.calls(), 0);
    // The transport's own failures: no connection means nothing was sent,
    // under the kind's own code for an unreachable host; after sending
    // began the call may have reached the API.
    let list = BindingRequest::new(doc, "listTasks.api");
    for (detail, expected) in [
        (
            "connection or TLS establishment failed",
            pair(
                "example.openapi.unreachable",
                "Could not connect to api.example.com:443, so the request was not sent.",
            ),
        ),
        (
            "request deadline exceeded",
            pair(
                "example.openapi.http",
                "api.example.com:443 did not answer in time: the limits are 10 seconds to connect and 30 seconds in all.",
            ),
        ),
        (
            "request dispatch failed",
            pair(
                "example.openapi.http",
                "The exchange with api.example.com:443 failed before a response arrived.",
            ),
        ),
    ] {
        api.0.reply(Reply::failed(detail));
        let e = invoke(&api, list.clone(), &[]).await.unwrap_err();
        assert_eq!(said(&e), expected);
    }
}

#[tokio::test]
async fn a_document_read_that_fails_names_the_host_and_refuses_the_call() {
    let api = api();
    let check = |reply: Reply| {
        api.0.reply(reply);
        async {
            let KindError::Provider(CheckFailure::Operational(e)) = api
                .check_source(checked(json!({"origin":URL})), CancellationToken::new())
                .await
                .unwrap_err()
            else {
                panic!("expected an operational failure")
            };
            e.to_string()
        }
    };
    assert_eq!(
        check(Reply::failed("connection or TLS establishment failed")).await,
        "Could not connect to api.example.com:443 to read the OpenAPI document."
    );
    assert_eq!(
        check(Reply::json(404, "{}")).await,
        "api.example.com:443 answered HTTP 404 instead of serving the OpenAPI document."
    );
    assert_eq!(
        check(Reply::json(301, "")).await,
        "api.example.com:443 redirected the request for the OpenAPI document (HTTP 301), and this kind does not follow redirects. Use the URL it redirects to."
    );
    let req = BindingRequest::new(
        bound(json!({"origin":URL}), "#/paths/~1tasks/get"),
        "op.api",
    );
    // A read that failed for preflight says nothing about the call's own
    // read; the call itself sent nothing.
    api.0.reply(Reply::json(503, ""));
    let e = api
        .preflight(req.clone(), CancellationToken::new())
        .unwrap()
        .await
        .unwrap_err();
    let message = "api.example.com:443 answered HTTP 503 instead of serving the OpenAPI document.";
    assert_eq!(said(&e), pair("example.openapi.acquisition", message));
    api.0.reply(Reply::json(503, ""));
    let e = invoke(&api, req.clone(), &[]).await.unwrap_err();
    assert_eq!(said(&e), pair("ERR_REFUSED", message));
    // A document host that cannot be reached is unreachable, for the call
    // and for preflight alike: nothing was sent.
    let unreachable = pair(
        "example.openapi.unreachable",
        "Could not connect to api.example.com:443 to read the OpenAPI document.",
    );
    api.0
        .reply(Reply::failed("connection or TLS establishment failed"));
    let e = invoke(&api, req.clone(), &[]).await.unwrap_err();
    assert_eq!(said(&e), unreachable);
    api.0
        .reply(Reply::failed("connection or TLS establishment failed"));
    let e = api
        .preflight(req, CancellationToken::new())
        .unwrap()
        .await
        .unwrap_err();
    assert_eq!(said(&e), unreachable);
    assert!(api.0.requests.borrow().iter().all(|r| r.target() == URL));
}

#[tokio::test]
async fn an_undeclared_status_quotes_the_problem_unless_it_repeats_a_secret_or_query() {
    let api = api();
    let mut s = spec();
    s["paths"]["/search"] = json!({"get":{"operationId":"search",
        "parameters":[{"name":"q","in":"query","schema":{"type":"string"}}],
        "responses":{"200":{"description":"found","content":{"application/json":{}}}}}});
    let doc = pulled(&api, json!({"artifact":s})).await;
    let list = BindingRequest::new(doc.clone(), "listTasks.api")
        .with_context(ctx(json!({"apiKey":"test-secret-value"})));
    let undeclared = "api.example.com:443 answered HTTP 500, which the operation does not declare";
    let long = "x".repeat(300);
    for (ty, body, expected) in [
        (
            "application/problem+json",
            json!({"type":"about:blank","title":"Internal Server Error","detail":"the echo chamber collapsed"}).to_string(),
            format!("{undeclared}: Internal Server Error: the echo chamber collapsed."),
        ),
        (
            "application/json",
            json!({"message":"database\nunavailable\u{1b}[2J"}).to_string(),
            format!("{undeclared}: database unavailable [2J."),
        ),
        (
            "text/plain; charset=utf-8",
            "\nDown for maintenance\nretry later".to_owned(),
            format!("{undeclared}: Down for maintenance."),
        ),
        (
            "application/json",
            json!({"detail": long}).to_string(),
            format!("{undeclared}: {}....", "x".repeat(200)),
        ),
        (
            "application/json",
            json!({"detail":"bad key test-secret-value"}).to_string(),
            format!("{undeclared}."),
        ),
        (
            "text/html",
            "<h1>Server Error</h1>".to_owned(),
            format!("{undeclared}."),
        ),
    ] {
        api.0.reply(Reply {
            ty,
            body: body.into_bytes(),
            ..Reply::json(500, "")
        });
        let e = invoke(&api, list.clone(), &[]).await.unwrap_err();
        assert_eq!(said(&e), pair("example.openapi.status", &expected));
    }
    api.0.reply(Reply::json(
        500,
        r#"{"detail":"nothing matches private-term"}"#,
    ));
    let search = BindingRequest::new(doc, "search.api");
    let e = invoke(&api, search, &[r#"{"q":"private-term"}"#])
        .await
        .unwrap_err();
    assert_eq!(
        said(&e),
        pair("example.openapi.status", &format!("{undeclared}."))
    );
}

#[tokio::test]
async fn response_failures_name_the_status_content_type_and_length() {
    let api = api();
    let doc = pulled(&api, json!({"artifact":spec()})).await;
    let list = BindingRequest::new(doc.clone(), "listTasks.api");
    let from = "The response from api.example.com:443 (HTTP 200)";
    for (reply, expected) in [
        (
            Reply::json(200, ""),
            pair(
                "example.openapi.malformed",
                &format!(
                    "{from} is not well-formed for its content type application/json (0 bytes)."
                ),
            ),
        ),
        (
            Reply {
                ty: "text/html; charset=utf-8",
                ..Reply::json(200, "<p>")
            },
            pair(
                "example.openapi.media",
                &format!(
                    "{from} has content type text/html, which the operation does not declare for that status."
                ),
            ),
        ),
        (
            Reply {
                state: BodyState::Failed,
                ..Reply::json(200, "[")
            },
            pair(
                "example.openapi.http",
                &format!("{from} arrived incomplete."),
            ),
        ),
        (
            Reply::json(307, ""),
            pair(
                "example.openapi.redirected",
                "api.example.com:443 redirected the call (HTTP 307), and this kind does not follow redirects.",
            ),
        ),
    ] {
        api.0.reply(reply);
        let e = invoke(&api, list.clone(), &[]).await.unwrap_err();
        assert_eq!(said(&e), expected);
    }
    // A body under a status declared without content is a response the
    // operation does not declare: status trouble, as an undeclared status.
    api.0.reply(Reply::json(204, "unexpected"));
    let complete = BindingRequest::new(doc.clone(), "completeTask.api");
    let e = invoke(&api, complete.clone(), &[r#""t_1""#])
        .await
        .unwrap_err();
    assert_eq!(
        said(&e),
        pair(
            "example.openapi.status",
            "The response from api.example.com:443 (HTTP 204) has a body, and the operation declares none for that status."
        )
    );
    api.0.reply(Reply::json(204, r#"{"error":"already done"}"#));
    let e = invoke(&api, complete, &[r#""t_1""#]).await.unwrap_err();
    assert_eq!(
        said(&e),
        pair(
            "example.openapi.status",
            "The response from api.example.com:443 (HTTP 204) has a body, and the operation declares none for that status: already done."
        )
    );
    // example.openapi.http is kept for an exchange that gave no complete
    // response at all.
    api.0.reply(Reply::failed("request dispatch failed"));
    let list = BindingRequest::new(doc, "listTasks.api");
    let e = invoke(&api, list, &[]).await.unwrap_err();
    assert_eq!(said(&e).0, "example.openapi.http");
}

#[tokio::test]
async fn a_401_or_403_the_operation_cannot_take_says_the_credentials_were_rejected() {
    let api = api();
    let mut s = spec();
    s["components"]["securitySchemes"] = json!({"bearer":{"type":"http","scheme":"bearer"}});
    s["paths"]["/me"] = json!({"get":{"operationId":"me","security":[{"bearer":[]}],
        "responses":{
            "200":{"description":"you","content":{"application/json":{}}},
            "401":{"description":"not signed in"}}}});
    let doc = pulled(&api, json!({"artifact":s})).await;
    let me = BindingRequest::new(doc.clone(), "me.api")
        .with_context(ctx(json!({"bearer":"tok-expired-1"})));
    let at = "api.example.com:443";
    for (reply, expected) in [
        // Declared without content, answered with a body.
        (
            Reply::json(401, r#"{"message":"bearer token expired"}"#),
            format!(
                "{at} rejected the credentials (HTTP 401), with a body the operation does not declare: bearer token expired."
            ),
        ),
        // Not declared at all.
        (
            Reply::json(
                403,
                r#"{"title":"Forbidden","detail":"needs the admin scope"}"#,
            ),
            format!(
                "{at} rejected the credentials (HTTP 403), a status the operation does not declare: Forbidden: needs the admin scope."
            ),
        ),
        // The quote is left out when it repeats the credential.
        (
            Reply::json(403, r#"{"message":"tok-expired-1 is revoked"}"#),
            format!(
                "{at} rejected the credentials (HTTP 403), a status the operation does not declare."
            ),
        ),
    ] {
        api.0.reply(reply);
        let e = invoke(&api, me.clone(), &[]).await.unwrap_err();
        assert_eq!(said(&e), pair("example.openapi.status", &expected));
    }
    // A call that carried no credentials was not rejected for them.
    api.0
        .reply(Reply::json(401, r#"{"error":"sign in first"}"#));
    let list = BindingRequest::new(doc, "listTasks.api");
    let e = invoke(&api, list, &[]).await.unwrap_err();
    assert_eq!(
        said(&e),
        pair(
            "example.openapi.status",
            &format!(
                "{at} asked for credentials the call did not carry (HTTP 401), a status the operation does not declare: sign in first."
            )
        )
    );
    // Another undeclared status keeps its sentence.
    api.0.reply(Reply::json(404, "{}"));
    let e = invoke(&api, me, &[]).await.unwrap_err();
    assert_eq!(
        said(&e),
        pair(
            "example.openapi.status",
            &format!("{at} answered HTTP 404, which the operation does not declare.")
        )
    );
}

#[tokio::test]
async fn a_structured_value_for_a_scalar_parameter_is_refused_not_flattened() {
    let api = api();
    let mut s = spec();
    s["paths"]["/docs/{key}"] = json!({"put":{"operationId":"putDoc",
        "parameters":[
            {"name":"key","in":"path","required":true,"schema":{"type":"string"}},
            {"name":"tags","in":"query","schema":{"type":"array","items":{"type":"string"}}},
            {"name":"rev","in":"query","schema":{"type":["integer","null"]}}],
        "responses":{"204":{"description":"stored"}}}});
    let doc = pulled(&api, json!({"artifact":s})).await;
    // The one path parameter is the input itself: an object would have
    // been sent as /tasks/id,t_1/done.
    let complete = BindingRequest::new(doc.clone(), "completeTask.api");
    let e = invoke(&api, complete, &[r#"{"id":"t_1"}"#])
        .await
        .unwrap_err();
    assert_eq!(
        said(&e),
        pair(
            "ERR_REFUSED",
            "The operation takes its one parameter, id, as the input itself: a string, not an object."
        )
    );
    let put = BindingRequest::new(doc, "putDoc.api");
    for (input, message) in [
        (
            r#"{"key":["a","b"]}"#,
            "The parameter key takes a string, not an array.",
        ),
        (
            r#"{"key":"a","rev":{"n":1}}"#,
            "The parameter rev takes an integer or null, not an object.",
        ),
    ] {
        let e = invoke(&api, put.clone(), &[input]).await.unwrap_err();
        assert_eq!(said(&e), pair("ERR_REFUSED", message));
    }
    assert_eq!(api.0.calls(), 0);
    // An array where the schema allows one is sent as declared.
    api.0.reply(Reply::json(204, ""));
    invoke(&api, put, &[r#"{"key":"a","tags":["x","y"]}"#])
        .await
        .unwrap();
    assert_eq!(
        api.0.requests.borrow()[0].target(),
        "https://api.example.com/v1/docs/a?tags=x&tags=y"
    );
}
