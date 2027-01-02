// Integration across the live SDK role boundary. These cases use the same
// handlers as the executable but supply a fictional local kind that carries
// invokeBinding's frames, which no kind built into this ob does (choice 74),
// so their invoke registrations are ones this ob's delegate add refuses and
// they stand for no session.
use super::*;
use crate::install_fake::job_contract;
use crate::install_fake::{self, Local};
use openbindings::{ConformantDocument, JsonValue};
use openbindings_invocation::{
    BindingInvokerExt, BindingRequest, CancellationToken, INVOKE_BINDING, InvocationError,
    OutputEvent,
};
use openbindings_kind_description::{
    CHECK_SOURCE, CheckSourceRequest, DescribeKindRequest, KindDescriptorExt, SourceCheckerExt,
};
use openbindings_source_pull::{PULL_SOURCE, PullRequest, SourcePullerExt};
use std::{collections::BTreeSet, rc::Rc};

fn registration(
    id: &str,
    name: &str,
    version: &str,
    kind: &str,
    supports: &[&str],
    jobs: &[&str],
) -> store::Registration {
    store::Registration {
        id: id.into(),
        settings: store::Settings {
            jobs: jobs.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>(),
            ..Default::default()
        },
        document: install_fake::bridge_document(name, version, kind, supports),
    }
}
/// What ob kind <kind> says of one job, from the registrations given: its
/// row in the jobs table, its JSON entry, and the warnings, each line as
/// printed.
async fn choose(
    builtins: crate::kinds::Registry,
    rows: Vec<store::Registration>,
    job: &str,
    kind: &str,
) -> (String, JsonValue, String) {
    let (_, choices, warnings) = resolve::survey_rows(builtins, rows, false, kind)
        .await
        .unwrap_or_else(|p| panic!("{}", p.text()));
    let choice = choices
        .iter()
        .find(|c| c.row()[0] == job)
        .expect("one choice per job");
    let mut report = Vec::new();
    crate::json::write(&mut report, &choice.report()).unwrap();
    (
        resolve::jobs_table(std::slice::from_ref(choice)),
        JsonValue::parse(&report).unwrap(),
        crate::output::lines(&warnings)
            .iter()
            .map(|line| format!("{line}\n"))
            .collect(),
    )
}
/// The job rule picks, for invoke, the only registration whose Kind
/// Descriptor advertises the kind, and prints its table byte for byte.
#[test]
fn the_job_rule_selects_the_advertised_bridge_byte_for_byte() {
    let local = Local::default();
    let count = local.calls.clone();
    let rows = vec![
        registration(
            "d_91c2",
            "MCP Bridge",
            "1.2.0",
            "example.mcp@1",
            &[INVOKE_BINDING],
            &["invoke"],
        ),
        registration(
            "d_4e07",
            "gRPC Bridge",
            "0.4.0",
            "example.grpc@1",
            &[INVOKE_BINDING],
            &["invoke"],
        ),
    ];
    // ob kind example.grpc@1 | tail -3, and its invoke candidates.
    let (_, choices, warnings) = runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(resolve::survey_rows(
            install_fake::registry(local),
            rows,
            false,
            "example.grpc@1",
        ))
        .unwrap_or_else(|p| panic!("{}", p.text()));
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        resolve::jobs_table(&choices),
        include_str!("../fixtures/install/resolve.txt")
    );
    let mut report = Vec::new();
    crate::json::write(&mut report, &choices[1].report()).unwrap();
    let report: serde_json::Value = serde_json::from_slice(&report).unwrap();
    assert_eq!(
        report["candidates"],
        serde_json::json!([
            {"provider":"built-in","preference":0,"supported":false},
            {"provider":"d_91c2","preference":0,"supported":false},
            {"provider":"d_4e07","preference":0,"supported":true}
        ])
    );
    // Each is asked what it lists, and the one that lists the kind to
    // describe it, which decides.
    assert_eq!(count.get(), 3);
}
fn target() -> ConformantDocument {
    openbindings::validate_document(br#"{"openbindings":"0.2.0","operations":{"echo":{}},"sources":{"remote":{"kind":"test.remote@1"}},"bindings":{"echo.remote":{"operation":"echo","source":"remote"}}}"#).unwrap().conformant().unwrap()
}

#[test]
fn a_delegated_call_preserves_values_even_when_the_carrier_declares_different_schemas() {
    // Direct bootstrap exercises routing here. Registration compatibility and
    // frame decoding are separate checks with their own negative tests.
    let bridge = install_fake::bridge_document("Bridge", "1", "test.remote@1", &[INVOKE_BINDING]);
    let mut doc = serde_json::to_value(bridge.document().value()).unwrap();
    doc["operations"][INVOKE_BINDING]["input"] = false.into();
    doc["operations"][INVOKE_BINDING]["output"] = false.into();
    let carrier = openbindings::validate_document(doc.to_string().as_bytes())
        .unwrap()
        .conformant()
        .unwrap();
    let remote = bridge::Delegate::new(
        "d_test".into(),
        carrier,
        Rc::new(install_fake::registry(Local::default())),
    );
    runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            let request = BindingRequest::new(target(), "echo.remote");
            let (mut input, mut output) = remote
                .invoke(request, CancellationToken::new())
                .unwrap()
                .split();
            let send = async move {
                for value in ["null", "[1]", "[2]"] {
                    input.send(JsonValue::parse(value).unwrap()).await.unwrap();
                }
                input.close();
            };
            let receive = async move {
                let mut seen = Vec::new();
                while let Some(event) = output.next().await {
                    match event {
                        OutputEvent::Output(value) => seen.push(value.text().into_owned()),
                        OutputEvent::InputClosed => (),
                        OutputEvent::Complete => return seen,
                        other => panic!("{other:?}"),
                    }
                }
                panic!("missing terminal")
            };
            let (_, seen) = tokio::join!(send, receive);
            assert_eq!(seen, ["null", "[1]", "[2]"]);
        });
}

#[test]
fn delegate_roles_round_trip_exact_values_and_isolate_context() {
    let local = Local::default();
    let count = local.calls.clone();
    let prefix = local.pull_prefix.clone();
    let remote = bridge::Delegate::new(
        "d_7f3a".into(),
        install_fake::bridge_document(
            "Bridge",
            "1",
            "test.remote@1",
            &[CHECK_SOURCE, PULL_SOURCE, INVOKE_BINDING],
        ),
        Rc::new(install_fake::registry(local)),
    );
    let ctx = openbindings_context::Context::try_from(
        JsonValue::parse(r#"{"private":"stay local"}"#).unwrap(),
    )
    .unwrap();
    runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            let cancel = CancellationToken::new();
            assert_eq!(remote.list_kinds(cancel.clone()).await.unwrap().len(), 1);
            let description = remote
                .describe_kind(
                    DescribeKindRequest::new("test.remote@1").unwrap(),
                    cancel.clone(),
                )
                .await
                .unwrap();
            assert_eq!(description.supports().len(), 3);
            let checked = remote
                .check_source(
                    CheckSourceRequest::new(
                        "test.remote@1",
                        Some(JsonValue::parse("null").unwrap()),
                        Some(ctx.clone()),
                    )
                    .unwrap(),
                    cancel.clone(),
                )
                .await
                .unwrap();
            assert_eq!(
                checked.into_checked().unwrap().data().unwrap().text(),
                "null"
            );
            let doc = target();
            let (result, _) = remote
                .pull_source(
                    PullRequest::new(doc.clone(), "remote")
                        .with_key_prefix("billing_")
                        .unwrap()
                        .with_context(ctx.clone()),
                    cancel.clone(),
                )
                .await
                .unwrap()
                .into_pulled()
                .unwrap();
            assert!(result.report().exhaustive());
            assert_eq!(prefix.borrow().as_deref(), Some("billing_"));
            let request = BindingRequest::new(doc, "echo.remote").with_context(ctx);
            assert!(
                remote
                    .preflight(request.clone(), cancel.clone())
                    .unwrap()
                    .await
                    .unwrap()
                    .is_none()
            );
            let (mut input, mut output) = remote.invoke(request, cancel).unwrap().split();
            let encode = async move {
                for value in ["1.23000e-123", "900719925474099312345", "null"] {
                    input.send(JsonValue::parse(value).unwrap()).await.unwrap();
                }
                input.close();
            };
            let decode = async move {
                let mut values = Vec::new();
                while let Some(event) = output.next().await {
                    match event {
                        OutputEvent::Output(value) => values.push(value.text().into_owned()),
                        OutputEvent::Complete => return values,
                        OutputEvent::InputClosed => (),
                        other => panic!("{other:?}"),
                    }
                }
                panic!("missing terminal")
            };
            let (_, values) = tokio::join!(encode, decode);
            assert_eq!(values, ["1.23000e-123", "900719925474099312345", "null"]);
            assert_eq!(count.get(), 6);
        });
}

#[test]
fn descriptor_and_job_roles_are_selected_independently() {
    let builtins = install_fake::registry(Local::default());
    let mut inv = registration(
        "d_0001",
        "Invoker",
        "1",
        install_fake::KIND,
        &[INVOKE_BINDING],
        &["invoke"],
    );
    inv.settings.preferences.insert("invoke".into(), "1".into());
    let mut pull = registration(
        "d_0002",
        "Puller",
        "1",
        install_fake::KIND,
        &[PULL_SOURCE],
        &["pull"],
    );
    pull.settings.preferences.insert("pull".into(), "2".into());
    let mut unreachable = pull.clone();
    unreachable.id = "d_0003".into();
    unreachable.document = openbindings::validate_document(job_contract::pull().as_bytes())
        .unwrap()
        .conformant()
        .unwrap();
    unreachable
        .settings
        .preferences
        .insert("pull".into(), "1e888".into());
    runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            let rows = vec![inv, pull, unreachable];
            let (registry, warnings) = resolve::assemble(
                builtins.clone(),
                rows.clone(),
                resolve::Need::Descriptor,
                None,
            )
            .await
            .unwrap_or_else(|p| panic!("{}", p.text()));
            assert_eq!(registry.iter().count(), 3);
            assert_eq!(registry.unasked(), ["d_0003"]);
            assert_eq!(warnings.len(), 1);
            let winner = registry.get(install_fake::KIND).unwrap();
            assert_eq!(winner.origin(), "d_0002");
            assert_eq!(winner.origin(), "d_0002");
            assert_eq!(
                registry.for_invoke(install_fake::KIND).unwrap().origin(),
                "d_0001"
            );
            assert!(
                winner.puller().is_some()
                    && registry
                        .for_invoke(install_fake::KIND)
                        .unwrap()
                        .invoker()
                        .is_some()
            );
            // Both returned roles route to the same winners as resolve. The
            // descriptor (and hence check/source data) is from the pull winner.
            let d = winner
                .descriptor()
                .describe_kind(
                    DescribeKindRequest::new(install_fake::KIND).unwrap(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(
                d.supports().filter_map(|s| s.as_str()).collect::<Vec<_>>(),
                [PULL_SOURCE]
            );
            for (job, id) in [("invoke", "d_0001"), ("pull", "d_0002")] {
                let (_, report, warnings) =
                    choose(builtins.clone(), rows.clone(), job, install_fake::KIND).await;
                let member = |at: &str| {
                    report
                        .at(at)
                        .and_then(|v| v.as_str().map(std::borrow::Cow::into_owned))
                };
                assert_eq!(member("/provider").as_deref(), Some(id));
                assert_eq!(member("/reason").as_deref(), Some("higher-preference"));
                // The unreachable puller ranks first: it might have been chosen.
                assert!(warnings.contains("might have ranked above"));
                if job == "pull" {
                    assert_eq!(
                        report.at("/candidates/0/answered").unwrap().as_bool(),
                        Some(false)
                    );
                }
            }
        });
}

/// Asking no delegate whose answer cannot decide leaves the choice as the
/// job's rule makes it (ob provider --help), whatever the registrations'
/// order, jobs, preferences and answers (R14 I3).
#[test]
fn what_is_not_asked_never_changes_the_choice() {
    const REMOTE: &str = "example.grpc@1";
    let supports: [(&str, Option<&[&str]>); 6] = [
        ("silent", None),
        ("another kind", Some(&[PULL_SOURCE, INVOKE_BINDING])),
        ("check", Some(&[CHECK_SOURCE])),
        ("pull", Some(&[PULL_SOURCE])),
        ("invoke", Some(&[INVOKE_BINDING])),
        ("both", Some(&[PULL_SOURCE, INVOKE_BINDING])),
    ];
    let jobs: [&[&str]; 3] = [&["pull"], &["invoke"], &["pull", "invoke"]];
    let preferences = ["-1", "0", "-0.0", "1", "1.0"];
    // Each delegate, by kind, what it answers and its jobs.
    let delegate = |id: &str, kind: &str, answer: usize, jobs: &[&str]| {
        let (name, supports) = supports[answer];
        let listed = if name == "another kind" {
            "test.other@1"
        } else {
            kind
        };
        let mut row = registration(id, name, "1", listed, supports.unwrap_or_default(), jobs);
        if supports.is_none() {
            row.document = openbindings::validate_document(job_contract::pull().as_bytes())
                .unwrap()
                .conformant()
                .unwrap();
        }
        row
    };
    // A fixed sequence, so a failure is the same failure again.
    let mut state = 1u64;
    let mut pick = |count: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        usize::try_from(state >> 33).unwrap() % count
    };
    let runtime = runtime().unwrap_or_else(|_| panic!("runtime"));
    for case in 0..60 {
        let kind = [install_fake::KIND, REMOTE][pick(2)];
        let mut rows = Vec::new();
        let mut answers = Vec::new();
        for id in ["d_0001", "d_0002", "d_0003"] {
            let answer = pick(supports.len());
            let mut row = delegate(id, kind, answer, jobs[pick(jobs.len())]);
            for job in ["pull", "invoke"] {
                let preference = preferences[pick(preferences.len())];
                row.settings
                    .preferences
                    .insert(job.into(), preference.into());
            }
            rows.push(row);
            answers.push(answer);
        }
        // The rule, over every answer.
        let chosen = |job: &str, operation: &str| {
            let mut best: Option<(f64, &str)> =
                (kind == install_fake::KIND).then_some((0.0, "built-in"));
            for (row, answer) in rows.iter().zip(&answers) {
                let (name, supports) = supports[*answer];
                let eligible = name != "another kind"
                    && row.settings.jobs.contains(job)
                    && supports.is_some_and(|s| s.contains(&operation));
                let rank: f64 = row.settings.preferences[job].parse().unwrap();
                if eligible && best.is_none_or(|(highest, _)| rank > highest) {
                    best = Some((rank, &row.id));
                }
            }
            best.map(|(_, id)| id)
        };
        let pull = chosen("pull", PULL_SOURCE);
        let invoke = chosen("invoke", INVOKE_BINDING);
        // Where neither job is done, the first that lists the kind describes it.
        let described = pull.or(invoke).or_else(|| {
            let lists =
                |answer: usize| ["check", "pull", "invoke", "both"].contains(&supports[answer].0);
            (rows.iter().zip(&answers))
                .find(|(_, answer)| lists(**answer))
                .map(|(row, _)| row.id.as_str())
        });
        let shape: Vec<_> = (rows.iter().zip(&answers))
            .map(|(row, answer)| {
                (
                    &row.settings.jobs,
                    &row.settings.preferences,
                    supports[*answer].0,
                )
            })
            .collect();
        let kinds = [kind.to_owned(), "test.absent@1".to_owned()];
        for need in [
            resolve::Need::Descriptor,
            resolve::Need::Job("pull"),
            resolve::Need::Job("invoke"),
        ] {
            for kinds in [&kinds[..1], &kinds[..]] {
                // Only the registrations for a job are read for it.
                let mut rows = rows.clone();
                if let resolve::Need::Job(job) = need {
                    rows.retain(|row| row.settings.jobs.contains(job));
                }
                let builtins = install_fake::registry(Local::default());
                let (registry, _) = runtime
                    .block_on(resolve::assemble(builtins, rows, need, Some(kinds)))
                    .unwrap_or_else(|p| panic!("{}", p.text()));
                let origin = |p: Option<&crate::kinds::Provider>| p.map(|p| p.origin().to_owned());
                let (found, expected) = match need {
                    resolve::Need::Job("pull") => {
                        (registry.get(kind).filter(|p| p.puller().is_some()), pull)
                    }
                    resolve::Need::Job(_) => (registry.for_invoke(kind), invoke),
                    _ => (registry.get(kind), described),
                };
                assert_eq!(
                    origin(found).as_deref(),
                    expected,
                    "case {case}: {kind} {shape:?}"
                );
            }
        }
    }
}

/// A delegate that answers while another could not be asked is the only one
/// that answered, and a job nothing that answered supports says so, for the
/// jobs the unasked delegate is registered for (choice 75).
#[test]
fn a_winning_delegate_beside_one_that_could_not_be_asked_is_the_only_one_that_answered() {
    let grpc = registration(
        "d_4e07",
        "gRPC Bridge",
        "0.4.0",
        "example.grpc@1",
        &[INVOKE_BINDING],
        &["invoke"],
    );
    let mut silent = grpc.clone();
    silent.id = "d_0001".into();
    silent.document = openbindings::validate_document(job_contract::invoke().as_bytes())
        .unwrap()
        .conformant()
        .unwrap();
    for (jobs, pull, invoke) in [
        (
            &["invoke"][..],
            "nothing supports the kind",
            "the only one that answered for the kind",
        ),
        (
            &["pull"],
            "nothing that could be asked supports the kind",
            "the only one that supports the kind",
        ),
    ] {
        silent.settings.jobs = jobs.iter().map(|job| job.to_string()).collect();
        let rows = vec![silent.clone(), grpc.clone()];
        for (job, provider, why) in [
            ("pull", "none", pull),
            ("invoke", "d_4e07 (gRPC Bridge)", invoke),
        ] {
            let (table, report, _) =
                runtime()
                    .unwrap_or_else(|_| panic!("runtime"))
                    .block_on(choose(
                        install_fake::registry(Local::default()),
                        rows.clone(),
                        job,
                        "example.grpc@1",
                    ));
            assert!(
                table.ends_with(&format!("\n{job}   {provider:<8}   {why}\n")),
                "{table}"
            );
            let reason = report
                .at("/reason")
                .and_then(|r| r.as_str().map(std::borrow::Cow::into_owned));
            assert_eq!(
                reason.as_deref(),
                (job == "invoke").then_some("only-supporter")
            );
        }
    }
}

#[test]
fn builtins_then_earlier_registration_win_numeric_ties() {
    let builtins = install_fake::registry(Local::default());
    for (kind, expected, reason) in [
        (install_fake::KIND, "built-in", "built-in-at-tie"),
        ("example.grpc@1", "d_91c2", "earlier-registration"),
    ] {
        let mut first = registration("d_91c2", "First", "1", kind, &[INVOKE_BINDING], &["invoke"]);
        first
            .settings
            .preferences
            .insert("invoke".into(), "-0.0".into());
        let second = registration(
            "d_4e07",
            "Second",
            "1",
            kind,
            &[INVOKE_BINDING],
            &["invoke"],
        );
        let (_, report, _) = runtime()
            .unwrap_or_else(|_| panic!("runtime"))
            .block_on(choose(
                builtins.clone(),
                vec![first, second],
                "invoke",
                kind,
            ));
        assert_eq!(
            report.at("/provider").unwrap().as_str().as_deref(),
            Some(expected)
        );
        assert_eq!(
            report.at("/reason").unwrap().as_str().as_deref(),
            Some(reason)
        );
    }
}

#[test]
fn framed_bridge_requires_a_terminal_and_preserves_earlier_output() {
    use openbindings_invocation::{Invocation, InvocationError, InvocationLimits};
    runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            for (frames, expected) in [
                (vec![], "ERR_TRANSPORT_CLOSED"),
                (
                    vec![r#"{"kind":"output","value":1,"extra":true}"#],
                    "ERR_FRAME_PROTOCOL",
                ),
                (
                    vec![r#"{"kind":"complete","kind":"complete"}"#],
                    "ERR_FRAME_PROTOCOL",
                ),
                (
                    vec![
                        r#"{"kind":"output","value":1}"#,
                        r#"{"kind":"error","error":{"code":"ERR_REFUSED"}}"#,
                    ],
                    "ERR_REFUSED",
                ),
            ] {
                let expect_value = frames.first() == Some(&r#"{"kind":"output","value":1}"#);
                let call = Invocation::new(
                    InvocationLimits::default(),
                    CancellationToken::new(),
                    |caller, control| async move {
                        let wire = Invocation::new(
                            InvocationLimits::default(),
                            control,
                            |mut io, _| async move {
                                let _open = io.next().await.unwrap();
                                for frame in frames {
                                    io.send(JsonValue::parse(frame).unwrap()).await?;
                                }
                                Ok(())
                            },
                        )
                        .unwrap();
                        super::frames::relay(JsonValue::parse("{}").unwrap(), caller, wire)
                            .await
                            .map_err(InvocationError::from)
                    },
                )
                .unwrap();
                let (_input, mut output) = call.split(); // keep input open while the service terminates
                let mut got = Vec::new();
                let error = loop {
                    match output.next().await.unwrap() {
                        OutputEvent::Error(e) => break e,
                        OutputEvent::Output(v) => got.push(v.text().into_owned()),
                        OutputEvent::InputClosed => (),
                        other => panic!("{other:?}"),
                    }
                };
                if expected == "ERR_FRAME_PROTOCOL" {
                    assert_eq!(error.code(), InvocationError::frame_protocol().code());
                } else {
                    assert_eq!(error.code(), expected);
                }
                assert_eq!(got.len(), usize::from(expect_value));
                assert!(output.next().await.is_none());
            }
        });
}

/// What a caller reads from a delegate's frames. The first terminal frame is
/// the result, whatever arrives after it. Without one the outcome is unknown,
/// which ERR_TRANSPORT_CLOSED reports however the carrying call ended.
#[test]
fn a_delegates_frames_end_in_their_first_terminal_or_an_unknown_outcome() {
    use openbindings_invocation::{Invocation, InvocationLimits};
    #[derive(Clone, Copy)]
    enum End {
        Orderly,
        Lost,
        Refused,
        Never,
    }
    const OUTPUT: &str = r#"{"kind":"output","value":1}"#;
    const COMPLETE: &str = r#"{"kind":"complete"}"#;
    const FAILED: &str =
        r#"{"kind":"error","error":{"code":"example.exchange.failed","data":null}}"#;
    const CLOSED: &str = r#"{"kind":"input_closed"}"#;
    // What the caller sees last: complete, or an error and what it says.
    const FAILURE: Option<&str> = Some(r#"{"code":"example.exchange.failed","data":null}"#);
    const UNKNOWN: Option<&str> = Some(r#"{"code":"ERR_TRANSPORT_CLOSED"}"#);
    // Name, frames, how the carrying call ends, outputs, last thing seen.
    type Case = (
        &'static str,
        &'static [&'static str],
        End,
        usize,
        Option<&'static str>,
    );
    #[rustfmt::skip]
    let cases: [Case; 12] = [
        ("outputs, then complete", &[OUTPUT, COMPLETE], End::Orderly, 1, None),
        ("outputs, then an error with its null data", &[OUTPUT, FAILED], End::Orderly, 1, FAILURE),
        ("input_closed is not an outcome", &[CLOSED, OUTPUT, COMPLETE], End::Orderly, 1, None),
        ("an output after the terminal frame", &[OUTPUT, COMPLETE, OUTPUT], End::Orderly, 1, None),
        ("a second terminal frame", &[COMPLETE, FAILED], End::Orderly, 0, None),
        ("a connection lost after the terminal frame", &[OUTPUT, COMPLETE], End::Lost, 1, None),
        ("an output and then a lost connection", &[OUTPUT], End::Lost, 1, UNKNOWN),
        ("an output and then an orderly end", &[OUTPUT], End::Orderly, 1, UNKNOWN),
        ("no frame and then a lost connection", &[], End::Lost, 0, UNKNOWN),
        ("a refusal before any frame", &[], End::Refused, 0, Some(r#"{"code":"ERR_REFUSED"}"#)),
        ("a refusal after an output", &[OUTPUT], End::Refused, 1, UNKNOWN),
        ("a provider that goes on after its error", &[FAILED, COMPLETE], End::Never, 0, FAILURE),
    ];
    let runtime = runtime().unwrap_or_else(|_| panic!("runtime"));
    for (name, frames, end, outputs, expected) in cases {
        let read = async {
            let call = Invocation::new(
                InvocationLimits::default(),
                CancellationToken::new(),
                |caller, control| async move {
                    let wire = Invocation::new(
                        InvocationLimits::default(),
                        control,
                        |mut io, _| async move {
                            let _open = io.next().await.unwrap();
                            for frame in frames {
                                io.send(JsonValue::parse(frame).unwrap()).await?;
                            }
                            match end {
                                End::Orderly => Ok(()),
                                End::Lost => {
                                    Err(InvocationError::new("test.connection", None).unwrap())
                                }
                                End::Refused => Err(InvocationError::refused()),
                                End::Never => std::future::pending().await,
                            }
                        },
                    )
                    .unwrap();
                    frames::relay(JsonValue::parse("{}").unwrap(), caller, wire)
                        .await
                        .map_err(InvocationError::from)
                },
            )
            .unwrap();
            let (_input, mut output) = call.split();
            let mut got = 0;
            loop {
                match output.next().await.expect(name) {
                    OutputEvent::Output(value) => {
                        assert_eq!(value.text(), "1", "{name}");
                        got += 1;
                    }
                    OutputEvent::InputClosed => (),
                    OutputEvent::Complete => break (got, None),
                    OutputEvent::Error(error) => {
                        break (got, Some(error.to_json().unwrap().text().into_owned()));
                    }
                    other => panic!("{name}: {other:?}"),
                }
            }
        };
        let (got, result) = runtime
            .block_on(async { tokio::time::timeout(std::time::Duration::from_secs(3), read).await })
            .unwrap_or_else(|_| panic!("{name}: no result"));
        assert_eq!(got, outputs, "{name}");
        assert_eq!(result.as_deref(), expected, "{name}");
    }
}

/// A frame that is not what invokeBinding returns ends the exchange with
/// ERR_FRAME_PROTOCOL, as the Binding Invoker names a malformed frame, and
/// is named by where it fails the output frame schema ob holds (choice 73).
#[test]
fn a_malformed_frame_is_named_by_where_it_fails_the_frame_schema() {
    use openbindings_invocation::{Invocation, InvocationError, InvocationLimits};
    let failure = runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            let (named, told) = tokio::sync::oneshot::channel();
            let call = Invocation::new(
                InvocationLimits::default(),
                CancellationToken::new(),
                |caller, control| async move {
                    let wire = Invocation::new(
                        InvocationLimits::default(),
                        control,
                        |mut io, _| async move {
                            let _open = io.next().await.unwrap();
                            io.send(JsonValue::parse(r#"{"kind":"output"}"#).unwrap())
                                .await
                        },
                    )
                    .unwrap();
                    let result =
                        super::frames::relay(JsonValue::parse("{}").unwrap(), caller, wire).await;
                    let (error, why) = match result {
                        Err(super::frames::Failure::Carrying(bridge::Fault::Answer(unfit))) => {
                            let why = format!("{unfit}\n  {}", unfit.details().join("\n  "));
                            (InvocationError::frame_protocol(), why)
                        }
                        _ => panic!("expected a malformed frame"),
                    };
                    named.send(why).unwrap();
                    Err(error)
                },
            )
            .unwrap();
            let (_input, mut output) = call.split();
            while let Some(event) = output.next().await {
                if let OutputEvent::Error(e) = event {
                    assert_eq!(e.code(), "ERR_FRAME_PROTOCOL");
                }
            }
            told.await.unwrap()
        });
    assert_eq!(
        failure,
        "its openbindings.binding-invoker.invokeBinding answer fails the operation's output schema\n  at /: required: \"value\" is missing; in oneOf/0 at /, the closest of 4 failing alternatives"
    );
}

#[test]
fn one_prompted_answer_stays_with_the_named_delegate_source_and_attempt() {
    use openbindings_context::{Context, ContextChallenge};
    use openbindings_invocation::InvocationError;
    use openbindings_kind_description::CheckResult;
    use openbindings_source_pull::PullOutcome;
    let local = Local::default();
    let used = local.prompted.clone();
    let remote = bridge::Delegate::new(
        "d_gated".into(),
        install_fake::bridge_document(
            "Gated",
            "1",
            "test.gated@1",
            &[CHECK_SOURCE, PULL_SOURCE, INVOKE_BINDING],
        ),
        Rc::new(install_fake::registry(local)),
    );
    let stored =
        Context::try_from(JsonValue::parse(r#"{"stored":"must stay local"}"#).unwrap()).unwrap();
    let ask = |id: &str, source: &str, challenge: &ContextChallenge| {
        assert_eq!((id, source), ("d_gated", "remote"));
        assert!(
            challenge
                .message()
                .as_str()
                .unwrap()
                .contains("test bridge")
        );
        Some(
            Context::try_from(JsonValue::parse(r#"{"answer":"for this bridge only"}"#).unwrap())
                .unwrap(),
        )
    };
    async fn invoke(
        adapter: &bridge::Delegate,
        r: BindingRequest,
    ) -> std::result::Result<(), InvocationError> {
        let (mut input, mut output) = adapter.invoke(r, CancellationToken::new()).unwrap().split();
        input.close();
        while let Some(event) = output.next().await {
            match event {
                OutputEvent::Complete => return Ok(()),
                OutputEvent::Error(e) => return Err(e),
                _ => (),
            }
        }
        panic!("missing terminal")
    }
    runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            let doc = target();
            let check =
                CheckSourceRequest::new("test.gated@1", None, Some(stored.clone())).unwrap();
            let Ok(CheckResult::Challenge(challenge)) = remote
                .check_source(check.clone(), CancellationToken::new())
                .await
            else {
                panic!("expected a check challenge");
            };
            let challenge = challenge.challenge();
            let answer = ask("d_gated", "remote", challenge).unwrap();
            let grant =
                crate::install::answer::Answer::check("d_gated", &check, Some(&answer)).unwrap();
            crate::install::answer::run(grant, async {
                remote
                    .check_source(check.clone(), CancellationToken::new())
                    .await
                    .unwrap();
                assert!(matches!(
                    remote
                        .check_source(check.clone(), CancellationToken::new())
                        .await,
                    Ok(CheckResult::Challenge(_))
                ));
            })
            .await;
            remote
                .prompted_check(
                    "remote",
                    check.clone(),
                    challenge,
                    CancellationToken::new(),
                    ask,
                )
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(
                remote.check_source(check, CancellationToken::new()).await,
                Ok(CheckResult::Challenge(_))
            ));
            let pull = PullRequest::new(doc.clone(), "remote").with_context(stored.clone());
            let Ok(PullOutcome::Challenge(challenge)) = remote
                .pull_source(pull.clone(), CancellationToken::new())
                .await
            else {
                panic!("expected a pull challenge");
            };
            let attempt = remote
                .prompted_pull(&pull, challenge.challenge(), ask)
                .unwrap()
                .unwrap();
            attempt
                .pull_source(pull, CancellationToken::new())
                .await
                .unwrap();
            let binding = BindingRequest::new(doc, "echo.remote").with_context(stored);
            let prediction = remote
                .preflight(binding.clone(), CancellationToken::new())
                .unwrap()
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                prediction.message().as_str().as_deref(),
                Some("The test bridge needs an answer.")
            );
            assert_eq!(used.get(), 3);
            let challenge = invoke(&remote, binding.clone())
                .await
                .unwrap_err()
                .context_required()
                .unwrap();
            assert!(
                remote
                    .prompted_binding(&binding, &challenge, |_, _, _| None)
                    .unwrap()
                    .is_none()
            );
            let attempt = remote
                .prompted_binding(&binding, &challenge, ask)
                .unwrap()
                .unwrap();
            // A different original interface, even with the same binding key,
            // receives no answer. It also cannot consume the intended attempt's answer.
            let mut other: serde_json::Value =
                serde_json::from_slice(&target().as_bytes()).unwrap();
            other["name"] = "Other".into();
            let other = openbindings::validate_document(other.to_string().as_bytes())
                .unwrap()
                .conformant()
                .unwrap();
            assert!(
                invoke(&attempt, BindingRequest::new(other, "echo.remote"))
                    .await
                    .unwrap_err()
                    .context_required()
                    .is_some()
            );
            invoke(&attempt, binding.clone()).await.unwrap();
            assert!(
                invoke(&attempt.clone(), binding)
                    .await
                    .unwrap_err()
                    .context_required()
                    .is_some()
            );
            assert_eq!(used.get(), 4);
        });
}

#[test]
fn one_long_table_cell_does_not_expand_other_rows() {
    let long = "x".repeat(10000);
    let rows = vec![
        vec![long.clone(), "end".into()],
        vec!["y".into(), "z".into()],
    ];
    let output = table(&rows, &[3]);
    let mut lines = output.lines();
    assert_eq!(lines.next(), Some(format!("{long}   end").as_str()));
    assert!(lines.next().unwrap().len() < 90);
}

#[test]
fn an_oversize_aggregate_is_an_operational_failure() {
    let mut budget = SnapshotBudget(12);
    budget.charge(10).unwrap_or_else(|p| panic!("{}", p.text()));
    let failure = budget.charge(3).err().unwrap();
    assert_eq!(failure.status.code(), 2);
    assert!(failure.text().contains("aggregate memory limit"));
    budget.charge(2).unwrap_or_else(|p| panic!("{}", p.text()));
}

#[test]
fn a_failed_chosen_invocation_does_not_dispatch_to_the_runner_up() {
    let local = Local::default();
    let dispatched = local.calls.clone();
    let builtins = install_fake::registry(local);
    let mut first = registration(
        "d_0001",
        "Preferred",
        "1",
        "test.remote@1",
        &[INVOKE_BINDING],
        &["invoke"],
    );
    let second = registration(
        "d_0002",
        "Other",
        "1",
        "test.remote@1",
        &[INVOKE_BINDING],
        &["invoke"],
    );
    first
        .settings
        .preferences
        .insert("invoke".into(), "2".into());
    let mut document: serde_json::Value =
        serde_json::from_slice(&first.document.as_bytes()).unwrap();
    document["bindings"][INVOKE_BINDING]["data"] = "fail".into();
    first.document = openbindings::validate_document(document.to_string().as_bytes())
        .unwrap()
        .conformant()
        .unwrap();
    runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            let (registry, warnings) = resolve::assemble(
                builtins,
                vec![first, second],
                resolve::Need::Descriptor,
                None,
            )
            .await
            .unwrap_or_else(|p| panic!("{}", p.text()));
            assert!(warnings.is_empty());
            let selected = registry.for_invoke("test.remote@1").unwrap();
            assert_eq!(selected.origin(), "d_0001");
            assert_eq!(dispatched.get(), 2, "one descriptor query per registration");
            let invoker = selected.invoker().unwrap();
            let (mut input, mut output) = invoker
                .invoke(
                    BindingRequest::new(target(), "echo.remote"),
                    CancellationToken::new(),
                )
                .unwrap()
                .split();
            input.close();
            let failure = loop {
                match output.next().await.unwrap() {
                    OutputEvent::InputClosed => (),
                    OutputEvent::Error(error) => break error,
                    other => panic!("{other:?}"),
                }
            };
            assert_eq!(failure.code(), "ERR_TRANSPORT_CLOSED");
            let carrier = selected.carrier(&failure).expect("a failure carrying it");
            assert_eq!(
                carrier.why,
                Some(format!(
                    "its {INVOKE_BINDING} call failed (ERR_EXECUTION_FAILED)"
                )),
                "what the carrying binding reported"
            );
            assert_eq!(dispatched.get(), 3, "one invocation, even after an error");
        });
}

/// A kind that asks for credentials or refuses before it carries anything
/// ends no exchange. ob gives that reason, not an unknown outcome.
#[test]
fn a_delegate_call_that_never_began_keeps_the_carrying_kinds_reason() {
    for (data, code, unasked) in [
        ("context", "CONTEXT_REQUIRED", true),
        ("refused", "ERR_REFUSED", false),
    ] {
        let mut row = registration(
            "d_0001",
            "Echo",
            "1",
            "test.remote@1",
            &[INVOKE_BINDING],
            &["invoke"],
        );
        row.document = install_fake::bridge_carrying(data);
        runtime()
            .unwrap_or_else(|_| panic!("runtime"))
            .block_on(async {
                let (registry, _) = resolve::assemble(
                    install_fake::registry(Local::default()),
                    vec![row],
                    resolve::Need::Descriptor,
                    None,
                )
                .await
                .unwrap_or_else(|p| panic!("{}", p.text()));
                let selected = registry.for_invoke("test.remote@1").unwrap();
                let (mut input, mut output) = selected
                    .invoker()
                    .unwrap()
                    .invoke(
                        BindingRequest::new(target(), "echo.remote"),
                        CancellationToken::new(),
                    )
                    .unwrap()
                    .split();
                input.close();
                let failure = loop {
                    match output.next().await.unwrap() {
                        OutputEvent::InputClosed => (),
                        OutputEvent::Error(error) => break error,
                        other => panic!("{data}: {other:?}"),
                    }
                };
                assert_eq!(failure.code(), code);
                let carrier = selected.carrier(&failure).expect(data);
                assert_eq!(carrier.why, None, "{data}");
                assert_eq!(
                    carrier
                        .unasked
                        .is_some_and(|said| said.starts_with("provider d_0001 could not be asked")),
                    unasked,
                    "{data}"
                );
            });
    }
}

#[test]
fn wire_input_closed_reaches_the_caller_before_the_terminal() {
    use openbindings_invocation::{Invocation, InvocationLimits, WriteError};
    runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            let test = async {
                let (seen, acknowledged) = tokio::sync::oneshot::channel();
                let attempt = Invocation::new(
                    InvocationLimits::default(),
                    CancellationToken::new(),
                    |caller, control| async move {
                        let wire = Invocation::new(
                            InvocationLimits::default(),
                            control,
                            |mut io, _| async move {
                                assert_eq!(
                                    io.next()
                                        .await
                                        .unwrap()
                                        .get("kind")
                                        .unwrap()
                                        .as_str()
                                        .as_deref(),
                                    Some("open")
                                );
                                io.send(JsonValue::parse(r#"{"kind":"input_closed"}"#).unwrap())
                                    .await?;
                                assert!(io.next().await.is_none());
                                acknowledged.await.unwrap();
                                io.send(
                                    JsonValue::parse(r#"{"kind":"output","value":123}"#).unwrap(),
                                )
                                .await?;
                                io.send(JsonValue::parse(r#"{"kind":"complete"}"#).unwrap())
                                    .await
                            },
                        )
                        .unwrap();
                        frames::relay(JsonValue::parse("{}").unwrap(), caller, wire)
                            .await
                            .map_err(InvocationError::from)
                    },
                )
                .unwrap();
                let (mut input, mut output) = attempt.split();
                assert!(matches!(
                    output.next().await,
                    Some(OutputEvent::InputClosed)
                ));
                assert_eq!(
                    input.send(JsonValue::parse("null").unwrap()).await,
                    Err(WriteError::Closed)
                );
                seen.send(()).unwrap();
                assert!(
                    matches!(output.next().await, Some(OutputEvent::Output(v)) if v.text()=="123")
                );
                assert!(matches!(output.next().await, Some(OutputEvent::Complete)));
                assert!(output.next().await.is_none());
            };
            tokio::time::timeout(std::time::Duration::from_secs(3), test)
                .await
                .expect("half-close stalled");
        });
}

#[test]
fn cancelling_an_open_delegate_stream_preserves_delivered_output() {
    use openbindings_invocation::Invocation;
    let remote = bridge::Delegate::new(
        "d_0001".into(),
        install_fake::bridge_document("Echo", "1", "test.remote@1", &[INVOKE_BINDING]),
        Rc::new(install_fake::registry(Local::default())),
    );
    runtime().unwrap_or_else(|_| panic!("runtime")).block_on(async {
        let control = CancellationToken::new();
        let request = BindingRequest::new(target(), "echo.remote");
        let attempt: Invocation<_> = remote.invoke(request, control.clone()).unwrap();
        let (mut input, mut output) = attempt.split();
        input.send(JsonValue::parse("123").unwrap()).await.unwrap();
        assert!(matches!(output.next().await, Some(OutputEvent::Output(value)) if value.text() == "123"));
        control.cancel();
        loop {
            match output.next().await {
                Some(OutputEvent::InputClosed) => (),
                Some(OutputEvent::Error(error)) => {
                    assert_eq!(error.code(), "ERR_CANCELLED");
                    break;
                }
                event => panic!("unexpected {event:?}"),
            }
        }
        assert!(output.next().await.is_none());
    });
}

#[test]
fn a_registered_provider_cannot_become_another_delegates_bootstrap_transport() {
    use crate::kinds::{Provider, Registry};
    let local = Local::default();
    let calls = local.calls.clone();
    let mut registry = Registry::default();
    let role = Rc::new(local);
    registry.register(
        Provider::new(install_fake::KIND, "d_other", role.clone()).with_invoker(role, 99),
    );
    let delegate = bridge::Delegate::new(
        "d_0001".into(),
        install_fake::bridge_document("Echo", "1", "test.remote@1", &[INVOKE_BINDING]),
        Rc::new(registry),
    );
    assert!(
        runtime()
            .unwrap_or_else(|_| panic!("runtime"))
            .block_on(delegate.list_kinds(CancellationToken::new()))
            .is_err()
    );
    assert_eq!(calls.get(), 0);
}

#[test]
fn the_opening_frame_is_submitted_even_when_the_peer_finishes_immediately() {
    use openbindings_invocation::{Invocation, InvocationLimits};
    runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            let attempt = Invocation::new(
                InvocationLimits::default(),
                CancellationToken::new(),
                |caller, control| async move {
                    let wire = Invocation::new(
                        InvocationLimits::default(),
                        control,
                        |mut io, _| async move {
                            io.send(JsonValue::parse(r#"{"kind":"complete"}"#).unwrap())
                                .await
                        },
                    )
                    .unwrap();
                    let observations = wire.control();
                    let result = frames::relay(JsonValue::parse("{}").unwrap(), caller, wire)
                        .await
                        .map_err(InvocationError::from);
                    assert_eq!(
                        observations.undelivered_inputs(),
                        Some(1),
                        "the peer did not read the submitted opening"
                    );
                    result
                },
            )
            .unwrap();
            let (_input, mut output) = attempt.split();
            while let Some(event) = output.next().await {
                match event {
                    OutputEvent::Complete => return,
                    OutputEvent::InputClosed => (),
                    other => panic!("{other:?}"),
                }
            }
            panic!("missing terminal");
        });
}

// Review findings (rv-install), imported from the review's failing tests.
#[test]
fn review_an_unresponsive_delegate_is_skipped_not_waited_on() {
    let mut row = registration(
        "d_0001",
        "Slow Bridge",
        "1.0.0",
        "example.slow@1",
        &[INVOKE_BINDING],
        &["invoke"],
    );
    let mut doc: serde_json::Value = serde_json::from_slice(&row.document.as_bytes()).unwrap();
    doc["bindings"]["openbindings.kind-descriptor.listKinds"]["data"] = "hang".into();
    row.document = openbindings::validate_document(doc.to_string().as_bytes())
        .unwrap()
        .conformant()
        .unwrap();
    // Adapted: paused time, and a bound well past ob's own deadline.
    let answer = runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            tokio::time::pause();
            let began = tokio::time::Instant::now();
            let answer = tokio::time::timeout(
                bridge::DEADLINE * 12,
                choose(
                    install_fake::registry(Local::default()),
                    vec![row],
                    "invoke",
                    "example.slow@1",
                ),
            )
            .await;
            assert_eq!(began.elapsed().as_secs(), 5);
            answer
        });
    let (table, _, warnings) = answer.unwrap_or_else(|_| {
        panic!("ob kind was still waiting on an unresponsive provider past its deadline")
    });
    let told = "could not be asked: it did not answer within 5 seconds";
    assert!(warnings.contains(told), "{warnings}");
    assert!(table.contains("could be asked"), "{table}");
}

#[test]
fn a_describe_query_the_delegate_never_answers_is_cancelled_at_the_deadline() {
    let mut doc: serde_json::Value = serde_json::from_slice(
        &install_fake::bridge_document("Slow", "1", "example.slow@1", &[INVOKE_BINDING]).as_bytes(),
    )
    .unwrap();
    doc["bindings"]["openbindings.kind-descriptor.describeKind"]["data"] = "hang".into();
    let delegate = bridge::Delegate::new(
        "d_0001".into(),
        openbindings::validate_document(doc.to_string().as_bytes())
            .unwrap()
            .conformant()
            .unwrap(),
        Rc::new(install_fake::registry(Local::default())),
    );
    runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            tokio::time::pause();
            let query = delegate.describe_kind(
                DescribeKindRequest::new("example.slow@1").unwrap(),
                CancellationToken::new(),
            );
            let failure = tokio::time::timeout(bridge::DEADLINE * 12, query)
                .await
                .expect("describeKind was still waiting past its deadline")
                .err()
                .unwrap();
            assert!(matches!(
                failure,
                openbindings_kind_description::KindError::Provider(bridge::Fault::Call(e))
                    if e.code() == "ERR_CANCELLED"
            ));
        });
}

#[test]
fn review_an_invoke_delegate_without_check_source_is_admitted() {
    // Kind Descriptor README: an implementation may carry listKinds and
    // describeKind without checkSource; check is not a delegate job (choice 56).
    let mut doc: serde_json::Value = serde_json::from_str(job_contract::invoke()).unwrap();
    doc["operations"]
        .as_object_mut()
        .unwrap()
        .remove("openbindings.kind-descriptor.checkSource");
    let document = openbindings::validate_document(doc.to_string().as_bytes())
        .unwrap()
        .conformant()
        .unwrap();
    assert!(
        jobs::admit(
            &document,
            ("delegate.obi.json", "delegate.obi.json"),
            "invoke"
        )
        .is_ok(),
        "a provider without checkSource was refused"
    );
}

#[test]
fn every_could_not_be_asked_warning_says_why() {
    let unbound = |id: &str| store::Registration {
        id: id.into(),
        settings: store::Settings {
            jobs: ["invoke".to_owned()].into(),
            ..Default::default()
        },
        document: openbindings::validate_document(job_contract::invoke().as_bytes())
            .unwrap()
            .conformant()
            .unwrap(),
    };
    let bound = |id: &str, data: Option<&str>| {
        let mut row = registration(
            id,
            "Bridge",
            "1",
            "example.x@1",
            &[INVOKE_BINDING],
            &["invoke"],
        );
        if let Some(data) = data {
            let mut doc: serde_json::Value =
                serde_json::from_slice(&row.document.as_bytes()).unwrap();
            doc["bindings"]["openbindings.kind-descriptor.listKinds"]["data"] = data.into();
            row.document = openbindings::validate_document(doc.to_string().as_bytes())
                .unwrap()
                .conformant()
                .unwrap();
        }
        row
    };
    let ask = |local: Local, rows: Vec<store::Registration>| {
        let (_, report, warnings) =
            runtime()
                .unwrap_or_else(|_| panic!("runtime"))
                .block_on(async {
                    tokio::time::pause();
                    choose(install_fake::registry(local), rows, "invoke", "example.x@1").await
                });
        // Each candidate that did not answer carries its line's cause: the
        // sentence, and the code that ends it where it has one (choice 76).
        let report: serde_json::Value = serde_json::from_slice(&report.bytes()).unwrap();
        let causes: String = report["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["answered"] == false)
            .map(|c| {
                let text = |name: &str| c[name].as_str().unwrap();
                let code = match c.get("code") {
                    Some(_) => format!(" ({})", text("code")),
                    None => String::new(),
                };
                format!(
                    "warning: provider {} could not be asked: {}{code}\n",
                    text("provider"),
                    text("message")
                )
            })
            .collect();
        assert_eq!(
            causes,
            warnings
                .lines()
                .filter(|line| !line.starts_with("hint: "))
                .map(|line| format!("{line}\n"))
                .collect::<String>()
        );
        let coded = |c: &serde_json::Value| {
            let message = c["message"].as_str().unwrap_or_default();
            c.get("code").is_some() == message.contains(" call failed") && !message.ends_with(')')
        };
        assert!(
            report["candidates"].as_array().unwrap().iter().all(coded),
            "{report}"
        );
        warnings
            .lines()
            .filter(|line| !line.starts_with("hint: "))
            .map(|line| format!("{line}\n"))
            .collect::<String>()
    };
    let listing = "openbindings.kind-descriptor.listKinds";
    assert_eq!(
        ask(
            Local::default(),
            vec![
                unbound("d_0001"),
                bound("d_0002", Some("hang")),
                bound("d_0003", Some("fail")),
                bound("d_0005", Some("down")),
                bound("d_0006", Some("status")),
                bound("d_0007", Some("exited")),
                bound("d_0008", Some("refused")),
                bound("d_0009", Some("unsent")),
                bound("d_0010", Some("answered"))
            ]
        ),
        // A delegate nothing reached, one that answered unusably and one
        // whose process exited mid-call are each relayed in the carrying
        // kind's own words (S4); the last is never said to be unreachable
        // (e2e7-ci F4). A failure whose error carries no words is said in
        // what the kind tells ob through its hooks: a refusal's reason, for
        // a call that sent no value, or what the call's requests showed.
        format!(
            "warning: provider d_0001 could not be asked: no binding of its {listing} uses a kind this ob invokes built in\n\
             warning: provider d_0002 could not be asked: it did not answer within 5 seconds\n\
             warning: provider d_0003 could not be asked: its {listing} call failed (ERR_EXECUTION_FAILED)\n\
             warning: provider d_0005 could not be asked: its {listing} call failed: Could not connect to 127.0.0.1:9, so the request was not sent (fixture.openapi.unreachable)\n\
             warning: provider d_0006 could not be asked: its {listing} call failed: The API returned HTTP status 500, which the operation does not declare (fixture.openapi.status)\n\
             warning: provider d_0007 could not be asked: its {listing} call failed: The exchange with 127.0.0.1:9 failed before a response arrived (fixture.openapi.http)\n\
             warning: provider d_0008 could not be asked: its {listing} call failed: the test transport carries no call without a value (ERR_REFUSED)\n\
             warning: provider d_0009 could not be asked: its {listing} call failed: the call was not sent to http://127.0.0.1:9: connection or TLS establishment failed (ERR_EXECUTION_FAILED)\n\
             warning: provider d_0010 could not be asked: its {listing} call failed: http://127.0.0.1:9 answered with status 500 (test.status)\n"
        )
    );
    let executing = Local {
        executes: true,
        ..Local::default()
    };
    let calls = executing.calls.clone();
    assert_eq!(
        ask(executing, vec![bound("d_0004", None)]),
        format!(
            "warning: provider d_0004 could not be asked: its {listing} is bound through {}, whose calls execute, and ob runs nothing to ask a provider\n",
            install_fake::KIND
        )
    );
    assert_eq!(
        calls.get(),
        0,
        "an executing kind carried a descriptor query"
    );
}

/// delegate add's refusal follows the selection every later call makes:
/// a job's operation or listKinds whose one built-in binding's kind
/// executes is refused, each reason a detail line, and nothing is called
/// (choice 74). The same delegate through a kind that executes nothing is
/// admitted.
#[test]
fn registration_refuses_a_job_whose_only_route_executes() {
    let document = install_fake::bridge_document("Bridge", "1", "example.x@1", &[PULL_SOURCE]);
    let jobs = BTreeSet::from(["pull".to_owned()]);
    let executing = Local {
        executes: true,
        ..Local::default()
    };
    let calls = executing.calls.clone();
    let refusal = manage::reach(&document, &jobs, Rc::new(install_fake::registry(executing)))
        .expect_err("refused");
    let kind = install_fake::KIND;
    let ran = format!(
        "is bound through {kind}, whose calls execute, and ob runs nothing to ask a provider"
    );
    assert_eq!(
        refusal.text(),
        format!(
            "cannot register for pull: ob could not call 2 of the provider's operations; \
             nothing was registered (ERR_DELEGATE)\n  {PULL_SOURCE} {ran}\n  \
             openbindings.kind-descriptor.listKinds {ran}"
        )
    );
    // A route whose calls execute is a route failure, so the refusal says
    // how ob reaches a delegate.
    assert!(
        matches!(refusal.hints.as_slice(), [hint] if hint.starts_with("registering invokes no job; ")),
        "{:?}",
        refusal.hints
    );
    assert_eq!(calls.get(), 0, "a registration called the provider");
    let Ok(warnings) = manage::reach(
        &document,
        &jobs,
        Rc::new(install_fake::registry(Local::default())),
    ) else {
        panic!("refused through a kind that executes nothing");
    };
    assert!(warnings.is_empty(), "{warnings:?}");
}

/// A built-in kind carries a stream of frames only if it says so.
#[test]
fn registration_for_invoke_needs_a_kind_that_says_that_it_carries_frames() {
    let document = install_fake::bridge_document("Bridge", "1", "example.x@1", &[INVOKE_BINDING]);
    let jobs = BTreeSet::from(["invoke".to_owned()]);
    let reach = |says: bool| {
        let (mut registry, local) = (crate::kinds::Registry::default(), Rc::new(Local::default()));
        let provider = crate::kinds::Provider::new(install_fake::KIND, "built-in", local.clone());
        let provider = provider.with_invoker(local, 0);
        registry.register(match says {
            true => provider.marked_carrying_frames(),
            false => provider,
        });
        manage::reach(&document, &jobs, Rc::new(registry))
    };
    assert!(reach(true).is_ok_and(|warnings| warnings.is_empty()));
    let refusal = reach(false).expect_err("refused").text();
    let why = format!("uses {}, which carries no such stream", install_fake::KIND);
    assert!(refusal.contains(&why), "{refusal}");
}

#[test]
fn registration_warns_when_no_descriptor_call_can_be_made() {
    let builtins = Rc::new(install_fake::registry(Local::default()));
    let unbound = openbindings::validate_document(job_contract::pull().as_bytes())
        .unwrap()
        .conformant()
        .unwrap();
    let reachable = install_fake::bridge_document("Bridge", "1", "example.x@1", &[PULL_SOURCE]);
    runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            let delegate = |doc: &ConformantDocument| {
                bridge::Delegate::new(String::new(), doc.clone(), builtins.clone())
            };
            for op in [
                openbindings_kind_description::LIST_KINDS,
                openbindings_kind_description::DESCRIBE_KIND,
            ] {
                assert_eq!(
                    delegate(&unbound)
                        .unreachable(op)
                        .await
                        .map(|c| c.to_string()),
                    Some(format!(
                        "no binding of its {op} uses a kind this ob invokes built in"
                    ))
                );
                assert!(delegate(&reachable).unreachable(op).await.is_none());
            }
        });
}

/// A delegate's query through a built-in kind whose failure carries nothing
/// of the kind's own is said in what the kind tells ob through its hooks:
/// for a refusal, its reason, asked for the one value the query sent.
#[test]
fn a_delegate_query_the_carrying_kind_refused_says_its_reason() {
    use crate::kinds::ProviderError;
    use openbindings_source_pull::{PullError, PullFailure};
    let mut doc: serde_json::Value = serde_json::from_slice(
        &install_fake::bridge_document("Bridge", "1", "test.remote@1", &[PULL_SOURCE]).as_bytes(),
    )
    .unwrap();
    doc["bindings"][PULL_SOURCE]["data"] = "refused".into();
    let remote = bridge::Delegate::new(
        "d_0001".into(),
        openbindings::validate_document(doc.to_string().as_bytes())
            .unwrap()
            .conformant()
            .unwrap(),
        Rc::new(install_fake::registry(Local::default())),
    );
    runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            let pull = PullRequest::new(target(), "remote");
            let Err(PullError::Provider(PullFailure::Operational(e))) =
                remote.pull_source(pull, CancellationToken::new()).await
            else {
                panic!("expected a failed pull");
            };
            let e = e.into_io();
            assert_eq!(
                bridge::call_failed(PULL_SOURCE, &e),
                Some(format!(
                    "its {PULL_SOURCE} call failed: the test transport carries no value (ERR_REFUSED)"
                ))
            );
            // The code is still the call's.
            assert_eq!(
                crate::kinds::invocation_error(&e).map(InvocationError::code),
                Some("ERR_REFUSED")
            );
        });
}

/// What the built-in kind carrying a delegate's query recorded of the
/// query's requests says the failure its error carries nothing of, and
/// whether the delegate answered, so ob names its registration only for
/// one it could not ask (STYLE S6). A failed preflight through the delegate
/// keeps it with its carrier, whose kind recorded it.
#[test]
fn what_a_delegate_querys_requests_showed_says_whether_it_answered() {
    use crate::kinds::ProviderError;
    use openbindings_invocation::PREFLIGHT_BINDING;
    use openbindings_source_pull::{PullError, PullFailure};
    let delegate = |mode: &str| {
        let mut doc: serde_json::Value = serde_json::from_slice(
            &install_fake::bridge_document("Bridge", "1", "test.remote@1", &[PULL_SOURCE])
                .as_bytes(),
        )
        .unwrap();
        for op in [PULL_SOURCE, PREFLIGHT_BINDING] {
            doc["bindings"][op]["data"] = mode.into();
        }
        bridge::Delegate::new(
            "d_0001".into(),
            openbindings::validate_document(doc.to_string().as_bytes())
                .unwrap()
                .conformant()
                .unwrap(),
            Rc::new(install_fake::registry(Local::default())),
        )
    };
    runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            for (mode, answered, said) in [
                (
                    "answered",
                    true,
                    "http://127.0.0.1:9 answered with status 500 (test.status)",
                ),
                (
                    "unsent",
                    false,
                    "the call was not sent to http://127.0.0.1:9: connection or TLS establishment failed (ERR_EXECUTION_FAILED)",
                ),
            ] {
                let remote = delegate(mode);
                let pull = PullRequest::new(target(), "remote");
                let Err(PullError::Provider(PullFailure::Operational(e))) =
                    remote.pull_source(pull, CancellationToken::new()).await
                else {
                    panic!("expected a failed pull");
                };
                let e = e.into_io();
                assert_eq!(bridge::answered_with_error(&e), answered, "{mode}");
                assert_eq!(
                    bridge::call_failed(PULL_SOURCE, &e),
                    Some(format!("its {PULL_SOURCE} call failed: {said}"))
                );
                let request = BindingRequest::new(target(), "echo.remote");
                let Err(error) = remote
                    .preflight(request, CancellationToken::new())
                    .unwrap()
                    .await
                else {
                    panic!("expected a failed preflight");
                };
                let carrier = remote.carried(&error).expect("a failure carrying it");
                let explanation = carrier.explanation.expect("what the kind told");
                assert_eq!(
                    (explanation.service_answered, explanation.unreached),
                    (answered, !answered),
                    "{mode}"
                );
            }
        });
}

/// A delegate whose checkSource, pullSource or describeKind answer is not
/// what the operation returns is named by where the answer fails the
/// output schema ob holds for the operation, never as a bare
/// ERR_FRAME_PROTOCOL (choice 73; e2e6-ci F1).
#[test]
fn a_malformed_answer_is_named_by_where_it_fails_the_held_output_schema() {
    use crate::kinds::ProviderError;
    use openbindings_kind_description::{CheckFailure, DESCRIBE_KIND, KindError};
    use openbindings_source_pull::{PullError, PullFailure};
    let mut doc: serde_json::Value = serde_json::from_slice(
        &install_fake::bridge_document(
            "Bridge",
            "1",
            "test.remote@1",
            &[CHECK_SOURCE, PULL_SOURCE],
        )
        .as_bytes(),
    )
    .unwrap();
    // An OBI that states no output schema, as a delegate's own may, so the
    // answer reaches ob unchecked.
    for op in [CHECK_SOURCE, PULL_SOURCE, DESCRIBE_KIND] {
        doc["bindings"][op]["data"] = "garbage".into();
        doc["operations"][op]
            .as_object_mut()
            .unwrap()
            .remove("output");
    }
    let remote = bridge::Delegate::new(
        "d_0001".into(),
        openbindings::validate_document(doc.to_string().as_bytes())
            .unwrap()
            .conformant()
            .unwrap(),
        Rc::new(install_fake::registry(Local::default())),
    );
    // The answer, {"kind": 5, "added": "x"}, fails each schema: each
    // problem, at its pointer within the answer, is a line below.
    let fails = |op: &str| format!("its {op} answer fails the operation's output schema");
    runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            let check = CheckSourceRequest::new("test.remote@1", None, None).unwrap();
            let Err(KindError::Provider(CheckFailure::Operational(e))) =
                remote.check_source(check, CancellationToken::new()).await
            else {
                panic!("expected a failed check");
            };
            let e = e.into_io();
            assert_eq!(
                bridge::call_failed(CHECK_SOURCE, &e),
                Some(fails(CHECK_SOURCE))
            );
            assert_eq!(
                bridge::answer_details(&e),
                ["at /kind: type: 5 is not a string; in oneOf/0 at /, one of 3 failing alternatives"]
            );
            let pull = PullRequest::new(target(), "remote");
            let Err(PullError::Provider(PullFailure::Operational(e))) =
                remote.pull_source(pull, CancellationToken::new()).await
            else {
                panic!("expected a failed pull");
            };
            let e = e.into_io();
            assert_eq!(
                bridge::call_failed(PULL_SOURCE, &e),
                Some(fails(PULL_SOURCE))
            );
            assert_eq!(bridge::answer_details(&e).len(), 1);
            assert_eq!(
                bridge::answer_details(&e)[0],
                r#"at /: required: "challenge" is missing; in oneOf/1 at /, the closest of 2 failing alternatives"#
            );
            // ob asks a delegate through the provider it registers it as.
            let provider =
                crate::kinds::Provider::new("test.remote@1", "d_0001", Rc::new(remote.clone()));
            let describe = DescribeKindRequest::new("test.remote@1").unwrap();
            let Err(error) = provider
                .descriptor()
                .describe_kind(describe, CancellationToken::new())
                .await
            else {
                panic!("expected a failed description");
            };
            assert_eq!(
                bridge::undescribed("d_0001", "test.remote@1", &error),
                (
                    format!(
                        "could not describe test.remote@1 through provider d_0001: {}",
                        fails(DESCRIBE_KIND)
                    ),
                    "ask the owner of d_0001 to correct the operation's answer".to_owned()
                )
            );
            assert_eq!(bridge::undescribed_details(&error).len(), 3);
        });
}

#[test]
fn resolve_is_not_definite_while_a_delegate_could_not_be_asked() {
    let unbound = store::Registration {
        id: "d_0001".into(),
        settings: store::Settings {
            jobs: ["invoke".to_owned()].into(),
            ..Default::default()
        },
        document: openbindings::validate_document(job_contract::invoke().as_bytes())
            .unwrap()
            .conformant()
            .unwrap(),
    };
    let resolve = |rows| {
        runtime()
            .unwrap_or_else(|_| panic!("runtime"))
            .block_on(choose(
                install_fake::registry(Local::default()),
                rows,
                "invoke",
                "example.x@1",
            ))
    };
    let (table, report, _) = resolve(vec![unbound.clone()]);
    assert_eq!(
        table,
        "JOB      PROVIDER   REASON\n\
         invoke   none       nothing that could be asked supports the kind\n"
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&report.bytes()).unwrap(),
        serde_json::json!({"job":"invoke","candidates":[
            {"provider":"built-in","preference":0,"supported":false},
            {"provider":"d_0001","preference":0,"answered":false,"reason":"delegate-unavailable",
             "message":"no binding of its openbindings.kind-descriptor.listKinds uses a kind this ob invokes built in"}
        ]})
    );
    assert!(
        resolve(Vec::new())
            .0
            .ends_with("invoke   none       nothing supports the kind\n")
    );
}

/// A check can ask for an answer its own declared input precludes. The
/// initial call stands. Neither way of supplying an answer may send it.
#[test]
fn provider_check_withholds_an_excluded_answer_after_a_real_challenge() {
    use openbindings_context::Context;
    use openbindings_kind_description::{CheckFailure, CheckResult, KindError};
    use serde_json::{Value, json};
    let local = Local::default();
    let calls = local.calls.clone();
    let answered = local.prompted.clone();
    let doc = install_fake::bridge_document("Gated", "1", "test.gated@1", &[CHECK_SOURCE]);
    let mut value: Value = serde_json::from_slice(&doc.as_bytes()).unwrap();
    let mut op = value["operations"]
        .as_object_mut()
        .unwrap()
        .remove(CHECK_SOURCE)
        .unwrap();
    op["aliases"] = json!([CHECK_SOURCE]);
    op["input"] = json!({"not":{"required":["context"]}});
    value["operations"]["localCheck"] = op;
    value["bindings"][CHECK_SOURCE]["operation"] = "localCheck".into();
    let held = openbindings::validate_document(value.to_string())
        .unwrap()
        .conformant()
        .unwrap();
    assert!(!jobs::conflicting_check(&held));
    let remote = bridge::Delegate::new(
        "d_gated".into(),
        held,
        Rc::new(install_fake::registry(local)),
    );
    let answer =
        Context::try_from(JsonValue::parse(r#"{"answer":"for this bridge only"}"#).unwrap())
            .unwrap();
    let check = CheckSourceRequest::new("test.gated@1", None, None).unwrap();
    runtime()
        .unwrap_or_else(|_| panic!("runtime"))
        .block_on(async {
            let Ok(CheckResult::Challenge(first)) = remote
                .check_source(check.clone(), CancellationToken::new())
                .await
            else {
                panic!("expected the first check to reach the provider");
            };
            assert_eq!(calls.get(), 1);
            let grant =
                crate::install::answer::Answer::check("d_gated", &check, Some(&answer)).unwrap();
            let ordinary = crate::install::answer::run(
                grant,
                remote.check_source(check.clone(), CancellationToken::new()),
            )
            .await;
            let explicit = remote
                .prompted_check(
                    "remote",
                    check.clone(),
                    first.challenge(),
                    CancellationToken::new(),
                    |_, _, _| Some(answer.clone()),
                )
                .await;
            for error in [ordinary.err(), explicit.err()] {
                let Some(KindError::Provider(CheckFailure::Operational(e))) = error else {
                    panic!("expected a local refusal");
                };
                assert!(e.get_ref().unwrap().is::<bridge::ExcludedCheck>());
            }
            assert_eq!((calls.get(), answered.get()), (1, 0));
            assert!(matches!(
                remote.check_source(check, CancellationToken::new()).await,
                Ok(CheckResult::Challenge(_))
            ));
            assert_eq!((calls.get(), answered.get()), (2, 0));
        });
}
