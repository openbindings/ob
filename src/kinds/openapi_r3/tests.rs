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
        assert!(provider.public_choices(None)(name, value.view()).is_none());
    }
}

/// Somebody else writes the description, so what it costs to read follows its size:
/// the list of logins that many operations inherit, or that many paths refer to, is
/// read once, and the description itself once for all that is stored for its source.
#[test]
fn many_operations_and_stored_choices_read_the_logins_once() {
    const MANY: usize = 200;
    let uri = |n: usize| format!("https://docs.test/logins.json#/{n}");
    let list = |from: usize| Vec::from_iter((from..from + MANY).map(|n| json!({(uri(n)):[]})));
    let mut paths = serde_json::Map::new();
    for n in 0..MANY {
        paths.insert(format!("/own/{n}"), json!({"get":{"responses":{}}}));
        let shared = json!({"$ref":"#/components/pathItems/shared"});
        paths.insert(format!("/shared/{n}"), shared);
    }
    let description = json!({"openapi":"3.2.0","info":{"title":"API","version":"1"},
        "security":list(0),"paths":paths,
        "components":{"pathItems":{"shared":{"get":{"security":list(MANY),"responses":{}}}}}});
    let provider = provider();
    let named = |name: String| JsonValue::from_serializable(&json!([name])).unwrap();
    for document in [json!(description.to_string()), description] {
        let source = json!({"kind":openbindings_openapi::KIND_32,"data":{"document":document}});
        let source = JsonValue::from_serializable(&source).unwrap();
        let count = || (description::READS.get(), ALTERNATIVES.get());
        let before = count();
        let public = provider.public_choices(Some(source.view()));
        for n in 0..2 * MANY {
            let login = named(uri(n));
            let shown = public("security", login.view()).map(|it| it.text().into_owned());
            assert_eq!(shown, Some(login.text().into_owned()), "{n}");
        }
        assert!(public("security", named(uri(2 * MANY)).view()).is_none());
        assert_eq!(count(), (before.0 + 1, before.1 + 2 * MANY));

        let before = count();
        let context = json!({"credentials":{"https://api.test":{(uri(0)):"s",(uri(MANY)):"s"}}});
        let context = JsonValue::from_serializable(&context).unwrap();
        let warned = context_warnings(source.get("data"), &context);
        assert_eq!(warned.len(), 0);
        assert_eq!(count(), (before.0 + 1, before.1 + 2 * MANY));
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

/// Without a member map, a target takes the native request. Swagger 2.0 has
/// formData and no cookie, and 3.x the reverse.
#[test]
fn the_native_request_names_the_members_its_edition_has() {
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
    assert_eq!(
        warning(KIND_20),
        said("the native HTTP request: path, query, header, formData, filename and body")
    );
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

/// One call of `read`, whose description is `api` with a path `/read`.
struct Asked {
    loaded: Option<openbindings_context::Context>,
    binding: openbindings::Binding,
    context: JsonValue,
}
impl crate::kinds::CallHints for Asked {
    fn stored_context(&self) -> Option<&openbindings_context::Context> {
        self.loaded.as_ref()
    }
    fn binding(&self) -> Option<&openbindings::Binding> {
        Some(&self.binding)
    }
    fn context(&self) -> Option<&JsonValue> {
        Some(&self.context)
    }
    fn destination(&self) -> Option<String> {
        None
    }
    fn supplied_destination(&self) -> Option<String> {
        None
    }
    fn check_source(&self) -> String {
        String::new()
    }
    fn add_source(&self) -> Option<String> {
        None
    }
    fn readd_source(&self, _: &str) -> Option<String> {
        None
    }
    fn apply_binding(&self) -> String {
        String::new()
    }
    fn source_location(&self, _: &str) -> Option<String> {
        None
    }
}
impl Asked {
    /// The call, and what the adapter still asks for before it sends anything.
    async fn of(
        api: &serde_json::Value,
        context: serde_json::Value,
    ) -> (Self, Option<openbindings_context::ContextChallenge>) {
        use openbindings_invocation::BindingInvoker;
        let doc = json!({
            "openbindings":"0.2.0", "operations":{"read":{}},
            "bindings":{"b":{"operation":"read","source":"s","data":{"method":"get","path":"/read"}}},
            "sources":{"s":{"kind":KIND_31,"data":{
                "location":"https://docs.test/api.json","document":api}}}
        });
        let doc = openbindings::validate_document(doc.to_string()).unwrap();
        let doc = doc.conformant().unwrap();
        let context = JsonValue::from_serializable(&context).unwrap();
        let mut request = BindingRequest::new(doc.clone(), "b");
        request.context = Some(openbindings_context::Context::try_from(context.clone()).unwrap());
        let provider = provider();
        let asked = (provider.invoker().unwrap())
            .handle_preflight(request, CancellationToken::new())
            .await
            .unwrap();
        let binding = doc.bindings().into_iter().flatten().next().unwrap();
        (
            Self {
                binding,
                context,
                loaded: None,
            },
            asked,
        )
    }
}

#[tokio::test]
async fn a_count_of_stored_names_includes_every_name_at_that_origin() {
    let api = json!({"openapi":"3.1.0","info":{"title":"API","version":"1"},
        "servers":[{"url":"https://api.test"}],"security":[{"key":[]}],
        "components":{"securitySchemes":{"key":{"type":"apiKey","in":"header","name":"X-Key"}}},
        "paths":{"/read":{"get":{"responses":{"204":{"description":"done"}}}}}});
    let active = "test-value-active";
    let prior = "test-value-prior";
    let context =
        json!({"credentials":{"https://api.test":{"A":active,"B":active,"C":active,"D":active}}});
    let (mut call, asked) = Asked::of(&api, context).await;
    let asked = asked.unwrap();
    for all in [false, true] {
        let mut loaded = json!({"credentials":{
            "https://api.test":{"A":prior,"B":prior,"C":prior},
            "https://elsewhere.test":{"D":prior}
        }});
        if all {
            loaded["credentials"]["https://api.test"]["D"] = json!(prior);
        }
        call.loaded = Some(
            openbindings_context::Context::try_from(JsonValue::from_serializable(&loaded).unwrap())
                .unwrap(),
        );
        let why = Exchange::observe(false, async {
            provider().explain(crate::kinds::CallEnd::Challenge(&asked), Some(&call))
        })
        .await;
        let label = if all {
            "stored credential scheme names"
        } else {
            "credential scheme names in context"
        };
        let wanted = format!(
            r#"{label} for this origin that this operation does not declare: "A", "B", "C" and 1 more"#
        );
        assert_eq!(
            why.context_note.as_deref(),
            Some(wanted.as_str()),
            "all names present at this origin = {all}"
        );
        assert_eq!(
            why.diagnostic.as_ref().unwrap()["credentialSchemes"]["undeclared"],
            json!(["A", "B", "C", "D"])
        );
        let visible = format!("{why:?}");
        assert!(!visible.contains(active) && !visible.contains(prior));
    }
}

/// The text names the login that a call lacks, and the operation. Of several, it
/// names each in the order of the description, and none as the better one.
#[tokio::test]
async fn the_login_that_a_call_lacks_is_named() {
    let key = |name: &str| json!({"type":"apiKey","in":"header","name":name});
    let api = |security: serde_json::Value| {
        json!({"openapi":"3.1.0","info":{"title":"API","version":"1"},
            "servers":[{"url":"https://api.test"}],"security":security,
            "components":{"securitySchemes":
                {"zeta":key("X-Zeta"),"alpha":key("X-Alpha"),"mid":key("X-Mid")}},
            "paths":{"/read":{"get":{"responses":{"204":{"description":"done"}}}}}})
    };
    let one = json!([{"zeta":[]}]);
    let several = json!([{"zeta":[]},{"mid":[],"alpha":[]},{"alpha":[]}]);
    let secret = "the-stored-value";
    let held = |mut context: serde_json::Value, name: &str| {
        context["credentials"] = json!({"https://api.test":{(name):secret}});
        context
    };
    let none = "zeta (no credential), alpha and mid (no credential), alpha (no credential)";
    let some =
        "zeta (no credential), alpha and mid (no credential for alpha), alpha (no credential)";
    let chosen = |names: &[&str]| json!({"security":names});
    for (security, context, missing, possible) in [
        (&one, json!({}), Some("zeta (no credential)"), None),
        (&one, chosen(&["zeta"]), Some("zeta (no credential)"), None),
        (&several, json!({}), None, Some(none)),
        (&several, held(json!({}), "mid"), None, Some(some)),
        (
            &several,
            chosen(&["zeta"]),
            Some("zeta (no credential)"),
            None,
        ),
        (
            &several,
            held(chosen(&["zeta"]), "alpha"),
            Some("zeta (no credential)"),
            None,
        ),
        (
            &several,
            held(chosen(&["alpha", "mid"]), "alpha"),
            Some("alpha and mid (no credential for mid)"),
            None,
        ),
    ] {
        let (call, asked) = Asked::of(&api(security.clone()), context.clone()).await;
        let asked = asked.unwrap_or_else(|| panic!("{context}"));
        let why = Exchange::observe(false, async {
            provider().explain(crate::kinds::CallEnd::Challenge(&asked), Some(&call))
        })
        .await;
        let missing = missing.map(|it| format!("missing login for operation read: {it}"));
        assert_eq!(why.missing_login, missing, "{context}");
        let possible = possible.map(|it| format!("possible logins for operation read: {it}"));
        assert_eq!(why.open_choice, Vec::from_iter(possible), "{context}");
        assert!(!format!("{why:?}").contains(secret), "{why:?}");
    }
}

/// A required parameter that shares its place with a login chooses none. The one
/// that the kind then offers alone is not said to be the one that is missing, and
/// the review of a new version does not say that a call goes on without a login.
#[tokio::test]
async fn a_required_parameter_makes_no_login_the_missing_one() {
    use crate::kinds::{DescriptionReader, KeptContext, Then};
    let key = |place: &str, name: &str| json!({"type":"apiKey","in":place,"name":name});
    let api = |required: bool, security: serde_json::Value| {
        json!({"openapi":"3.1.0","info":{"title":"API","version":"1"},
            "servers":[{"url":"https://api.test"}],"security":security,
            "components":{"securitySchemes":
                {"key":key("query", "api_key"),"user":key("header", "X-User")}},
            "paths":{"/read":{"get":{"responses":{"204":{"description":"done"}},
                "parameters":[{"in":"query","name":"api_key","required":required,
                    "schema":{"type":"string"}}]}}}})
    };
    let (one, two) = (json!([{"key":[]}]), json!([{"user":[]},{"key":[]}]));
    let optional = json!([{},{"key":[]}]);
    let secret = "the-stored-value";
    let held = json!({"credentials":{"https://api.test":{"key":secret}}});
    for (required, security, context, missing, possible) in [
        (true, &one, json!({}), true, None),
        (true, &two, json!({"security":["key"]}), true, None),
        (true, &two, json!({}), false, Some("key (no credential)")),
        (
            true,
            &two,
            held.clone(),
            false,
            Some("key (has a credential)"),
        ),
        (
            true,
            &optional,
            json!({}),
            false,
            Some("key (no credential)"),
        ),
        (
            false,
            &two,
            held,
            false,
            Some("user (no credential), key (has a credential)"),
        ),
    ] {
        let said = format!("{required} {security} {context}");
        let (call, asked) = Asked::of(&api(required, security.clone()), context).await;
        let asked = asked.unwrap_or_else(|| panic!("{said}"));
        let before = description::READS.get();
        let why = Exchange::observe(false, async {
            provider().explain(crate::kinds::CallEnd::Challenge(&asked), Some(&call))
        })
        .await;
        // Only where a login may be left out is the whole description read again.
        let read = description::READS.get() - before;
        let is_left_out = !missing && required;
        assert_eq!(read, usize::from(is_left_out), "{said}");
        let lacks = missing.then(|| "missing login for operation read: key (no credential)".into());
        assert_eq!(why.missing_login, lacks, "{said}");
        let first = why.open_choice.first().map(String::as_str);
        let possible = possible.map(|it| format!("possible logins for operation read: {it}"));
        assert_eq!(first, possible.as_deref(), "{said}");
        assert!(!format!("{why:?}").contains(secret), "{why:?}");
    }

    // Without the parameter's value a call needs the key, and else none.
    let old = json!([{"user":[]}]);
    for (required, then) in [(true, Then::Stops), (false, Then::NoLogin)] {
        let (was, _) = Asked::of(&api(required, old.clone()), json!({})).await;
        let (is, _) = Asked::of(&api(required, optional.clone()), json!({})).await;
        let [was_source, is_source] = [&was, &is].map(|it| it.binding.source().data().unwrap());
        let context = JsonValue::from_serializable(&json!({"security":["user"]})).unwrap();
        let data = is.binding.data().unwrap();
        for all in [false, true] {
            let check = description::Reader.kept_context_check(was_source.view(), is_source.view());
            let targets = [data.view()];
            let found = check.unwrap()(KeptContext {
                contexts: [context.view(); 2],
                targets: (!all).then_some([&targets[..]; 2]),
                own: false,
            });
            assert_eq!(found[0].then, then, "{required} {all}");
        }
    }
}

/// Wherever a description writes its servers, a call, the check of what a person
/// chose and the review of a new version take the same ones. An empty list leaves
/// it to the next.
#[tokio::test]
async fn a_call_and_a_review_read_the_same_servers() {
    use crate::kinds::{DescriptionReader, KeptContext};
    const LEVELS: [&str; 3] = ["own", "item", "root"];
    let list = |level: &str| {
        let of = |name: &str| json!({(name):{"default":"a"}});
        json!([{"url":format!("https://{level}.test/{{p}}"),"variables":of("p")},
            {"url":format!("https://{level}.test/fixed"),"variables":of("q")}])
    };
    for (case, referred) in (0..27).flat_map(|case| [(case, false), (case, true)]) {
        let written = [case % 3, case / 3 % 3, case / 9];
        let mut parts = [
            json!({"responses":{"204":{"description":"done"}}}),
            json!({}),
            json!({"openapi":"3.1.0","info":{"title":"API","version":"1"}}),
        ];
        for ((part, how), level) in parts.iter_mut().zip(written).zip(LEVELS) {
            match how {
                0 => {}
                1 => part["servers"] = json!([]),
                _ => part["servers"] = list(level),
            }
        }
        let [own, mut item, mut api] = parts;
        item["get"] = own;
        if referred {
            api["components"] = json!({"pathItems":{"it":item}});
            item = json!({"$ref":"#/components/pathItems/it"});
        }
        api["paths"] = json!({"/read":item});
        let level =
            (LEVELS.into_iter().zip(written)).find_map(|(it, how)| (how == 2).then_some(it));
        let named = |text: &str| -> Vec<&str> {
            let of = |it: &&str| text.contains(&format!("https://{it}.test/fixed"));
            LEVELS.into_iter().filter(of).collect()
        };
        let expected = Vec::from_iter(level);

        // The adapter asks which server to use, and lists them.
        let (call, asked) = Asked::of(&api, json!({})).await;
        let asked = asked.map(|it| it.value().value().text().into_owned());
        assert_eq!(
            named(&asked.unwrap_or_default()),
            expected,
            "the call: {api}"
        );

        let source = call.binding.source().data().unwrap();
        let data = call.binding.data().unwrap();
        let bindings = [data.view()];
        let reach = description::reach(Some(source.view()), Some(&bindings));
        let to = format!("{:?}", reach.to.unwrap());
        assert_eq!(named(&to), expected, "where it leads: {api}");
        assert_eq!(to.contains("https://docs.test/"), level.is_none(), "{to}");

        let context = |server| JsonValue::from_serializable(&json!({"server":server})).unwrap();
        let idle = context(json!({"variables":{"q":"b"}}));
        let idle = description::unused_choice(&call.binding, &idle);
        assert_eq!(
            idle.is_some(),
            level.is_some(),
            "a choice without effect: {api}"
        );

        let elsewhere = context(json!({"url":"https://elsewhere.test"}));
        let check = description::Reader.kept_context_check(source.view(), source.view());
        let found = check.unwrap()(KeptContext {
            contexts: [elsewhere.view(); 2],
            targets: Some([&bindings; 2]),
            own: false,
        });
        assert_eq!(named(&found[0].said), expected, "the review: {api}");
    }
}

/// What a preflight adds of a `$ref` beside the operation costs no second reading
/// of a description embedded as an object, and is still said wherever one is.
#[test]
fn a_preflight_reads_the_description_again_only_where_an_operation_may_hold_a_reference() {
    let responses = json!({"204":{"description":"done"}});
    let plain = json!({"responses":responses});
    let held = json!({"$ref":"other.yaml#/get", "responses":responses});
    let description = json!({
        "openapi":"3.2.0", "info":{"title":"API","version":"1"},
        "paths":{
            "/a~b/{id}":{
                "parameters":[{"name":"id","in":"path","required":true,"schema":{"type":"string"}}],
                "get":plain, "post":held, "additionalOperations":{"PURGE":plain,"COPY":held}
            },
            "/moved":{"$ref":"#/components/pathItems/moved"}
        },
        "components":{"pathItems":{"moved":{"get":held,"put":plain}}}
    });
    let provider = provider();
    let source = json!(description.to_string());
    // Whether the note is given, and the readings it takes of an object and of text.
    for (path, member, method, given, object) in [
        ("/a~b/{id}", "method", "get", false, 0),
        ("/a~b/{id}", "method", "post", true, 1),
        ("/a~b/{id}", "additionalMethod", "PURGE", false, 0),
        ("/a~b/{id}", "additionalMethod", "COPY", true, 1),
        ("/a~b/{id}", "method", "delete", false, 0),
        ("/moved", "method", "get", true, 1),
        ("/moved", "method", "put", false, 1),
    ] {
        for (document, readings) in [(&description, object), (&source, 1)] {
            let doc = json!({
                "openbindings":"0.2.0", "operations":{"call":{}},
                "bindings":{"b":{"operation":"call","source":"s","data":{"path":path,(member):method}}},
                "sources":{"s":{"kind":openbindings_openapi::KIND_32,"data":{"document":document}}}
            });
            let doc = openbindings::validate_document(doc.to_string())
                .unwrap()
                .conformant()
                .unwrap();
            let before = description::READS.get();
            let note = provider.preflight_note(&doc.binding("b").unwrap());
            let case = format!("{method} {path}, text: {}", document.is_string());
            assert_eq!(note.is_some(), given, "{case}: {note:?}");
            assert_eq!(description::READS.get() - before, readings, "{case}");
        }
    }
}
