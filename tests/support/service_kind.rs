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
    future::{Future, Ready, ready},
    pin::Pin,
};

pub(crate) enum Origin<'a> {
    BuiltIn,
    Delegate(&'a str),
}
pub(crate) struct Registry(Vec<Provider>);
pub(crate) struct Provider(&'static str);
pub(crate) fn registry() -> Registry {
    Registry(
        [
            "example.openapi@1",
            "example.mcp@1",
            "fixture.echo",
            "fixture.exec",
            "fixture.delegate",
        ]
        .into_iter()
        .map(Provider)
        .collect(),
    )
}
impl Registry {
    pub fn get(&self, kind: &str) -> Option<&Provider> {
        self.iter().find(|p| p.kind() == kind)
    }
    pub fn iter(&self) -> impl Iterator<Item = &Provider> {
        self.0.iter()
    }
}
impl Provider {
    pub fn kind(&self) -> &str {
        self.0
    }
    pub fn origin(&self) -> Origin<'_> {
        if matches!(self.0, "example.mcp@1" | "fixture.delegate") {
            Origin::Delegate("d_91c2")
        } else {
            Origin::BuiltIn
        }
    }
    pub fn descriptor(&self) -> &impl KindDescriptor<Error = ()> {
        self
    }
    pub fn puller(&self) -> Option<&impl openbindings_source_pull::SourcePuller<Error = ()>> {
        None::<&Provider>
    }
    pub fn invoker(&self) -> Option<&impl BindingInvoker> {
        Some(self)
    }
}
impl KindDescriptor for Provider {
    type Error = ();
    type List<'a> = Ready<Result<Vec<KindSummary>, ()>>;
    type Describe<'a> = Ready<Result<KindDescription, ()>>;
    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        ready(Ok(vec![]))
    }
    fn handle_describe_kind(
        &self,
        _: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        let text = serde_json::json!({"kind":self.0,"supports":[openbindings_invocation::INVOKE_BINDING],"description":"Fixture service","invoke":{"description":"Runs the executable named by this source.","executes": self.0=="fixture.exec"}}).to_string();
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
fn output(text: &str) -> JsonValue {
    JsonValue::parse(text).unwrap()
}
fn behavior(req: &BindingRequest) -> String {
    req.interface
        .binding(&req.binding)
        .unwrap()
        .data()
        .and_then(|v| v.view().as_str().map(str::to_owned))
        .unwrap_or_default()
}
fn needs(req: &BindingRequest) -> bool {
    !req.context.as_ref().is_some_and(|c| {
        c.value().value().get("apiKey").is_some() || c.value().value().get("accessToken").is_some()
    })
}
impl BindingInvoker for Provider {
    type Invoke<'a> = Pin<Box<dyn Future<Output = Result<(), InvocationError>> + 'a>>;
    type Preflight<'a> = Ready<Result<Option<ContextChallenge>, InvocationError>>;
    fn handle_preflight(&self, r: BindingRequest, _: CancellationToken) -> Self::Preflight<'_> {
        let mode = behavior(&r);
        let outcome = match mode.as_str() {
            "preflight-error" => Err(InvocationError::execution_failed()),
            "preflight-cancelled" => Err(InvocationError::cancelled()),
            "preflight-refused" => Err(InvocationError::refused()),
            _ if self.0 == "example.openapi@1" || mode == "challenge" => {
                Ok(needs(&r).then(challenge))
            }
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
            let mode = behavior(&r);
            if (self.0 == "example.openapi@1"
                || matches!(mode.as_str(), "challenge" | "late-challenge"))
                && needs(&r)
            {
                return Err(InvocationError::challenge(challenge()));
            }
            if let Origin::Delegate(_) = self.origin()
                && mode != "late-challenge"
            {
                assert!(r.context.is_none(), "delegate received host context");
            }
            match mode.as_str() {
                "wait" => std::future::pending::<()>().await,
                "wait-after-output" => {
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
                "close" => {
                    io.close_input();
                    // Allow the caller to receive the notification while the exchange is open.
                    tokio::task::yield_now().await;
                    io.send(output("1")).await?;
                }
                "fail" => return Err(InvocationError::execution_failed()),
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
                _ if self.0.starts_with("example.") => tasks(&r, io).await?,
                _ => {
                    while let Some(v) = io.next().await {
                        io.send(v).await?;
                    }
                }
            }
            Ok(())
        })
    }
}
async fn tasks(r: &BindingRequest, mut io: ProviderIo) -> Result<(), InvocationError> {
    let b = r.interface.binding(&r.binding).unwrap();
    if b.data()
        .is_some_and(|d| d.get("target").and_then(|v| v.as_str()) == Some("#/paths/~1tasks/get"))
    {
        let saved = std::fs::read_to_string("fixture-tasks").unwrap_or_default();
        let mut rows = vec![r#"{"id":"t_1","title":"Plan the release","done":false}"#];
        rows.extend(saved.lines());
        io.send(output(&format!("[{}]", rows.join(",")))).await?;
        return Ok(());
    }
    let Some(v) = io.next().await else {
        return Err(InvocationError::refused());
    };
    let title = v.get("title").and_then(|v| v.as_str()).unwrap_or("");
    if title.is_empty() {
        io.send(output(r#"{"problem":"title must not be empty"}"#))
            .await?;
        return Ok(());
    }
    let previous = std::fs::read_to_string("fixture-tasks").unwrap_or_default();
    let id = previous.lines().count() + 2;
    let row = format!(
        r#"{{"id":"t_{id}","title":{},"done":false}}"#,
        serde_json::to_string(title).unwrap()
    );
    std::fs::write("fixture-tasks", format!("{previous}{row}\n")).unwrap();
    io.send(output(&row)).await
}

impl openbindings_source_pull::SourcePuller for Provider {
    type Error = ();
    type Pull<'a> = Ready<
        Result<openbindings_source_pull::PullResult, openbindings_source_pull::PullFailure<()>>,
    >;
    fn handle_pull_source(
        &self,
        _: openbindings_source_pull::PullRequest,
        _: CancellationToken,
    ) -> Self::Pull<'_> {
        ready(Err(openbindings_source_pull::PullFailure::Operational(())))
    }
}
