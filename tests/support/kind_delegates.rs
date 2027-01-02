use super::*;
use crate::kinds::{self, Provider};
use openbindings_context::ContextChallenge;
use openbindings_invocation::{BindingInvoker, BindingRequest, InvocationError, ProviderIo};
use openbindings_kind_description::{KindDescriptor, KindSummary};
use openbindings_source_pull::{PullFailure, PullOutcome, PullRequest, SourcePuller};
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
        let mut r = json!({"kind":self.kind,"description":"Bridge example.\r\n\r\nIt takes\nany string.\n\nerror: not ob's","supports":[INVOKE_BINDING],
        "invoke":{"description":"contacts the bridge","executes":false},"bindingData":{"type":"string"},"x-revision":23,"jobs":["its own"],"warnings":["its own"]});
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
    type Pull<'a> = Ready<Result<PullOutcome, PullFailure<io::Error>>>;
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
const HEADER: &str = "KIND                       SUPPORTS               PROVIDER\n";
const BEFORE: &str = "local.openapi-3.2.r5       check, pull, invoke    built in (preview)
local.openapi-3.1.r4       check, pull, invoke    built in (preview)
local.openapi-3.0.r4       check, pull, invoke    built in (preview)
local.openapi-2.0.r4       check, pull, invoke    built in (preview)
local.usage-7.7.r2         check, invoke          built in (preview)
";
const GRAPH: &str = "local.operation-graph.r1   invoke                 built in (preview)\n";
/// What ob has built in, as ob lists it.
fn builtin() -> String {
    let (mcp, literal) = (crate::kinds::MCP_KIND, crate::kinds::LITERAL_KIND);
    format!(
        "{BEFORE}{mcp:<27}check, pull, invoke    built in (preview)\n{GRAPH}\
         {literal:<27}check, invoke          built in (preview)\n\
         local.jsonata.r2           check, invoke          built in (preview)\n"
    )
}
const QUEUE: &str = "fixture.queue@1            invoke                 delegate d_0001\n";
const BRIDGE: &str = "fixture.bridge@1           pull, invoke           delegate d_0002\n";

/// J26, J27 and J29: with no delegate registered, the list is what this ob
/// has built in.
#[tokio::test]
async fn j26_j27_and_j29_list_only_the_built_in_kinds() {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(
        list(
            &crate::installed_kinds::builtins(),
            false,
            &mut out,
            &mut err,
            &Warnings::default()
        )
        .await
        .unwrap(),
        Status::Done
    );
    assert_eq!(out, format!("{HEADER}{}", builtin()).as_bytes());
    assert!(err.is_empty());
}

/// Each delegate's row is what its Kind Descriptor advertises, after the
/// built-in kinds, in registration order. The invoke registration is a
/// test-only role this ob's delegate add refuses (choice 74), so the test
/// stands for no session.
#[tokio::test]
async fn the_list_adds_what_each_delegate_advertises_in_registration_order() {
    let mut reg = crate::installed_kinds::builtins();
    add(&mut reg, "fixture.queue@1", "d_0001", 0, None, false);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(
        list(&reg, false, &mut out, &mut err, &Warnings::default())
            .await
            .unwrap(),
        Status::Done
    );
    assert_eq!(out, format!("{HEADER}{}{QUEUE}", builtin()).as_bytes());
    assert!(err.is_empty());
    add(&mut reg, "fixture.bridge@1", "d_0002", 0, Some(0), false);
    let mut out = Vec::new();
    list(&reg, false, &mut out, &mut Vec::new(), &Warnings::default())
        .await
        .unwrap();
    assert_eq!(
        out,
        format!("{HEADER}{}{QUEUE}{BRIDGE}", builtin()).as_bytes()
    );
}

#[tokio::test]
async fn unasked_delegate_is_named_and_unknown_support_has_no_verdict() {
    let mut reg = crate::installed_kinds::builtins();
    add(&mut reg, "example.offline", "d_down", 3, None, true);
    reg.unavailable(
        "d_other".into(),
        kinds::Cause::new("it did not answer", None),
    );
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(
        list(&reg, true, &mut out, &mut err, &Warnings::default())
            .await
            .unwrap(),
        Status::Done
    );
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["kinds"].as_array().unwrap().len(), 9);
    let down = "its openbindings.kind-descriptor.listKinds answer is not what the operation returns: test unavailable";
    assert_eq!(
        v["unasked"],
        json!([
            {"delegate":"d_other","reason":"delegate-unavailable","message":"it did not answer"},
            {"delegate":"d_down","reason":"delegate-unavailable","message":down}
        ])
    );
    // d_other was skipped, with its cause, when the registry was assembled.
    assert_eq!(
        String::from_utf8(err.clone()).unwrap(),
        format!(
            "warning: delegate d_down could not be asked: {down}\nhint: ask the owner of d_down to correct the operation's answer\n"
        )
    );
    out.clear();
    err.clear();
    assert_eq!(
        describe(
            &reg,
            &[],
            "unknown",
            false,
            &mut out,
            &mut err,
            &Warnings::default()
        )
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
    let mut reg = crate::installed_kinds::builtins();
    let k = openbindings_openapi::KIND_31;
    add(&mut reg, k, "d_invoke", 100, None, false);
    add(&mut reg, k, "d_first", 3, Some(0), false);
    assert_eq!(reg.get(k).unwrap().origin(), "built-in");
    assert_eq!(reg.for_invoke(k).unwrap().origin(), "d_invoke");
    add(&mut reg, k, "d_pull", 0, Some(2), false);
    add(&mut reg, k, "d_later", 0, Some(2), false);
    assert_eq!(reg.get(k).unwrap().origin(), "d_pull");
    let mut out = Vec::new();
    describe(
        &reg,
        &[],
        k,
        true,
        &mut out,
        &mut Vec::new(),
        &Warnings::default(),
    )
    .await
    .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["provider"], "d_pull");
    assert_eq!(v["pull"]["executes"], true);
    assert_eq!(v["x-revision"], 23);
    // A member ob adds is ob's alone, whatever the description holds.
    let text = std::str::from_utf8(&out).unwrap();
    for member in ["\n  \"jobs\": []", "\n  \"warnings\": []\n}\n"] {
        assert!(text.contains(member), "{text}");
    }
    assert!(!text.contains("its own"), "{text}");
    assert!(
        std::str::from_utf8(&out)
            .unwrap()
            .contains("1.230000000000000000001e-170")
    );
    add(&mut reg, k, "d_failed", 0, Some(9), true);
    out.clear();
    let mut err = Vec::new();
    assert_eq!(
        describe(&reg, &[], k, true, &mut out, &mut err, &Warnings::default())
            .await
            .unwrap(),
        Status::NoVerdict
    );
    assert!(out.is_empty());
    assert!(String::from_utf8(err).unwrap().contains("d_failed"));
    reg.unavailable(
        "d_failed".into(),
        kinds::Cause::new("it did not answer", None),
    );
    assert_eq!(
        describe(
            &reg,
            &[],
            k,
            true,
            &mut out,
            &mut Vec::new(),
            &Warnings::default()
        )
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
    // Every line indented, so a delegate's line cannot pass for ob's (choice 80).
    let mut reg = crate::installed_kinds::builtins();
    add(&mut reg, "example.bridge@1", "d_91c2", 0, Some(0), false);
    let mut out = Vec::new();
    describe(
        &reg,
        &[],
        "example.bridge@1",
        false,
        &mut out,
        &mut Vec::new(),
        &Warnings::default(),
    )
    .await
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.starts_with(
            "example.bridge@1 (delegate d_91c2)\n  Bridge example.\n\n  It takes any string.\n\n  error: not ob's\n\nSupports   pull, invoke\n"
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

#[test]
fn a_descriptor_can_list_fields_alongside_its_alternatives() {
    let render = |schema: serde_json::Value| {
        let data = JsonValue::parse(schema.to_string()).unwrap();
        let mut out = Vec::new();
        show_schema(&mut out, "Source data", Some(data)).unwrap();
        String::from_utf8(out).unwrap()
    };
    let branches = json!([{"title":"Local","required":["file"],"properties":{"file":{"type":"string"}}},
        {"title":"Remote","required":["url"],"properties":{"url":{"type":"string"}}}]);
    assert_eq!(
        render(json!({"oneOf":branches})),
        "\nSource data (one of)\n  Local    file: string\n  Remote   url: string\n"
    );
    let fields = json!({"region":{"type":"string","description":"Area\nJOB"}});
    let ordinary = render(json!({"properties":fields}));
    assert_eq!(ordinary.lines().count(), 3, "{ordinary}");
    assert!(
        ordinary.contains(r"  region: string   Area\u000aJOB"),
        "{ordinary}"
    );
    let both = render(json!({"properties":fields,"oneOf":branches}));
    assert!(both.starts_with(&ordinary), "{both}");
    assert!(
        both.ends_with("  Local    file: string\n  Remote   url: string\n"),
        "{both}"
    );
    assert_eq!(both.matches("region:").count(), 1);
}
