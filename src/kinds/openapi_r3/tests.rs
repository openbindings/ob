use super::*;
use crate::kinds::Hop;
use openbindings::ConformantDocument;
use openbindings_invocation::{
    BindingInvokerExt, BindingRequest, CancellationToken, Invocation, InvocationError, OutputEvent,
};
use openbindings_openapi::{
    Cancellation, Outcome,
    transport::{
        BodyState, HeaderDelivery, HostCapabilities, PreparedRequest, Provenance, ResponseInput,
        TransportResult, UploadState,
    },
};
use serde_json::json;
use std::{future::Future, sync::Arc};

type Ended = Result<(), InvocationError>;

#[test]
fn the_diagnostic_reports_only_methods_admitted_by_the_binding_kind() {
    for method in [
        "get", "put", "post", "delete", "options", "head", "patch", "trace", "query",
    ] {
        let data = JsonValue::from_serializable(&json!({"method": method})).unwrap();
        let fields = explanation::binding_diagnostic(data.view()).unwrap();
        assert_eq!(fields["method"], method.to_ascii_uppercase());
    }
    let extension = JsonValue::parse(r#"{"additionalMethod":"Purge"}"#).unwrap();
    assert_eq!(
        explanation::binding_diagnostic(extension.view()).unwrap()["method"],
        "Purge"
    );
    for data in [
        json!({}),
        json!({"method": 1}),
        json!({"method": "nonsense"}),
        json!({"method": "get", "additionalMethod": "PURGE"}),
        json!({"additionalMethod": "with space"}),
    ] {
        let data = JsonValue::from_serializable(&data).unwrap();
        assert!(explanation::binding_diagnostic(data.view()).is_none());
    }
}

#[test]
fn storing_context_checks_effective_security_across_path_references() {
    let yaml = r#"
openapi: 3.1.2
info: { title: Kiln, version: '1' }
security: [{global: []}]
paths:
  /use:
    $ref: '#/components/pathItems/selected'
components:
  pathItems:
    selected:
      get:
        security: [{local: []}]
        responses: {'204': { description: Done }}
"#;
    let context = JsonValue::from_serializable(&json!({"credentials":{
        "https://kiln.test":{"global":"one", "local":"two"}
    }}))
    .unwrap();
    for (reference, expected) in [
        (
            "#/components/pathItems/selected",
            vec![r#"no operation of this source declares credential scheme "global""#],
        ),
        ("missing.yaml#/selected", vec![]),
    ] {
        let source = JsonValue::from_serializable(&json!({
            "document":yaml.replace("#/components/pathItems/selected", reference)
        }))
        .unwrap();
        let warnings = context_warnings(Some(source.view()), &context);
        assert_eq!(
            warnings
                .iter()
                .map(|warning| warning.message.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        for warning in warnings {
            if warning.message.contains("declares credential scheme") {
                assert_eq!(
                    warning.hints,
                    ["remove that credential member or refresh the source description"]
                );
            }
        }
    }
}

fn document(server: &str) -> ConformantDocument {
    let doc = json!({
        "openbindings":"0.2.0", "operations":{"read":{}},
        "bindings":{"b":{"operation":"read","source":"s","data":{"method":"get","path":"/read"}}},
        "sources":{"s":{"kind":KIND_31,"data":{"document":{
            "openapi":"3.1.0","info":{"title":"API","version":"1"},
            "servers":[{"url":server}],
            "paths":{"/read":{"get":{"responses":{"204":{"description":"done"}}}}}
        }}}}
    });
    openbindings::validate_document(doc.to_string())
        .unwrap()
        .conformant()
        .unwrap()
}

/// A transport that records each request as ob's does, then yields, so
/// calls polled together interleave, and answers 204.
async fn answer(request: PreparedRequest, cancellation: Cancellation) -> Outcome {
    let origin = reqwest::Url::parse(request.target())
        .unwrap()
        .origin()
        .ascii_serialization();
    Exchange::record(Hop {
        origin,
        status: Some(204),
        dispatched: true,
        failure: None,
        bound: None,
        credentials: Vec::new(),
        proxy: None,
    });
    tokio::task::yield_now().await;
    request
        .invoke(
            cancellation,
            &HostCapabilities::programmable(),
            |_, _| async move {
                let mut response = ResponseInput::new(
                    204,
                    vec![],
                    Arc::from([]),
                    BodyState::Complete,
                    Provenance::Wire,
                );
                response.header_delivery = HeaderDelivery::Complete;
                TransportResult {
                    upload: UploadState::Complete,
                    response: Some(response),
                    error_detail: None,
                }
            },
        )
        .await
}

fn provider() -> Provider {
    let mut registry = Registry::default();
    register(&mut registry, answer);
    registry.get(KIND_31).unwrap().clone()
}

#[test]
fn malformed_choices_have_no_public_value() {
    let provider = provider();
    for (name, text) in [
        ("security", r#"["scheme",42]"#),
        (
            "server",
            r#"{"url":"https://api.test","variables":{"port":443}}"#,
        ),
        (
            "server",
            r#"{"baseUrl":"https://api.test","extra":"private"}"#,
        ),
    ] {
        let value = JsonValue::parse(text).unwrap();
        assert!(provider.public_choice(name, value.view()).is_none());
    }
}

/// Close the input and read the call to its end, giving its terminal event.
async fn finish(call: Invocation<impl Future<Output = Ended>>) -> String {
    let (mut input, mut output) = call.split();
    input.close();
    while let Some(event) = output.next().await {
        match event {
            OutputEvent::Complete => return "complete".into(),
            OutputEvent::Error(e) => return e.code().to_owned(),
            _ => {}
        }
    }
    panic!("invocation closed without a terminal event");
}

fn start<'a>(provider: &'a Provider, server: &str) -> Invocation<impl Future<Output = Ended> + 'a> {
    provider
        .invoker()
        .unwrap()
        .invoke(
            BindingRequest::new(document(server), "b"),
            CancellationToken::new(),
        )
        .unwrap()
}

fn origins(exchange: Option<Exchange>) -> Vec<String> {
    exchange
        .unwrap()
        .hops
        .into_iter()
        .map(|hop| hop.origin)
        .collect()
}

#[tokio::test]
async fn only_the_first_unsafe_request_looks_up_the_other_document_for_its_notice() {
    Exchange::observe(false, async {
        let origin = "http://api.test";
        for method in ["GET", "HEAD", "OPTIONS", "TRACE"] {
            Exchange::unconfigured_source("api", false, async {
                panic!("unexpected store lookup")
            });
            assert!(sending_notice(method, origin).await.is_none());
            assert!(sending_notice("POST", origin).await.is_none());
        }
        Exchange::unconfigured_source("api", true, async { Some("original.obi".into()) });
        let line = sending_notice("POST", origin).await.unwrap();
        assert!(line.contains("an earlier version of this source entry"));
        assert!(line.ends_with("Context for this entry is stored for original.obi."));
        assert!(sending_notice("POST", origin).await.is_none());
    })
    .await;
}

#[tokio::test]
async fn overlapping_calls_through_one_provider_keep_separate_records() {
    let p = provider();
    let observed = |server| {
        let p = &p;
        Exchange::observe(false, async move {
            let code = finish(start(p, server)).await;
            (code, Exchange::current())
        })
    };
    let ((a, first), (b, second)) =
        tokio::join!(observed("http://a.test"), observed("http://b.test"));
    assert_eq!((a.as_str(), b.as_str()), ("complete", "complete"));
    assert_eq!(origins(first), ["http://a.test"]);
    assert_eq!(origins(second), ["http://b.test"]);
}

#[test]
fn the_adapter_accepts_obs_options_and_they_hold_an_obi_worth() {
    let options = options();
    let limits = crate::document_limits::json();
    assert_eq!(options.description_limits().nodes, limits.max_nodes);
    let obi = limits.max_bytes;
    assert!(OpenApi::new(options.clone()).is_ok());
    assert_eq!(options.description_limits().document_bytes, obi);
    assert_eq!(options.limits.document_bytes, 32 << 20);
    assert_eq!(options.limits.body_bytes, 32 << 20);
    assert_eq!(options.limits.nodes, 1_000_000);
    assert_eq!((options.source_bytes, options.result_bytes), (obi, obi));
}

/// A call that could make no connection is offered the context member
/// that sends it to a base URL of the caller's own (OA31-126), in the
/// form the member takes: the member ob's options accept, and the one the
/// kind's description, which ob kind shows, names.
#[test]
fn the_destination_words_name_the_base_url_member_ob_accepts() {
    use openbindings_kind_description::{DescribeKindRequest, KindDescriptor};
    assert!(options().caller_base_url);
    let words = provider().destination().unwrap();
    let example = words.split_once("such as ").unwrap().1;
    let value: serde_json::Value = serde_json::from_str(example).unwrap();
    assert!(words.contains("the context member server.baseUrl"));
    assert!(value["server"]["baseUrl"].is_string());
    for (_, kind) in EDITIONS {
        let described = adapter()
            .handle_describe_kind(
                DescribeKindRequest::new(kind).unwrap(),
                CancellationToken::new(),
            )
            .into_inner()
            .unwrap();
        let text = described.description().as_str().unwrap().into_owned();
        assert!(text.contains(" server.baseUrl, "), "{text}");
    }
}

/// An answer that elects another security alternative than the context
/// did is named by its schemes and the context's election (OA31-100 step
/// 1). The context's names are said only when the description declares
/// each, in an embedded object, JSON or YAML text; otherwise it is "the
/// alternative the context elected". The same set, or no election, is no
/// replacement.
#[test]
fn a_replaced_election_names_only_what_the_description_declares() {
    let parse = |text: &str| JsonValue::parse(text).unwrap();
    let schemes = r#"{"openapi":"3.1.0","info":{"title":"test","version":"1"},"paths":{},"components":{"securitySchemes":{"key":{},"bearer":{},"basic":{}}}}"#;
    let embedded = parse(&format!(r#"{{"document":{schemes}}}"#));
    let text = parse(&json!({ "document": schemes }).to_string());
    let yaml = parse(
        r#"{"document":"openapi: 3.1.0\ninfo: {title: test, version: '1'}\npaths: {}\ncomponents:\n  securitySchemes:\n    key: {}\n"}"#,
    );
    let answer = parse(r#"{"security":["bearer"],"credentials":{}}"#);
    let said = |source: &JsonValue, carried: &str, answer: &JsonValue| {
        reelected(Some(source), &parse(carried), answer, false)
    };
    let named = "the security alternative bearer replaces key, which the context elected";
    let unnamed = "the security alternative bearer replaces the alternative the context elected";
    let key = r#"{"security":["key"]}"#;
    assert!(reelected(Some(&embedded), &parse(key), &answer, true).is_none());
    assert_eq!(said(&embedded, key, &answer).as_deref(), Some(named));
    assert_eq!(said(&text, key, &answer).as_deref(), Some(named));
    assert_eq!(said(&yaml, key, &answer).as_deref(), Some(named));
    assert_eq!(
        said(&embedded, r#"{"security":["sk-not-a-name"]}"#, &answer).as_deref(),
        Some(unnamed)
    );
    assert_eq!(
        said(&embedded, r#"{"security":[]}"#, &answer).as_deref(),
        Some(
            "the security alternative bearer replaces the anonymous alternative, which the context elected"
        )
    );
    assert_eq!(
        said(&embedded, key, &parse(r#"{"security":["basic","key"]}"#)).as_deref(),
        Some("the security alternative basic and key replaces key, which the context elected")
    );
    assert_eq!(
        said(&embedded, key, &parse(r#"{"security":[]}"#)).as_deref(),
        Some("the anonymous alternative replaces key, which the context elected")
    );
    assert_eq!(said(&embedded, r#"{"security":["bearer"]}"#, &answer), None);
    assert_eq!(said(&embedded, r#"{"credentials":{}}"#, &answer), None);
}

/// Swagger 2.0 declares its schemes in securityDefinitions, in an embedded
/// object or text alike, so a source with one may need credentials. A 3.x
/// member it does not define names no scheme of its own.
#[test]
fn swagger_schemes_are_its_security_definitions() {
    let parse = |text: &str| JsonValue::parse(text).unwrap();
    let names = |data: &JsonValue| declared_schemes(data.view()).unwrap();
    let key = BTreeSet::from(["key".to_owned()]);
    let defined = r#"{"swagger":"2.0","info":{"title":"t","version":"1"},"paths":{},"securityDefinitions":{"key":{"type":"apiKey","name":"X-Key","in":"header"}}}"#;
    assert_eq!(names(&parse(&format!(r#"{{"document":{defined}}}"#))), key);
    assert_eq!(
        names(&parse(&json!({ "document": defined }).to_string())),
        key
    );
    let yaml = parse(
        r#"{"document":"swagger: '2.0'\ninfo: {title: t, version: '1'}\npaths: {}\nsecurityDefinitions:\n  key: {type: basic}\n"}"#,
    );
    assert_eq!(names(&yaml), key);
    let decoy = r#"{"document":{"swagger":"2.0","info":{"title":"t","version":"1"},"paths":{},"components":{"securitySchemes":{"key":{}}}}}"#;
    assert!(names(&parse(decoy)).is_empty());
    use crate::kinds::DescriptionReader;
    let reader = description::Reader;
    assert!(reader.may_require_credentials(parse(&format!(r#"{{"document":{defined}}}"#)).view()));
    assert!(!reader.may_require_credentials(parse(decoy).view()));
}

/// Without a member map, the 2.0 preview's target takes the native request
/// without cookie or formData, which it does not support; 3.x words stay.
#[test]
fn the_swagger_native_request_names_no_cookie_or_form_data() {
    let mut registry = Registry::default();
    register(&mut registry, answer);
    let source = JsonValue::from_serializable(&json!({"document":{
        "swagger":"2.0","info":{"title":"t","version":"1"},
        "paths":{"/tasks/{id}":{"delete":{"responses":{"200":{"description":"Removed"}}}}}
    }}))
    .unwrap();
    let data =
        JsonValue::from_serializable(&json!({"path":"/tasks/{id}","method":"delete"})).unwrap();
    let document =
        JsonValue::from_serializable(&json!({"operations":{"op":{"input":{"type":"string"}}}}))
            .unwrap();
    let warning = |kind| {
        registry
            .get(kind)
            .unwrap()
            .input_mismatch(Some(&source), &data, document.view(), "op")
            .map(|m| m.sentence("the target"))
    };
    let said = |what: &str| {
        Some(format!(
            "the target takes an object as its input ({what}), but operation op's input is a string, so no input satisfies both"
        ))
    };
    let swagger = warning(KIND_20);
    assert_eq!(
        swagger,
        said("the native HTTP request: path, query, header and body")
    );
    assert!(!swagger.as_deref().unwrap().contains("cookie"));
    assert!(!swagger.as_deref().unwrap().contains("formData"));
    for kind in [KIND_30, KIND_31] {
        assert_eq!(
            warning(kind),
            said("the native HTTP request: path, query, header, cookie and body")
        );
    }
    assert_eq!(
        warning(KIND_32),
        said("the native HTTP request: path, query, querystring, header, cookie and body")
    );
}
