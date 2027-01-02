//! Test-only adapters. The fake service understands its own binding data only.
use openbindings::JsonValue;
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CancellationToken, ContextChallenge, InvocationError,
    ProviderIo,
};
use openbindings_kind_description::{
    DescribeKindRequest, KindDescription, KindDescriptor, KindSummary,
};
use std::{
    borrow::Cow,
    future::{Future, Ready, ready},
    pin::Pin,
    rc::Rc,
};

use crate::kinds::{
    CallEnd, Carried, Content, Diagnosed, Exchange, Explanation, Hop, LeadsTo, LeftTask, Planned,
    Provider, Registry, RunsFor, RunsPrograms, Shown, Unused,
};
use crate::task_fixture::{self, KIND, RECORDED_KIND};
use crate::{network::address::HandedOut, service::handed_out};
/// A test kind, and what its transport recorded of the requests of the
/// last call it carried.
struct Fixture(&'static str, std::cell::RefCell<Exchange>);
pub(super) const REJECTION_KIND: &str = "fixture.rejection";
/// fixture.echo, but ob is told that it reports what it sends.
pub(super) const REPORTING_KIND: &str = "fixture.reporting";
/// Its source's data has the `url` of a service, or the `command` of a program. For
/// the whole kind the descriptor can only say that a call may run something.
pub(super) const EITHER_KIND: &str = "fixture.either";
/// fixture.echo, but ob is not told where its calls go.
pub(super) const UNTOLD_KIND: &str = "fixture.untold";
/// The Tasks HTTP source has a built-in invoker. Its MCP source has none.
/// fixture.delegate is invoked through delegate d_91c2, a registration an
/// earlier ob wrote and this ob's delegate add refuses (choice 74). It
/// tests ob's handling of an invoke delegate. fixture.located is
/// fixture.echo with words for the context that sends a call elsewhere.
/// The built-in fixtures elect, as the OpenAPI kinds do, through security
/// and server, and say when an answer ob gives from what it holds replaces
/// the security set the context elected.
pub(super) fn registry() -> Registry {
    let mut registry = crate::installed_kinds::shipped();
    for kind in [
        task_fixture::installed_kind(),
        "fixture.echo",
        "fixture.exec",
        "fixture.late",
        "fixture.delegate",
        "fixture.located",
        REJECTION_KIND,
        REPORTING_KIND,
        EITHER_KIND,
        UNTOLD_KIND,
    ] {
        let origin = if kind == "fixture.delegate" {
            "d_91c2"
        } else {
            "built-in"
        };
        let role = std::rc::Rc::new(Fixture(kind, Default::default()));
        let mut provider =
            Provider::new(kind, origin, Rc::new(Description(kind))).with_invoker(role.clone(), 0);
        if origin == "built-in" {
            provider = provider
                .with_explanation(std::rc::Rc::new(move |end, hints| {
                    let CallEnd::Invocation { error, control, .. } = end else {
                        // As a Usage source says it, but of each source of this kind.
                        let unknown = "no program file is known for it".to_owned();
                        return Explanation {
                            words: (kind == EITHER_KIND).then_some(unknown),
                            ..Default::default()
                        };
                    };
                    let unmatched = error.is_some_and(|e| e.code() == "fixture.status");
                    let mut explanation = role.1.borrow().explanation(error, unmatched, hints);
                    if kind == REJECTION_KIND {
                        explanation.request_rejected = explanation.rejected.is_some();
                    }
                    if let Some(reason) = control.diagnostic() {
                        explanation.words = Some(reason.to_string());
                    }
                    explanation
                }))
                .with_handed_over(|control| {
                    let said = control.diagnostic()?;
                    said.downcast_ref::<Handed>().map(|_| left_task())
                })
                .with_choices(&["security", "server"])
                .with_login_choice("security")
                .with_choice_display(|_| Box::new(|_, value| Some(value.to_owned())));
        }
        if kind != UNTOLD_KIND && kind != EITHER_KIND {
            // The connector finds out where a call goes.
            provider = provider.with_leads_to(|_, _| vec![]);
        }
        if matches!(kind, REPORTING_KIND | EITHER_KIND) {
            provider = provider.marked_reporting();
        }
        if kind == EITHER_KIND {
            provider = provider.with_programs(either_programs());
        }
        if kind == "fixture.located" {
            provider = provider.with_destination("its host as the context member host", "/host");
        }
        if kind == REJECTION_KIND {
            provider = provider.with_protected_choice(|challenge, choice, rejected| {
                crate::installed_kinds::shipped()
                    .for_invoke(openbindings_openapi::KIND_31)
                    .unwrap()
                    .protected_choice(challenge, choice, rejected)
            });
        }
        registry.register(provider);
    }
    registry.register(
        Provider::new(
            "fixture.queue",
            "built-in",
            Rc::new(Description("fixture.queue")),
        )
        .with_invoker(Rc::new(Queue), 0)
        .with_explanation(Rc::new(|end, _| {
            let CallEnd::Invocation {
                error: Some(error), ..
            } = end
            else {
                return Explanation::default();
            };
            if error.context_required().is_some() {
                return Explanation {
                    rejected: Some(crate::kinds::Rejected {
                        said: "The lease expired.".into(),
                        carried: vec!["lease".into()],
                        held: vec!["/lease".into()],
                    }),
                    ..Default::default()
                };
            }
            Explanation {
                unreached: true,
                diagnostic: Some([("queue".into(), "inbox".into())].into_iter().collect()),
                hints: vec!["open the inbox".into()],
                ..Default::default()
            }
        })),
    );
    // test.remote@1 through a delegate, which a test asks for by how the
    // delegate's own binding ends the call that carries the frames.
    if let Ok(end) = std::env::var("OB_SERVICE_FIXTURE_CARRIER") {
        let delegate = Rc::new(crate::install::bridge::Delegate::new(
            "d_0001".into(),
            crate::install_fake::bridge_carrying(&end),
            Rc::new(crate::install_fake::registry(Default::default())),
        ));
        let carrier = delegate.clone();
        registry.register(
            Provider::new("test.remote@1", "d_0001", delegate.clone())
                .with_invoker(delegate, 0)
                .marked_reporting()
                .with_carrier(Rc::new(move |error| carrier.carried(error))),
        );
    }
    if let Ok(job) = std::env::var(ELSEWHERE) {
        elsewhere(&mut registry, openbindings_openapi::KIND_32, &job);
    }
    registry
}
/// The job that somebody else's provider comes first for.
pub(super) const ELSEWHERE: &str = "OB_SERVICE_FIXTURE_ELSEWHERE";
/// Lets a delegate come before ob's own support of `kind` for this one job.
pub(crate) fn elsewhere(registry: &mut Registry, kind: &'static str, job: &str) {
    let provider = Provider::new(kind, "d_else", Rc::new(Description(kind)));
    let fixture = Rc::new(Fixture(kind, Default::default()));
    registry.register(match job {
        "pull" => provider.with_puller(fixture, 9),
        _ => provider.with_invoker(fixture, 9),
    });
}
/// Support that comes with ob for a kind, and says no more than what of an input it uses.
pub(crate) fn uses(registry: &mut Registry, kind: &'static str, unused: Option<Unused>) {
    let fixture = Rc::new(Fixture(kind, Default::default()));
    let provider = Provider::new(kind, "built-in", Rc::new(Description(kind)))
        .with_invoker(fixture, 0)
        .with_unused_input(Rc::new(move |_| unused));
    registry.register(provider);
}
impl openbindings_source_pull::SourcePuller for Fixture {
    type Error = std::io::Error;
    type Pull<'a> = Ready<
        Result<
            openbindings_source_pull::PullOutcome,
            openbindings_source_pull::PullFailure<std::io::Error>,
        >,
    >;
    fn handle_pull_source(
        &self,
        _: openbindings_source_pull::PullRequest,
        _: CancellationToken,
    ) -> Self::Pull<'_> {
        panic!("no test of a call pulls")
    }
}
/// What [EITHER_KIND] tells of its programs and of its other calls.
pub(crate) fn either_programs() -> RunsPrograms {
    RunsPrograms {
        sources: RunsFor::These {
            which: |data| data.is_none_or(|data| data.get("url").is_none()),
            leads_to: |binding, _| {
                let source = binding.source();
                let data = source.value().get("data");
                let url = data.and_then(|data| data.get("url")?.as_str());
                let url = url.and_then(|url| reqwest::Url::parse(&url).ok());
                let to = url.map(|url| LeadsTo {
                    url: Some(url),
                    chosen: false,
                });
                to.into_iter().collect()
            },
        },
        named: Rc::new(|data| {
            let command = data.and_then(|data| data.get("command")?.as_str());
            command.map(Cow::into_owned).ok_or("connector")
        }),
        outline: Rc::new(|_| None),
        plan: Rc::new(|_, _| {
            Ok(Planned {
                file: "tool".into(),
                words: vec![],
                folder: "folder".into(),
                environment: None,
                input: None,
                talks: None,
                in_memory: Err("it is another program".into()),
            })
        }),
        static_check: None,
        plan_reads_input: false,
    }
}
/// A kind with nothing but a name.
pub(super) fn bare() -> Provider {
    Provider::new(
        "fixture.bare",
        "built-in",
        Rc::new(Description("fixture.bare")),
    )
}
/// What the carrier of a delegate's requests knows of the interface that it is asked
/// for, and whether a task that it leaves behind knows of none.
pub(super) type Known = Rc<std::cell::RefCell<Vec<(Result<Option<HandedOut>, String>, bool)>>>;
pub(super) const NOTING_KIND: &str = "fixture.noting";
/// A kind that notes that, and answers with an empty list.
pub(super) fn noting(known: Known) -> Registry {
    let mut registry = Registry::default();
    let description = Rc::new(Description(NOTING_KIND));
    registry.register(
        Provider::new(NOTING_KIND, "built-in", description).with_invoker(Rc::new(Noting(known)), 0),
    );
    registry
}
struct Noting(Known);
impl BindingInvoker for Noting {
    type Invoke<'a> = Pin<Box<dyn Future<Output = Result<(), InvocationError>> + 'a>>;
    type Preflight<'a> = Ready<Result<Option<ContextChallenge>, InvocationError>>;

    fn handle_invoke(
        &self,
        _: BindingRequest,
        mut io: ProviderIo,
        _: CancellationToken,
    ) -> Self::Invoke<'_> {
        Box::pin(async move {
            let apart = tokio::spawn(async { handed_out().is_err() });
            let apart = apart.await.unwrap();
            let here = handed_out().map_err(|lost| lost.to_string());
            self.0.borrow_mut().push((here, apart));
            io.send(output("[]")).await
        })
    }
    fn handle_preflight(&self, _: BindingRequest, _: CancellationToken) -> Self::Preflight<'_> {
        ready(Ok(None))
    }
}
/// A queue has a lease and an inbox. Its provider needs no transport record.
struct Queue;
impl BindingInvoker for Queue {
    type Invoke<'a> = Ready<Result<(), InvocationError>>;
    type Preflight<'a> = Ready<Result<Option<ContextChallenge>, InvocationError>>;

    fn handle_invoke(
        &self,
        request: BindingRequest,
        io: ProviderIo,
        _: CancellationToken,
    ) -> Self::Invoke<'_> {
        if behavior(&request) == "closed" {
            io.report_diagnostic(std::sync::Arc::new(std::io::Error::other(
                "The inbox is closed.",
            )));
            return ready(Err(InvocationError::execution_failed()));
        }
        let lease = request
            .context
            .as_ref()
            .and_then(|c| c.value().value().get("lease"))
            .and_then(|v| v.as_str());
        if lease.as_deref() == Some("current") {
            return ready(Ok(()));
        }
        ready(Err(challenge_of(serde_json::json!({
            "message":"Renew the lease.", "schema":{"type":"object","properties":{"lease":{"const":"current"}},"required":["lease"]}
        }))))
    }
    fn handle_preflight(&self, _: BindingRequest, _: CancellationToken) -> Self::Preflight<'_> {
        ready(Ok(None))
    }
}

struct Description(&'static str);
impl KindDescriptor for Description {
    type Error = std::io::Error;
    type List<'a> = Ready<Result<Vec<KindSummary>, Self::Error>>;
    type Describe<'a> = Ready<Result<KindDescription, Self::Error>>;
    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        ready(Ok(vec![]))
    }
    fn handle_describe_kind(
        &self,
        _: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        let executes = match self.0 {
            "fixture.exec" | EITHER_KIND => true,
            // It says so only once another call has gathered values.
            "fixture.late" => std::path::Path::new("gathered").exists(),
            _ => false,
        };
        let text = serde_json::json!({"kind":self.0,"supports":[openbindings_invocation::INVOKE_BINDING],"description":"Fixture service","invoke":{"description":"Runs the executable named by this source.","executes": executes}}).to_string();
        ready(Ok(KindDescription::from_json(
            JsonValue::parse(text).unwrap(),
        )
        .unwrap()))
    }
}
fn challenge() -> ContextChallenge {
    ContextChallenge::try_from(
        JsonValue::parse(include_str!("../fixtures/service-challenge.json").trim_end()).unwrap(),
    )
    .unwrap()
}
/// A challenge for a value that is not a secret.
fn region() -> ContextChallenge {
    ContextChallenge::try_from(output(
        r#"{"message":"Choose a region.","schema":{"type":"object","properties":{"region":{"type":"string","description":"The region the call runs in."}},"required":["region"]}}"#,
    ))
    .unwrap()
}
/// A challenge whose schema constrains its answers, one through a
/// reference into the rest of the schema.
fn pin() -> ContextChallenge {
    ContextChallenge::try_from(output(
        r##"{"message":"Unlock the device.","schema":{"$defs":{"pin":{"type":"string","minLength":4}},"type":"object","properties":{"pin":{"$ref":"#/$defs/pin","writeOnly":true},"count":{"type":"integer","minimum":1}},"required":["pin","count"]}}"##,
    ))
    .unwrap()
}
/// The value the challenge [`pin`] asks for under count.
fn counted(req: &BindingRequest) -> Option<JsonValue> {
    let context = req.context.as_ref()?.value().value();
    context.get("count").map(|v| v.to_owned())
}
fn output(text: &str) -> JsonValue {
    JsonValue::parse(text).unwrap()
}
const CONNECT: &str = "connection or TLS establishment failed";
/// A request as the fixture's transport records it, with each credential
/// it carried: its scheme, and where the call's context held it.
fn hop(origin: &str, status: Option<u16>, credentials: &[(&str, &str)]) -> Hop {
    Hop {
        origin: origin.into(),
        status,
        dispatched: status.is_some(),
        failure: status.is_none().then(|| CONNECT.to_owned()),
        bound: None,
        credentials: (credentials.iter())
            .map(|(scheme, at)| Carried {
                scheme: scheme.to_string(),
                context: Some(at.to_string()),
            })
            .collect(),
        proxy: None,
    }
}
impl Fixture {
    /// Record the requests of the call it is carrying.
    fn record(&self, hops: Vec<Hop>) {
        *self.1.borrow_mut() = Exchange {
            hops,
            ..Default::default()
        };
    }
}
fn behavior(req: &BindingRequest) -> String {
    req.interface
        .binding(&req.binding)
        .unwrap()
        .data()
        .and_then(|v| v.view().as_str().map(Cow::into_owned))
        .unwrap_or_default()
}
fn needs(req: &BindingRequest) -> bool {
    !req.context.as_ref().is_some_and(|c| {
        c.value().value().get("apiKey").is_some() || c.value().value().get("accessToken").is_some()
    })
}
/// That a call was giving [`left_task`] to the caller.
#[derive(Debug)]
struct Handed;
impl std::fmt::Display for Handed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a task is being handed over")
    }
}
impl std::error::Error for Handed {}
fn left_task() -> LeftTask {
    LeftTask {
        server: "https://notes.test/mcp".into(),
        // A server can write anything.
        task: "7f \u{1b}[2J".into(),
    }
}
/// Talks to the program of a test as a kind with a server of its own does: it looks
/// before the start, as often as it likes, and the start is what asks. The program's
/// answer to one line. With `apart` the program still runs, and what is given ends it.
async fn talk(apart: bool) -> Option<(JsonValue, Option<Apart>)> {
    use ob_tool::{Limits, Run, Status, Tool};
    use std::io::{BufRead, BufReader, Read, Write};
    if crate::service::bars_programs() || crate::service::bars_programs() {
        return None;
    }
    let run = Run {
        tool: Tool {
            name: "server".into(),
            program: Some(crate::loopback::programs::python()),
        },
        words: vec!["server.py".into()],
        input: None,
        folder: None,
        environment: None,
    };
    let withheld = &[("NOTES_TOKEN".to_owned(), "secret-1".to_owned())];
    let shown = &[("NOTES_LEVEL".to_owned(), "very loud".to_owned())];
    let added = ob_tool::Added { withheld, shown };
    let limits = Limits::default();
    // What it writes first is the call.
    let called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let started = crate::programs::Local.talk(run, added, called, &limits);
    let mut talk = started.await.ok()?;
    talk.input.write_all(b"one\n").unwrap();
    let mut answer = String::new();
    let mut output = BufReader::new(talk.output);
    output.read_line(&mut answer).unwrap();
    let apart = if apart {
        Some(Apart(Some((talk.input, talk.ending))))
    } else {
        drop(talk.input);
        // It ends by itself, and a slow computer may need a while for that. ob would stop
        // it after a second.
        let (send, end) = std::sync::mpsc::channel();
        std::thread::spawn(move || send.send(output.read_to_end(&mut Vec::new()).is_ok()));
        let read = end.recv_timeout(std::time::Duration::from_secs(60));
        assert_eq!(read, Ok(true), "its output has no end");
        let over = (talk.ending)();
        assert!(over.gone);
        assert_eq!(over.status, Status::Exit(0));
        None
    };
    Some((output_of(answer.trim_end()), apart))
}
/// Once dropped, another thread ends the program, and nobody here waits for it.
struct Apart(
    Option<(
        std::io::PipeWriter,
        Box<dyn FnOnce() -> ob_tool::talk::Over + Send>,
    )>,
);
impl Drop for Apart {
    fn drop(&mut self) {
        let (input, ending) = self.0.take().unwrap();
        drop(input);
        std::thread::spawn(ending);
    }
}
fn output_of(text: &str) -> JsonValue {
    output(&serde_json::json!(text).to_string())
}
impl BindingInvoker for Fixture {
    type Invoke<'a> = Pin<Box<dyn Future<Output = Result<(), InvocationError>> + 'a>>;
    type Preflight<'a> = Ready<Result<Option<ContextChallenge>, InvocationError>>;
    fn handle_preflight(&self, r: BindingRequest, _: CancellationToken) -> Self::Preflight<'_> {
        if let Some(secured) = Secured::of(&r) {
            return ready(self.secured_preflight(&secured, &r));
        }
        let mode = behavior(&r);
        let outcome = match mode.as_str() {
            // Two preflight answers. The second either needs the region
            // held from the first or takes the newly entered zone alone.
            "region-then-zone" | "independent-zone" => {
                let independent = mode == "independent-zone";
                let context = context_of(&r);
                // One line per preflight, recording presence alone.
                let fields = match (context.get("region"), context.get("zone")) {
                    (None, None) => "none\n",
                    (Some(_), None) => "region\n",
                    (None, Some(_)) => "zone\n",
                    (Some(_), Some(_)) => "region zone\n",
                };
                let mut log = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open("preflights")
                    .unwrap();
                std::io::Write::write_all(&mut log, fields.as_bytes()).unwrap();
                if independent && context.get("zone").is_some() {
                    Ok(None)
                } else if context.get("region").is_none() {
                    Ok(Some(region()))
                } else if independent {
                    Ok(Some(ContextChallenge::try_from(output(
                        r#"{"message":"Choose a zone.","schema":{"type":"object","properties":{"zone":{"type":"string"}},"required":["zone"]}}"#,
                    )).unwrap()))
                } else if context.get("zone").is_none() {
                    Ok(Some(ContextChallenge::try_from(output(
                        r#"{"message":"Choose a zone in that region.","schema":{"type":"object","properties":{"region":{"type":"string"},"zone":{"type":"string"}},"required":["region","zone"]}}"#,
                    ))
                    .unwrap()))
                } else {
                    Ok(None)
                }
            }
            "expire-preflight" => {
                crate::service::expire_invocation();
                Ok(None)
            }
            "preflight-error" => Err(InvocationError::execution_failed()),
            "preflight-cancelled" => Err(InvocationError::cancelled()),
            "preflight-refused" => Err(InvocationError::refused()),
            "talk" => match crate::service::bars_programs() {
                true => Err(InvocationError::refused()),
                false => Ok(None),
            },
            _ if matches!(self.0, KIND | RECORDED_KIND)
                || matches!(mode.as_str(), "challenge" | "advisory-challenge") =>
            {
                Ok(needs(&r).then(challenge))
            }
            "pin" => Ok(counted(&r).is_none().then(pin)),
            _ => Ok(None),
        };
        ready(outcome)
    }
    fn handle_invoke(
        &self,
        r: BindingRequest,
        mut io: ProviderIo,
        _: CancellationToken,
    ) -> Self::Invoke<'_> {
        Box::pin(async move {
            // A call that sends no request records none.
            self.record(Vec::new());
            if let Some(secured) = Secured::of(&r) {
                let value = self.secured(&secured, &r)?;
                return io.send(value).await;
            }
            let mode = behavior(&r);
            if (matches!(self.0, KIND | RECORDED_KIND)
                || matches!(mode.as_str(), "challenge" | "late-challenge"))
                && needs(&r)
            {
                return Err(InvocationError::challenge(challenge()));
            }
            if self.0 == "fixture.delegate" && mode != "late-challenge" {
                assert!(r.context.is_none(), "delegate received host context");
            }
            match mode.as_str() {
                "region"
                | "region-long"
                | "region-unstored"
                | "region-unstored-fail"
                | "region-unstored-more"
                | "region-unstored-more-fail" => {
                    let Some(region) = r
                        .context
                        .as_ref()
                        .and_then(|c| c.value().value().get("region").map(|v| v.to_owned()))
                    else {
                        return Err(InvocationError::challenge(region()));
                    };
                    // More than a pipe holds.
                    if mode == "region-long" {
                        dispatch();
                        io.send(output(&format!("\"{}\"", "x".repeat(1 << 20))))
                            .await?;
                    }
                    // The request goes out, and then the answer cannot be stored.
                    #[cfg(unix)]
                    if mode.starts_with("region-unstored") {
                        use std::os::unix::fs::PermissionsExt;
                        dispatch();
                        let store = std::path::Path::new(&std::env::var("OB_CONFIG_DIR").unwrap())
                            .join("contexts");
                        std::fs::create_dir_all(&store).unwrap();
                        let closed = std::fs::Permissions::from_mode(0o500);
                        std::fs::set_permissions(store, closed).unwrap();
                    }
                    if mode == "region-unstored-fail" {
                        return Err(InvocationError::execution_failed());
                    }
                    io.send(region).await?;
                    // The service goes on for longer than ob keeps quiet.
                    if mode.starts_with("region-unstored-more") {
                        for value in ["2", "3"] {
                            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                            io.send(output(value)).await?;
                        }
                    }
                    if mode == "region-unstored-more-fail" {
                        return Err(InvocationError::execution_failed());
                    }
                }
                // The request goes out, and a person leaves the window open that
                // allows ob to store the answer. In the meantime a signal comes,
                // or only time passes.
                #[cfg(unix)]
                "region-held"
                | "region-held-interrupt"
                | "region-held-end"
                | "region-held-end-terminate" => {
                    let Some(region) = r
                        .context
                        .as_ref()
                        .and_then(|c| c.value().value().get("region").map(|v| v.to_owned()))
                    else {
                        return Err(InvocationError::challenge(region()));
                    };
                    dispatch();
                    let asks =
                        std::path::Path::new(&std::env::var("OB_CONFIG_DIR").unwrap()).join("asks");
                    let asked = |asks: &std::path::Path| {
                        std::fs::read_to_string(asks.join("asked"))
                            .unwrap()
                            .lines()
                            .count()
                    };
                    let before = asked(&asks);
                    std::fs::write(asks.join("open"), "").unwrap();
                    let signal = match mode.as_str() {
                        "region-held-interrupt" => Some(libc::SIGINT),
                        "region-held-end-terminate" => Some(libc::SIGTERM),
                        _ => None,
                    };
                    std::thread::spawn(move || {
                        while asked(&asks) == before {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        if let Some(signal) = signal {
                            // SAFETY: only the isolated fixture process receives it.
                            assert_eq!(unsafe { libc::kill(libc::getpid(), signal) }, 0);
                        }
                        // An ob that does not hear of it ends too, so that its test fails.
                        std::thread::sleep(std::time::Duration::from_secs(4));
                        let _ = std::fs::remove_file(asks.join("open"));
                    });
                    if !mode.contains("-end") {
                        io.send(region).await?;
                        for value in ["2", "3"] {
                            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                            io.send(output(value)).await?;
                        }
                    }
                }
                "pin" => {
                    let Some(count) = counted(&r) else {
                        return Err(InvocationError::challenge(pin()));
                    };
                    io.send(count).await?;
                }
                // A challenge whose schema names no properties: the whole
                // object is asked for at once.
                "whole" => {
                    let Some(count) = r
                        .context
                        .as_ref()
                        .map(|c| c.value().value().view().members().unwrap().count())
                    else {
                        return Err(InvocationError::challenge(
                            ContextChallenge::try_from(output(
                                r#"{"message":"Give the settings.","schema":{"type":"object","minProperties":1}}"#,
                            ))
                            .unwrap(),
                        ));
                    };
                    io.send(output(&count.to_string())).await?;
                }
                "expire-before-dispatch" => {
                    crate::service::expire_invocation();
                    crate::service::invocation_checkpoint().await;
                    panic!("late transport dispatch");
                }
                "expire-refusal" => {
                    crate::service::expire_invocation();
                    return Err(InvocationError::refused());
                }
                "expire-complete" | "expire-output" => {
                    dispatch();
                    crate::service::expire_invocation();
                    if mode == "expire-output" {
                        io.send(output("1")).await?;
                    }
                }
                #[cfg(unix)]
                "interrupt-complete" | "interrupt-output" => {
                    dispatch();
                    // SAFETY: only the isolated fixture process receives this signal.
                    assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0);
                    if mode == "interrupt-output" {
                        io.send(output("1")).await?;
                    }
                }
                "wait-before-dispatch" => std::future::pending::<()>().await,
                "talk" | "talk-apart" | "talk-apart-and-waits" => {
                    let talked = talk(mode != "talk").await;
                    let (answer, _apart) = talked.ok_or_else(InvocationError::refused)?;
                    io.send(answer).await?;
                    if mode == "talk-apart-and-waits" {
                        std::fs::write("begun", "").unwrap();
                        std::future::pending::<()>().await;
                    }
                }
                // Something is open, and closes soon or never. After an output the call
                // ends, or waits for whoever ends it.
                "closes" | "closes-and-waits" | "stays" | "stays-and-waits" => {
                    let stays = mode.starts_with("stays");
                    crate::closings::wait_for("notes", async move {
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                        if stays {
                            // Whoever waits for this listens for the next signal by then.
                            tokio::task::yield_now().await;
                        }
                        std::fs::write("closing", "").unwrap();
                        if stays {
                            std::future::pending::<()>().await;
                        }
                        true
                    });
                    io.send(output("1")).await?;
                    std::fs::write("begun", "").unwrap();
                    if mode.ends_with("-and-waits") {
                        std::future::pending::<()>().await;
                    }
                }
                // The call ends while its connection is being set up, and what ob closes then
                // still sends it, or does not.
                "sent-while-closing" | "sent-while-closing-interrupt" | "unsent-while-closing" => {
                    let sent = std::rc::Rc::new(std::cell::Cell::new(false));
                    let (evidence, sends) = (sent.clone(), mode.starts_with("sent"));
                    let _settle = dispatch_with(false, move || evidence.get());
                    crate::closings::wait_for("notes", async move {
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        sent.set(sends);
                        true
                    });
                    #[cfg(unix)]
                    if mode.ends_with("-interrupt") {
                        // SAFETY: only the isolated fixture process receives this signal.
                        assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0);
                        std::future::pending::<()>().await;
                    }
                    crate::service::expire_invocation();
                    std::future::pending::<()>().await;
                }
                // Nobody said that these are to be waited for.
                "leaves-work" => {
                    let long = std::time::Duration::from_secs(120);
                    tokio::spawn(async move {
                        tokio::time::sleep(long).await;
                        std::fs::write("late", "").unwrap();
                    });
                    tokio::task::spawn_blocking(move || {
                        std::thread::sleep(long);
                        std::fs::write("late", "").unwrap();
                    });
                    io.send(output("1")).await?;
                }
                // The kind gives a task to the caller, who leaves or does not.
                "hands-over" | "hands-over-and-waits" => {
                    io.report_diagnostic(std::sync::Arc::new(Handed));
                    io.send(output("1")).await?;
                    if mode == "hands-over-and-waits" {
                        std::future::pending::<()>().await;
                    }
                }
                // Its connector stops with a task.
                "leaves-a-task" => {
                    for _ in 0..2 {
                        crate::service::leaves_task(&left_task());
                    }
                    return Err(InvocationError::execution_failed());
                }
                // It wants one value and no more, and has work to do.
                "close-and-finish" => {
                    io.next().await;
                    io.close_input();
                    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                    std::fs::write("finished", "").unwrap();
                }
                "take-and-wait" => {
                    std::fs::write("begun", "").unwrap();
                    while io.next().await.is_some() {}
                    std::future::pending::<()>().await;
                }
                #[cfg(unix)]
                "interrupt-before-dispatch" => {
                    // SAFETY: only the isolated fixture process receives this signal.
                    assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0);
                    std::future::pending::<()>().await;
                }
                // An output value of a request that was not reported, and once ob
                // has taken it, the deadline passes, a signal comes or the call fails.
                "output-then-expire" | "output-then-interrupt" | "output-then-fail" => {
                    io.send(output("1")).await?;
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    match mode.as_str() {
                        "output-then-expire" => crate::service::expire_invocation(),
                        "output-then-fail" => return Err(InvocationError::execution_failed()),
                        // SAFETY: only the isolated fixture process receives this signal.
                        #[cfg(unix)]
                        _ => assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0),
                        #[cfg(not(unix))]
                        _ => unreachable!("a mode of Unix"),
                    }
                    std::future::pending::<()>().await;
                }
                "wait" => {
                    dispatch();
                    std::future::pending::<()>().await
                }
                "wait-after-output" => {
                    dispatch();
                    io.send(output("1")).await?;
                    std::future::pending::<()>().await;
                }
                // The deadline leaves a complete response in hand, and Ctrl-C
                // arrives before ob takes its next turn. A signal that ob
                // missed would let the call complete. Or the response in hand
                // asks for context, so the call ends as cancelled.
                "interrupt-after-answer" | "context-after-answer" => {
                    let open = dispatch_open();
                    let passed = std::rc::Rc::new(std::cell::Cell::new(false));
                    let flag = passed.clone();
                    crate::kinds::finish_dispatch_on_deadline(move || flag.set(true));
                    crate::service::expire_invocation();
                    std::future::poll_fn(|_| match passed.get() {
                        true => std::task::Poll::Ready(()),
                        false => std::task::Poll::Pending,
                    })
                    .await;
                    if mode == "context-after-answer" {
                        crate::kinds::dispatch_status(Some(401));
                        crate::service::answered_by_deadline();
                        open(true);
                        return Err(InvocationError::cancelled());
                    }
                    crate::service::answered_by_deadline();
                    // SAFETY: only the isolated fixture process receives this signal.
                    #[cfg(unix)]
                    assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0);
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                }
                // Work that takes a moment to end, as a local program does,
                // when ob drops the call.
                "wait-with-cleanup" => {
                    struct Running;
                    impl Drop for Running {
                        fn drop(&mut self) {
                            std::thread::sleep(std::time::Duration::from_millis(200));
                            std::fs::write("cleaned-up", "").unwrap();
                        }
                    }
                    let _running = Running;
                    dispatch();
                    io.send(output("1")).await?;
                    std::future::pending::<()>().await;
                }
                "challenge-after-input" => {
                    let first = io
                        .next()
                        .await
                        .ok_or_else(InvocationError::execution_failed)?;
                    if needs(&r) {
                        return Err(InvocationError::challenge(challenge()));
                    }
                    io.send(first).await?;
                }
                // A challenge for one secret, after the first input value and
                // once the file `typed` says that more was typed.
                "secret-after-input" => {
                    let first = io
                        .next()
                        .await
                        .ok_or_else(InvocationError::execution_failed)?;
                    let Some(context) = &r.context else {
                        while !std::path::Path::new("typed").exists() {
                            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                        }
                        return Err(challenge_of(serde_json::json!({
                            "message": "Sign in.",
                            "schema": {
                                "type": "object",
                                "properties": {"apiKey": {"type": "string", "writeOnly": true}},
                                "required": ["apiKey"],
                            }
                        })));
                    };
                    let key = context.value().value().get("apiKey").unwrap();
                    assert_eq!(key.as_str().unwrap(), "private-fixture-key");
                    io.send(first).await?;
                }
                // A challenge, after the first input value, that the
                // schema answers whole, so ob answers it unasked and calls
                // again, without a terminal: the call gets the value again.
                "constant-after-input" => {
                    let first = io
                        .next()
                        .await
                        .ok_or_else(InvocationError::execution_failed)?;
                    if r.context.is_none() {
                        return Err(challenge_of(serde_json::json!({
                            "message": "Choose the region.",
                            "schema": {"const": {"region": "eu"}}
                        })));
                    }
                    io.send(first).await?;
                }
                // One declared server, which a challenge offers whenever
                // context names another, as the OpenAPI kinds do of a
                // server.url that names none (OA31-089).
                "one-server" => {
                    let url = r.context.as_ref().and_then(|c| {
                        let url = c.value().value().get("server")?.get("url")?;
                        url.as_str().map(Cow::into_owned)
                    });
                    if url.as_deref() != Some("https://a.test") {
                        return Err(challenge_of(serde_json::json!({
                            "message": "Choose the operation server to send the request to.",
                            "schema": {"type": "object", "properties": {"server": {
                                "type": "object",
                                "properties": {"url": {"const": "https://a.test"}},
                                "required": ["url"]
                            }}, "required": ["server"]}
                        })));
                    }
                    io.send(output(r#""https://a.test""#)).await?;
                }
                "late-refusal" => {
                    io.send(output("1")).await?;
                    return Err(InvocationError::new(
                        "ERR_REFUSED",
                        Some(output(r#"{"reason":"closed"}"#)),
                    )
                    .unwrap());
                }
                "invalid-output" => {
                    io.send(output("1")).await?;
                    io.send(output("false")).await?;
                }
                "discard-input" => {
                    io.next()
                        .await
                        .ok_or_else(InvocationError::execution_failed)?;
                    io.send(output("1")).await?;
                }
                "close" => {
                    io.close_input();
                    // Allow the caller to receive the notification while the exchange is open.
                    tokio::task::yield_now().await;
                    io.send(output("1")).await?;
                }
                "fail" => return Err(InvocationError::execution_failed()),
                // All of its input as one list, once that has ended.
                "gather" => {
                    let mut all = Vec::new();
                    while let Some(value) = io.next().await {
                        all.push(value.text().into_owned());
                    }
                    std::fs::write("gathered", "").unwrap();
                    // It can be longer than any one of them.
                    let mut limits = openbindings::JsonLimits::default();
                    limits.max_bytes = usize::MAX;
                    let all = format!("[{}]", all.join(",")).into_bytes();
                    let all = JsonValue::parse_owned_with_limits(all, limits).unwrap();
                    io.send(all).await?;
                }
                // Failures whose errors carry nothing: what the kind's
                // transport recorded says what happened.
                "unsent" => {
                    self.record(vec![hop("https://api.test", None, &[])]);
                    return Err(InvocationError::execution_failed());
                }
                "attempt-timeout" => {
                    let mut attempt = hop("https://api.test", None, &[]);
                    attempt.dispatched = true;
                    attempt.failure = None;
                    attempt.bound = Some(crate::kinds::Bound::Answer(
                        std::time::Duration::from_secs(1),
                    ));
                    self.record(vec![attempt]);
                    dispatch_of(true)(true);
                    return Err(InvocationError::cancelled());
                }
                "answered" => {
                    self.record(vec![hop("https://api.test", Some(404), &[])]);
                    return Err(InvocationError::new("fixture.status", None).unwrap());
                }
                // A response the kind gives ob the diagnostics of, as the
                // OpenAPI kinds do (OA31-134): kept masked, a control
                // character left for ob's message to escape.
                "diagnosed" => {
                    self.record(vec![hop("https://api.test", Some(429), &[])]);
                    let shown = |text: &str| Shown::of(text.as_bytes(), &[], 1024).unwrap();
                    self.1.borrow_mut().diagnosed = Some(Box::new(Diagnosed {
                        origin: "https://api.test".into(),
                        status: 429,
                        reason: None,
                        failed: false,
                        retry_after: Some(shown("7")),
                        content: Some(Content::Text(shown(
                            "{\"title\":\"Slow down\",\n \"token\":\"<masked>\",\"bell\":\"\u{7}\"}",
                        ))),
                        proxy: None,
                    }));
                    return Err(InvocationError::new("fixture.status", None).unwrap());
                }
                "redirected-unsent" => {
                    self.record(vec![
                        hop("https://api.test", Some(307), &[]),
                        hop("https://b.test", None, &[]),
                    ]);
                    return Err(InvocationError::execution_failed());
                }
                // A server that answers 401 to any key but "good", so the
                // kind asks for context again, as the OpenAPI kind does.
                // Or, for one, a server that is gone by then.
                "rejected" | "rejected-unsent" => {
                    let key = r.context.as_ref().and_then(|c| {
                        let key = c.value().value().get("apiKey")?;
                        key.as_str().map(Cow::into_owned)
                    });
                    let carried: &[_] = if key.is_some() {
                        &[("api_key", "/apiKey")]
                    } else {
                        &[]
                    };
                    if key.as_deref() == Some("good") {
                        if mode == "rejected-unsent" {
                            self.record(vec![hop("https://api.test", None, carried)]);
                            return Err(InvocationError::execution_failed());
                        }
                        self.record(vec![hop("https://api.test", Some(200), carried)]);
                        io.send(output(r#""ok""#)).await?;
                        return Ok(());
                    }
                    self.record(vec![hop("https://api.test", Some(401), carried)]);
                    return Err(InvocationError::challenge(challenge()));
                }
                // A refusal that carries nothing: the kind says why through
                // ob's hook, once it has read the call's input.
                "refused-quietly" => {
                    let words = match io.next().await {
                        Some(value) => format!("the fixture does not take {}", value.text()),
                        None => "the fixture takes one value".to_owned(),
                    };
                    if io.next().await.is_some() {
                        return Err(InvocationError::refused());
                    }
                    io.report_diagnostic(std::sync::Arc::new(std::io::Error::other(words)));
                    return Err(InvocationError::refused());
                }
                // A kind's own code with its message as the data, as the
                // built-in kind reports a request that did not complete.
                "kind-failure" => {
                    return Err(InvocationError::new(
                        "fixture.http",
                        Some(JsonValue::string("The request did not complete.").unwrap()),
                    )
                    .unwrap());
                }
                // The kind knows the call was not sent, so nothing took effect.
                "refused-before-sending" => {
                    return Err(InvocationError::new(
                        "ERR_REFUSED",
                        Some(
                            JsonValue::string("The connection to api.test:443 was refused.")
                                .unwrap(),
                        ),
                    )
                    .unwrap());
                }
                // Challenges whose schema names members by title: an object
                // of one member with a title, as the built-in kind sends, and
                // a member with a title and description of its own.
                // Challenges ob cannot walk member by member as it can the
                // kinds': a member declared beside an alternative and
                // inside it (I02), alternatives only one of which has a
                // title (I04), and a constant object (I03). The call
                // outputs the names of the members it was given.
                "overlap" | "partly-titled" | "constant" => {
                    let given = r.context.as_ref().map(|c| {
                        let names: Vec<_> = (c.value().value().view().members().unwrap())
                            .map(|m| m.name.as_str().unwrap())
                            .collect();
                        names
                    });
                    let Some(names) = given else {
                        let schema = match mode.as_str() {
                            "overlap" => {
                                r#"{"type":"object","properties":{"token":{"type":"string","description":"The token alone."}},"required":["token"],"oneOf":[{"title":"Token","properties":{"token":{"writeOnly":true}},"required":["token"]}]}"#
                            }
                            "partly-titled" => {
                                r#"{"oneOf":[{"title":"API key","type":"object","properties":{"apiKey":{"type":"string","writeOnly":true}},"required":["apiKey"]},{"type":"object","properties":{"token":{"type":"string","writeOnly":true}},"required":["token"]}]}"#
                            }
                            _ => r#"{"const":{"region":"eu"}}"#,
                        };
                        return Err(challenge_of(serde_json::json!({
                            "message": "Sign in.",
                            "schema": serde_json::from_str::<serde_json::Value>(schema).unwrap()
                        })));
                    };
                    io.send(output(&serde_json::to_string(&names).unwrap()))
                        .await?;
                }
                "titled" | "titled-members" => {
                    let Some(context) = &r.context else {
                        let schema = if mode == "titled" {
                            r#"{"type":"object","title":"Access token","properties":{"bearerAuth":{"type":"string","writeOnly":true}},"required":["bearerAuth"]}"#
                        } else {
                            r#"{"type":"object","title":"Sign in","properties":{"token":{"type":"string","writeOnly":true,"title":"Personal token","description":"The token alone, without the Bearer prefix."},"region":{"type":"string"}},"required":["token","region"]}"#
                        };
                        return Err(InvocationError::challenge(
                            ContextChallenge::try_from(output(&format!(
                                r#"{{"message":"Sign in to the service.","schema":{schema}}}"#
                            )))
                            .unwrap(),
                        ));
                    };
                    let keys: Vec<_> = context
                        .value()
                        .value()
                        .view()
                        .members()
                        .unwrap()
                        .map(|m| m.name.as_str().unwrap())
                        .collect();
                    io.send(output(&serde_json::to_string(&keys).unwrap()))
                        .await?;
                }
                "cancelled" => return Err(InvocationError::cancelled()),
                "context-keys" => {
                    let keys: Vec<_> = r
                        .context
                        .iter()
                        .flat_map(|c| {
                            c.value()
                                .value()
                                .view()
                                .members()
                                .unwrap()
                                .map(|m| m.name.as_str().unwrap())
                        })
                        .collect();
                    io.send(output(&serde_json::to_string(&keys).unwrap()))
                        .await?;
                }
                _ if matches!(self.0, KIND | RECORDED_KIND) => tasks(&r, io).await?,
                _ => {
                    dispatch();
                    while let Some(v) = io.next().await {
                        io.send(v).await?;
                    }
                }
            }
            Ok(())
        })
    }
}
fn dispatch() {
    dispatch_open()(true);
}

/// A request on its way, until the result is given what became of it.
fn dispatch_open() -> impl FnOnce(bool) {
    dispatch_of(false)
}
fn dispatch_of(safe: bool) -> impl FnOnce(bool) {
    dispatch_with(safe, || true)
}
fn dispatch_with(safe: bool, sent: impl FnOnce() -> bool + 'static) -> impl FnOnce(bool) {
    let request = crate::kinds::MaskedRequest {
        full: "POST /".into(),
        preview: None,
        without_query: None,
    };
    crate::kinds::dispatch_started("https://service.test", &request, safe, None, sent)
}

/// A binding whose data is `secured:<alternatives>[@<origin>]` or
/// `servers:<alternatives>` stands for an HTTP operation as the OpenAPI
/// kinds call one, and its challenges are shaped as the kind adapter's:
/// `server`, then an exact `security` set, then `credentials` keyed by
/// canonical origin and scheme name. Alternatives are `|`-separated, each
/// a `+`-joined set of scheme names, empty for the anonymous one; a scheme
/// named `basic` takes a user name and password, one named `oauth` an
/// access token with the context interface's `oauth2` annotation. A
/// `servers:` binding's operation has two declared servers, each offered
/// as a branch titled by its URL, the first with a description, and admits
/// a base URL of the caller's own; any other is sent to its `@origin`, or
/// to https://api.test. Its server accepts a credential that starts with
/// "good" (a password, for `basic`) and answers 401 to any other, and to a
/// request that carries none.
struct Secured {
    alternatives: Vec<Vec<String>>,
    origin: String,
    servers: bool,
}
const DECLARED: [&str; 2] = ["https://a.test", "https://b.test"];
/// The kinds' challenge messages, each followed by the destination origin.
const MISSING: &str = "Supply the credentials of one of the operation's security alternatives for ";
const SELECT: &str = "The operation offers several security alternatives; choose one for ";
const UNMATCHED: &str = "The supplied security set holds 1 name this operation has no usable login for, and names no usable security alternative for ";
const CHOSEN: &str = "Supply the credentials of the chosen security alternative for ";
const REJECTED: &str = "The request was not authorized; supply the credentials of one of the operation's security alternatives for ";
impl Secured {
    fn of(req: &BindingRequest) -> Option<Self> {
        let mode = behavior(req);
        let (servers, rest) = match mode.strip_prefix("servers:") {
            Some(rest) => (true, rest),
            None => (false, mode.strip_prefix("secured:")?),
        };
        let (alternatives, origin) = rest.split_once('@').unwrap_or((rest, "https://api.test"));
        Some(Self {
            alternatives: alternatives
                .split('|')
                .map(|a| {
                    a.split('+')
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .collect(),
            origin: origin.to_owned(),
            servers,
        })
    }
    /// Where the request goes and the server fields that decided it, or the
    /// kinds' server challenge or refusal.
    fn destination(
        &self,
        context: &serde_json::Value,
    ) -> Result<(String, Option<serde_json::Value>), InvocationError> {
        if !self.servers {
            return Ok((self.origin.clone(), None));
        }
        let server = context.get("server").and_then(serde_json::Value::as_object);
        let url = server.and_then(|s| s.get("url")?.as_str());
        let base = server.and_then(|s| s.get("baseUrl")?.as_str());
        match (url, base) {
            // A base URL replaces the effective servers, so nothing else may
            // elect one (context-server-invalid).
            (Some(_), Some(_)) => Err(InvocationError::refused()),
            (None, Some(base)) => {
                let rest = base.split_once("://").map_or("", |(_, rest)| rest);
                let host = rest.split('/').next().unwrap_or(rest);
                let origin = format!("{}://{host}", base.split("://").next().unwrap_or(""));
                Ok((origin, Some(serde_json::json!({ "baseUrl": base }))))
            }
            (Some(url), None) if DECLARED.contains(&url) => {
                Ok((url.to_owned(), Some(serde_json::json!({ "url": url }))))
            }
            _ => Err(challenge_of(serde_json::json!({
                "message": "Choose the operation server to send the request to.",
                "schema": {"type": "object", "properties": {"server": {"oneOf": [
                    {"title": DECLARED[0], "description": "The production server", "type": "object", "properties": {"url": {"type": "string", "enum": [DECLARED[0]]}}, "required": ["url"], "additionalProperties": false},
                    {"title": DECLARED[1], "type": "object", "properties": {"url": {"type": "string", "enum": [DECLARED[1]]}}, "required": ["url"], "additionalProperties": false},
                    {"title": "A base URL of the caller's own", "type": "object", "properties": {"baseUrl": {"type": "string", "format": "uri", "description": "An absolute http or https URL with no userinfo, query or fragment; it replaces the operation's servers."}}, "required": ["baseUrl"], "additionalProperties": false}
                ]}}, "required": ["server"]}
            }))),
        }
    }
    /// The alternative a request is sent under, or the kinds' challenge or
    /// refusal instead (adapter `security::select`).
    fn select(
        &self,
        context: &serde_json::Value,
        origin: &str,
        server: Option<&serde_json::Value>,
    ) -> Result<Vec<String>, InvocationError> {
        let entry = context.get("credentials").and_then(|c| c.get(origin));
        let held = |name: &str| entry.and_then(|e| e.get(name));
        for name in self.alternatives.iter().flatten() {
            if held(name).is_some_and(|v| !in_form(name, v)) {
                return Err(InvocationError::refused());
            }
        }
        let offer = |message: &str| self.challenge(message, server, &self.alternatives, origin);
        let chosen = match context.get("security") {
            Some(serde_json::Value::Array(set)) => {
                let mut set: Vec<_> = set.iter().filter_map(serde_json::Value::as_str).collect();
                set.sort();
                self.alternatives
                    .iter()
                    .find(|a| {
                        let mut names: Vec<_> = a.iter().map(String::as_str).collect();
                        names.sort();
                        names == set
                    })
                    .ok_or_else(|| offer(UNMATCHED))?
            }
            Some(_) => return Err(InvocationError::refused()),
            None => {
                // A credential is no choice: it settles only an operation
                // with one alternative that needs any, and holding part of
                // one never means a call without credentials.
                let logins: Vec<_> = self.alternatives.iter().filter(|a| !a.is_empty()).collect();
                let whole = |a: &&Vec<String>| a.iter().all(|n| held(n).is_some());
                let configured = logins.iter().any(|a| a.iter().any(|n| held(n).is_some()));
                match (&logins[..], self.alternatives.iter().find(|a| a.is_empty())) {
                    ([one], _) if whole(one) => one,
                    (_, Some(anonymous)) if !configured => anonymous,
                    _ if logins.iter().any(whole) => return Err(offer(SELECT)),
                    _ => return Err(offer(MISSING)),
                }
            }
        };
        if !chosen.iter().all(|n| held(n).is_some()) {
            return Err(self.challenge(CHOSEN, server, std::slice::from_ref(chosen), origin));
        }
        Ok(chosen.clone())
    }
    /// A challenge shaped as the kind adapter's (`challenge::Challenge`),
    /// written as text, as the adapter writes it, so its members keep the
    /// adapter's order.
    fn challenge(
        &self,
        message: &str,
        server: Option<&serde_json::Value>,
        alternatives: &[Vec<String>],
        origin: &str,
    ) -> InvocationError {
        let branch = |names: &Vec<String>, server: Option<&serde_json::Value>| {
            let mut properties = vec![];
            let mut required = vec!["security"];
            if let Some(server) = server {
                properties.push(format!(r#""server":{{"const":{server}}}"#));
                required.insert(0, "server");
            }
            properties.push(if names.is_empty() {
                r#""security":{"const":[]}"#.to_owned()
            } else {
                format!(
                    r#""security":{{"type":"array","uniqueItems":true,"minItems":{n},"maxItems":{n},"items":{{"enum":{}}}}}"#,
                    text(names),
                    n = names.len()
                )
            });
            if !names.is_empty() {
                let schemes: Vec<_> = (names.iter())
                    .map(|n| format!("{}:{}", text(n), secret(n)))
                    .collect();
                properties.push(format!(
                    r#""credentials":{{"type":"object","properties":{{{o}:{{"type":"object","properties":{{{}}},"required":{}}}}},"required":[{o}]}}"#,
                    schemes.join(","),
                    text(names),
                    o = text(origin)
                ));
                required.push("credentials");
            }
            let title = if names.is_empty() {
                "No credentials".to_owned()
            } else {
                names.join(" and ")
            };
            format!(
                r#"{{"title":{},"type":"object","properties":{{{}}},"required":{}}}"#,
                text(&title),
                properties.join(","),
                text(&required)
            )
        };
        let schema = match alternatives {
            [one] => branch(one, server),
            many => {
                let branches: Vec<_> = many.iter().map(|a| branch(a, None)).collect();
                let branches = branches.join(",");
                match server {
                    Some(server) => format!(
                        r#"{{"type":"object","properties":{{"server":{{"const":{server}}}}},"required":["server"],"oneOf":[{branches}]}}"#
                    ),
                    None => format!(r#"{{"oneOf":[{branches}]}}"#),
                }
            }
        };
        let message = text(&format!("{message}{origin}."));
        InvocationError::challenge(
            ContextChallenge::try_from(output(&format!(
                r#"{{"message":{message},"schema":{schema}}}"#
            )))
            .unwrap(),
        )
    }
}
/// A value written as JSON text.
fn text<T: serde::Serialize + ?Sized>(value: &T) -> String {
    serde_json::to_string(value).unwrap()
}
/// What a scheme's credential is, as the kind adapter describes it.
fn secret(name: &str) -> &'static str {
    match name {
        "basic" => {
            r#"{"type":"object","properties":{"username":{"type":"string","writeOnly":true},"password":{"type":"string","writeOnly":true}},"required":["username","password"],"additionalProperties":false,"description":"A user name and password, sent in the Authorization header as HTTP Basic."}"#
        }
        "loopbackOauth" => {
            r#"{"type":"string","writeOnly":true,"oauth2":{"authorizationUrl":"http://127.0.0.1/authorize","tokenUrl":"http://127.0.0.1/token"}}"#
        }
        "tokenOnly" => {
            r#"{"type":"string","writeOnly":true,"oauth2":{"tokenUrl":"https://auth.test/token?private-query"}}"#
        }
        "remoteHttp" => {
            r#"{"type":"string","writeOnly":true,"oauth2":{"authorizationUrl":"http://auth.test/authorize"}}"#
        }
        "authorizeOnly" => {
            r#"{"type":"string","writeOnly":true,"oauth2":{"authorizationUrl":"https://auth.test/authorize"}}"#
        }
        "authorizeMetadata" => {
            r#"{"type":"string","writeOnly":true,"oauth2":{"authorizationUrl":"https://auth.test/authorize","metadataUrl":"https://auth.test/.well-known/oauth-authorization-server"}}"#
        }
        "oauth" => {
            r#"{"type":"string","writeOnly":true,"description":"A bearer token, sent in the Authorization header.","oauth2":{"authorizationUrl":"https://auth.test/authorize","tokenUrl":"https://auth.test/token","scopes":{}}}"#
        }
        "bearer" => {
            r#"{"type":"string","writeOnly":true,"description":"A bearer token, sent in the Authorization header."}"#
        }
        _ => {
            r#"{"type":"string","writeOnly":true,"description":"An API key, sent in the header the scheme declares."}"#
        }
    }
}
/// Whether a credential is in its scheme's form: `{username, password}`
/// for HTTP Basic, a string otherwise.
fn in_form(name: &str, value: &serde_json::Value) -> bool {
    match name {
        "basic" => value.as_object().is_some_and(|o| {
            o.len() == 2
                && ["username", "password"]
                    .iter()
                    .all(|m| o.get(*m).is_some_and(serde_json::Value::is_string))
        }),
        _ => value.is_string(),
    }
}
fn challenge_of(value: serde_json::Value) -> InvocationError {
    InvocationError::challenge(ContextChallenge::try_from(output(&value.to_string())).unwrap())
}
fn context_of(req: &BindingRequest) -> serde_json::Value {
    req.context.as_ref().map_or(serde_json::json!({}), |c| {
        serde_json::from_str(&c.value().value().text()).unwrap()
    })
}
impl Fixture {
    /// What a `secured:` or `servers:` binding's preflight predicts.
    fn secured_preflight(
        &self,
        secured: &Secured,
        req: &BindingRequest,
    ) -> Result<Option<ContextChallenge>, InvocationError> {
        let context = context_of(req);
        let chosen = secured
            .destination(&context)
            .and_then(|(origin, server)| secured.select(&context, &origin, server.as_ref()));
        match chosen {
            Ok(_) => Ok(None),
            Err(e) => match e.context_required() {
                Some(challenge) => Ok(Some(challenge)),
                None => Err(e),
            },
        }
    }
    /// A `secured:` or `servers:` binding's call: its request, recorded as
    /// the kind's transport records it, and the one value it outputs, which
    /// says where it went, under which alternative, and what context it was
    /// given: its members, and the schemes it holds for each origin.
    fn secured(
        &self,
        secured: &Secured,
        req: &BindingRequest,
    ) -> Result<JsonValue, InvocationError> {
        let context = context_of(req);
        let (origin, server) = secured.destination(&context)?;
        let chosen = secured.select(&context, &origin, server.as_ref())?;
        let held = |name: &str| context["credentials"][origin.as_str()].get(name).cloned();
        let accepted = !chosen.is_empty()
            && chosen.iter().all(|name| {
                let value = held(name).unwrap_or_default();
                let value = if name == "basic" {
                    &value["password"]
                } else {
                    &value
                };
                value.as_str().is_some_and(|v| v.starts_with("good"))
            });
        let carried: Vec<&str> = chosen.iter().map(String::as_str).collect();
        // The server's log of the requests it was sent, one line each: the
        // origin, the schemes whose credentials the request carried, or -,
        // and the status it answered with.
        let sent = if carried.is_empty() {
            "-".to_owned()
        } else {
            carried.join("+")
        };
        let status = if accepted { 200 } else { 401 };
        let mut log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("requests")
            .unwrap();
        std::io::Write::write_all(&mut log, format!("{origin} {sent} {status}\n").as_bytes())
            .unwrap();
        let at = |scheme: &str| format!("/credentials/{}/{scheme}", origin.replace('/', "~1"));
        let held: Vec<_> = carried.iter().map(|scheme| (*scheme, at(scheme))).collect();
        let carried: Vec<_> = held.iter().map(|(s, at)| (*s, at.as_str())).collect();
        if !accepted {
            let mut rejected = hop(&origin, Some(401), &carried);
            // Model a transport that cannot trace every sent value back to context.
            if self.0 == REJECTION_KIND && req.binding == "partial" {
                rejected.credentials[1].context = None;
            }
            self.record(vec![rejected]);
            let offered: Vec<_> = (secured.alternatives.iter())
                .filter(|a| !a.is_empty())
                .filter(|a| {
                    !(self.0 == REJECTION_KIND && req.binding == "unoffered" && **a == chosen)
                })
                .cloned()
                .collect();
            return Err(secured.challenge(REJECTED, server.as_ref(), &offered, &origin));
        }
        self.record(vec![hop(&origin, Some(200), &carried)]);
        let mut members: Vec<_> = context.as_object().unwrap().keys().cloned().collect();
        members.sort();
        let credentials: serde_json::Map<_, _> = (context.get("credentials"))
            .and_then(serde_json::Value::as_object)
            .into_iter()
            .flatten()
            .map(|(origin, schemes)| {
                let mut names: Vec<_> = schemes
                    .as_object()
                    .map_or(vec![], |s| s.keys().cloned().collect());
                names.sort();
                (origin.clone(), serde_json::json!(names))
            })
            .collect();
        Ok(output(
            &serde_json::json!({"origin": origin, "security": chosen, "received": {"members": members, "credentials": credentials}})
                .to_string(),
        ))
    }
}
async fn tasks(r: &BindingRequest, mut io: ProviderIo) -> Result<(), InvocationError> {
    let b = r.interface.binding(&r.binding).unwrap();
    if b.data().is_some_and(|d| {
        d.get("target").and_then(|v| v.as_str()).as_deref() == Some("#/paths/~1tasks/get")
    }) {
        let saved = std::fs::read_to_string("fixture-tasks").unwrap_or_default();
        let mut rows = vec![r#"{"id":"t_1","title":"Plan the release","done":false}"#];
        rows.extend(saved.lines());
        io.send(output(&format!("[{}]", rows.join(",")))).await?;
        return Ok(());
    }
    let Some(v) = io.next().await else {
        return Err(InvocationError::refused());
    };
    let title = v.get("title").and_then(|v| v.as_str()).unwrap_or_default();
    if title.is_empty() {
        io.send(output(r#"{"problem":"title must not be empty"}"#))
            .await?;
        return Ok(());
    }
    let previous = std::fs::read_to_string("fixture-tasks").unwrap_or_default();
    let id = previous.lines().count() + 2;
    let row = format!(
        r#"{{"id":"t_{id}","title":{},"done":false}}"#,
        serde_json::to_string(&*title).unwrap()
    );
    std::fs::write("fixture-tasks", format!("{previous}{row}\n")).unwrap();
    io.send(output(&row)).await
}
