use super::*;
use crate::kinds::{self, Provider};
use openbindings_context::ContextChallenge;
use openbindings_invocation::{BindingInvoker, BindingRequest, InvocationError, ProviderIo};
use openbindings_kind_description::{KindDescriptor, KindSummary};
use openbindings_source_pull::{PullFailure, PullRequest, PullResult, SourcePuller};
use serde_json::json;
use std::{
    future::{Ready, ready},
    rc::Rc,
};

struct Bridge {
    kind: &'static str,
    offline: bool,
    pull: bool,
}
impl Bridge {
    fn data(&self) -> serde_json::Value {
        let mut r = json!({"kind":self.kind,"description":"Bridge example.\r\n\r\nIt takes\nany string.","supports":[INVOKE_BINDING],
        "invoke":{"description":"contacts the bridge","executes":false},"bindingData":{"type":"string"},"x-revision":23});
        if self.pull {
            r["supports"] = json!([PULL_SOURCE, INVOKE_BINDING]);
            r["pull"] = json!({"description":"reads the bridge","executes":true});
        }
        r
    }
}
impl KindDescriptor for Bridge {
    type Error = io::Error;
    type List<'a> = Ready<io::Result<Vec<KindSummary>>>;
    type Describe<'a> = Ready<io::Result<KindDescription>>;
    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        ready(if self.offline {
            Err(io::Error::other("test unavailable"))
        } else {
            let raw = json!({"kind":self.kind,"supports":self.data()["supports"]});
            Ok(vec![
                KindSummary::from_json(JsonValue::parse(raw.to_string()).unwrap()).unwrap(),
            ])
        })
    }
    fn handle_describe_kind(
        &self,
        _: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        ready(if self.offline {
            Err(io::Error::other("test unavailable"))
        } else {
            let mut fields: std::collections::BTreeMap<String, JsonValue> =
                serde_json::from_str(&self.data().to_string()).unwrap();
            fields.insert(
                "x-scale".into(),
                JsonValue::parse("1.230000000000000000001e-170").unwrap(),
            );
            Ok(KindDescription::from_json(JsonValue::from_serializable(&fields).unwrap()).unwrap())
        })
    }
}
impl BindingInvoker for Bridge {
    type Invoke<'a> = Ready<Result<(), InvocationError>>;
    type Preflight<'a> = Ready<Result<Option<ContextChallenge>, InvocationError>>;
    fn handle_invoke(
        &self,
        _: BindingRequest,
        _: ProviderIo,
        _: CancellationToken,
    ) -> Self::Invoke<'_> {
        panic!("description must never invoke")
    }
    fn handle_preflight(&self, _: BindingRequest, _: CancellationToken) -> Self::Preflight<'_> {
        panic!("description must never preflight")
    }
}
impl SourcePuller for Bridge {
    type Error = io::Error;
    type Pull<'a> = Ready<Result<PullResult, PullFailure<io::Error>>>;
    fn handle_pull_source(&self, _: PullRequest, _: CancellationToken) -> Self::Pull<'_> {
        panic!("description must never pull")
    }
}
fn add(
    reg: &mut Registry,
    kind: &'static str,
    origin: &str,
    invoke: i64,
    pull: Option<i64>,
    offline: bool,
) {
    let bridge = Rc::new(Bridge {
        kind,
        offline,
        pull: pull.is_some(),
    });
    let mut p = Provider::new(kind, origin, bridge.clone()).with_invoker(bridge.clone(), invoke);
    if let Some(pref) = pull {
        p = p.with_puller(bridge, pref);
    }
    reg.register(p);
}
const HEADER: &str = "KIND                SUPPORTS               PROVIDER\n";
const BUILTIN: &str = "example.openapi@1   check, pull, invoke    built in (preview)\n";
const QUEUE: &str = "fixture.queue@1     invoke                 delegate d_0001\n";
const BRIDGE: &str = "fixture.bridge@1    pull, invoke           delegate d_0002\n";

/// J26, J27 and J29: with no delegate registered, the list is what this ob
/// has built in.
#[tokio::test]
async fn j26_j27_and_j29_list_only_the_built_in_kind() {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(
        list(&kinds::registry(), false, &mut out, &mut err)
            .await
            .unwrap(),
        Status::Done
    );
    assert_eq!(out, format!("{HEADER}{BUILTIN}").as_bytes());
    assert!(err.is_empty());
}

/// Each delegate's row is what its Kind Descriptor advertises, after the
/// built-in kinds, in registration order. The invoke registration is a
/// test-only role this ob's delegate add refuses (choice 74), so the test
/// stands for no session.
#[tokio::test]
async fn the_list_adds_what_each_delegate_advertises_in_registration_order() {
    let mut reg = kinds::registry();
    add(&mut reg, "fixture.queue@1", "d_0001", 0, None, false);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(
        list(&reg, false, &mut out, &mut err).await.unwrap(),
        Status::Done
    );
    assert_eq!(out, format!("{HEADER}{BUILTIN}{QUEUE}").as_bytes());
    assert!(err.is_empty());
    add(&mut reg, "fixture.bridge@1", "d_0002", 0, Some(0), false);
    let mut out = Vec::new();
    list(&reg, false, &mut out, &mut Vec::new()).await.unwrap();
    assert_eq!(out, format!("{HEADER}{BUILTIN}{QUEUE}{BRIDGE}").as_bytes());
}

#[tokio::test]
async fn unasked_delegate_is_named_and_unknown_support_has_no_verdict() {
    let mut reg = kinds::registry();
    add(&mut reg, "example.offline", "d_down", 3, None, true);
    reg.unavailable("d_other".into(), "it did not answer".into());
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(
        list(&reg, true, &mut out, &mut err).await.unwrap(),
        Status::Done
    );
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["kinds"].as_array().unwrap().len(), 1);
    assert_eq!(
        v["unasked"],
        json!([{"delegate":"d_other","reason":"delegate-unavailable"},{"delegate":"d_down","reason":"delegate-unavailable"}])
    );
    // d_other was skipped, with its cause, when the registry was assembled.
    assert_eq!(
        String::from_utf8(err.clone()).unwrap(),
        "warning: could not ask delegate d_down\n"
    );
    out.clear();
    err.clear();
    assert_eq!(
        describe(&reg, &[], "unknown", false, &mut out, &mut err)
            .await
            .unwrap(),
        Status::NoVerdict
    );
    assert!(out.is_empty());
    assert_eq!(
        String::from_utf8(err).unwrap(),
        "error: could not establish support for unknown: delegate d_other could not be asked, it did not answer\n\
         hint: ob delegate list shows the registrations\n"
    );
}

#[tokio::test]
async fn descriptor_selection_prefers_the_pull_job_then_prefers_builtin_at_an_equal_rank() {
    let mut reg = kinds::registry();
    let k = "example.openapi@1";
    add(&mut reg, k, "d_invoke", 100, None, false);
    add(&mut reg, k, "d_first", 3, Some(0), false);
    assert_eq!(reg.get(k).unwrap().origin(), "built-in");
    assert_eq!(reg.for_invoke(k).unwrap().origin(), "d_invoke");
    add(&mut reg, k, "d_pull", 0, Some(2), false);
    add(&mut reg, k, "d_later", 0, Some(2), false);
    assert_eq!(reg.get(k).unwrap().origin(), "d_pull");
    let mut out = Vec::new();
    describe(&reg, &[], k, true, &mut out, &mut Vec::new())
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["provider"], "d_pull");
    assert_eq!(v["pull"]["executes"], true);
    assert_eq!(v["x-revision"], 23);
    assert!(
        std::str::from_utf8(&out)
            .unwrap()
            .contains("1.230000000000000000001e-170")
    );
    add(&mut reg, k, "d_failed", 0, Some(9), true);
    out.clear();
    let mut err = Vec::new();
    assert_eq!(
        describe(&reg, &[], k, true, &mut out, &mut err)
            .await
            .unwrap(),
        Status::NoVerdict
    );
    assert!(out.is_empty());
    assert!(String::from_utf8(err).unwrap().contains("d_failed"));
    reg.unavailable("d_failed".into(), "it did not answer".into());
    assert_eq!(
        describe(&reg, &[], k, true, &mut out, &mut Vec::new())
            .await
            .unwrap(),
        Status::Done
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out).unwrap()["provider"],
        "d_pull"
    );
}

#[tokio::test]
async fn a_description_keeps_its_paragraphs_and_execution_reads_plainly() {
    let mut reg = kinds::registry();
    add(&mut reg, "example.bridge@1", "d_91c2", 0, Some(0), false);
    let mut out = Vec::new();
    describe(
        &reg,
        &[],
        "example.bridge@1",
        false,
        &mut out,
        &mut Vec::new(),
    )
    .await
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.starts_with(
            "example.bridge@1 (delegate d_91c2)\nBridge example.\n\nIt takes any string.\n\nSupports   pull, invoke\n"
        ),
        "{text}"
    );
    assert!(text.contains("\nPull       reads the bridge (executes what its data names)\n"));
    assert!(text.contains("\nInvoke     contacts the bridge (executes nothing on this machine)\n"));
}

#[test]
fn descriptions_wrap_by_one_rule_that_reproduces_j27() {
    let lines = |label: &str, text: &str| {
        let mut out = Vec::new();
        wrap(&mut out, label, text).unwrap();
        String::from_utf8(out).unwrap()
    };
    // J27's lines, as the draft prints them.
    assert_eq!(
        lines(
            "Pull       ",
            "reads the embedded document, or fetches the one at origin; sends no other request (does not execute)"
        ),
        "Pull       reads the embedded document, or fetches the one at origin;\n           sends no other request (does not execute)\n"
    );
    assert_eq!(
        lines(
            "Check      ",
            "fetches the OpenAPI document when asked to embed it, or confirms it is served at origin; sends no other request (does not execute)"
        ),
        "Check      fetches the OpenAPI document when asked to embed it, or confirms\n           it is served at origin; sends no other request (does not execute)\n"
    );
    // The same rule at any clause boundary, for any provider's sentence: a
    // line never ends on the first word of a new clause or sentence.
    assert_eq!(
        lines(
            "Invoke     ",
            "contacts the bridge listening on the configured local socket. It then runs the call (executes)"
        ),
        "Invoke     contacts the bridge listening on the configured local socket.\n           It then runs the call (executes)\n"
    );
    assert_eq!(
        lines(
            "",
            "the bridge reads the configuration from the file the source data names, so it starts"
        ),
        "the bridge reads the configuration from the file the source data names,\nso it starts\n"
    );
}

/// The did-you-mean of a kind nothing supports: another case or version, the
/// name without its namespace or version, or a near spelling by the test
/// every name is suggested by. Two edits make any name of two characters of
/// any other, so they alone say nothing of what was meant (D3).
#[test]
fn a_supported_kind_is_suggested_when_one_is_close() {
    let mut reg = kinds::registry();
    add(&mut reg, "q1", "d_0001", 0, None, false);
    for (typed, meant) in [
        ("EXAMPLE.OPENAPI@1", Some("example.openapi@1")),
        ("example.openapi@2", Some("example.openapi@1")),
        ("openapi@1", Some("example.openapi@1")),
        ("Openapi", Some("example.openapi@1")),
        ("EXAMPLE.OPNAPI@1", Some("example.openapi@1")),
        ("Q1", Some("q1")),
        ("q2", Some("q1")),
        ("xy", None),
        ("x", None),
        ("example.grpc@1", None),
    ] {
        assert_eq!(suggest(&reg, typed), meant, "{typed}");
    }
}
