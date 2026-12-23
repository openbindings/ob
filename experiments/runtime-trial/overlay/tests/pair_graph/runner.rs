//! PD-8 trial, not an API: runs a binding of `pair.obi.json`'s invented kind.
//! It names no step, dependency, operation or member of any document. What it
//! reads, and all it reads:
//!
//! - `steps`, in listed order, each with an `id`, a `call` that names a declared
//!   dependency, and an `input` whose members are references;
//! - a reference, `<id>#<JSON Pointer>`, into the input or an earlier answer;
//! - `output`, one reference.
//!
//! Any other member is refused. The steps' forms and links are checked before the
//! first call, but a reference only when it is due. Schemas are not checked, and
//! no context or cancellation is passed on.
use openbindings::{ConformantDocument, Dependency, JsonValue};
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CanActOnKind, CancellationToken, ContextChallenge,
    DefaultOperationInvoker, InvocationError, OperationRequest, OutputEvent, ProviderIo,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::{Future, Ready, ready},
    pin::Pin,
};

pub const GRAPH_KIND: &str = "example.pair-graph-illustration@1";
/// The graph is not in the forms above. Nothing was called.
pub const UNREADABLE: &str = "trial.unreadable";
/// The host links nothing to a declared dependency. Nothing was called.
pub const UNLINKED: &str = "trial.unlinked";
/// A reference finds nothing. Earlier steps were called.
pub const MISSING: &str = "trial.missing";
/// A step's call was made and gave no answer. Its own end is in the data.
pub const FAILED: &str = "trial.failed";

/// The host's choice of who serves a dependency on the operation `contract`.
pub struct Link<L> {
    pub contract: &'static str,
    pub document: ConformantDocument,
    pub operation: &'static str,
    pub provider: L,
}

impl<L> Link<L> {
    /// Whether it is for the dependency's operation, by a kind that it accepts.
    fn serves(&self, dependency: &Dependency) -> bool {
        let operation = self.document.operation(self.operation);
        let mut bindings = operation.into_iter().flat_map(|found| found.bindings());
        dependency.operation_key() == self.contract
            && bindings.any(|binding| dependency.accepts_kind(&binding.source().kind()))
    }
}

pub struct Runner<L> {
    pub links: Vec<Link<L>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Graph {
    steps: Vec<Step>,
    output: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    id: String,
    call: String,
    input: BTreeMap<String, String>,
}

impl<L: BindingInvoker + CanActOnKind> Runner<L> {
    async fn follow(
        &self,
        interface: &ConformantDocument,
        data: Value,
        input: Value,
    ) -> Result<Value, InvocationError> {
        let graph: Graph = serde_json::from_value(data)
            .map_err(|why| stop(UNREADABLE, json!({"why": why.to_string()})))?;
        let mut ids = BTreeSet::from(["input"]);
        let mut links = Vec::new();
        for step in &graph.steps {
            if !ids.insert(step.id.as_str()) {
                return Err(stop(UNREADABLE, json!({"repeated": step.id})));
            }
            let dependency = interface
                .dependency(&step.call)
                .ok_or_else(|| stop(UNREADABLE, json!({"undeclared": step.call})))?;
            let link = self.links.iter().find(|link| link.serves(&dependency));
            let unlinked = || stop(UNLINKED, json!({"step": step.id, "dependency": step.call}));
            links.push(link.ok_or_else(unlinked)?);
        }

        let mut known = BTreeMap::from([("input", input)]);
        for (step, link) in graph.steps.iter().zip(links) {
            let mut given = Map::new();
            for (name, reference) in &step.input {
                given.insert(name.clone(), find(reference, &known)?);
            }
            let document = link.document.clone();
            let ran = invoke(&link.provider, document, link.operation, &given.into()).await;
            let why = match ran.end {
                End::Answer(answer) => {
                    known.insert(step.id.as_str(), answer);
                    continue;
                }
                End::Stop { code, data } => json!({"code": code, "data": data}),
                End::Malformed(why) => json!({"malformed": why}),
            };
            let data = json!({"step": step.id, "dependency": step.call, "call": why});
            return Err(stop(FAILED, data));
        }
        find(&graph.output, &known)
    }
}

fn find(reference: &str, known: &BTreeMap<&str, Value>) -> Result<Value, InvocationError> {
    let found = reference
        .split_once('#')
        .and_then(|(from, pointer)| known.get(from)?.pointer(pointer).cloned());
    found.ok_or_else(|| stop(MISSING, json!({"reference": reference})))
}

fn stop(code: &'static str, data: Value) -> InvocationError {
    InvocationError::new(code, Some(exact(&data))).unwrap()
}

impl<L> CanActOnKind for Runner<L> {
    fn can_act_on(&self, kind: &str) -> bool {
        kind == GRAPH_KIND
    }
}

impl<L: BindingInvoker + CanActOnKind> BindingInvoker for Runner<L> {
    type Invoke<'a>
        = Pin<Box<dyn Future<Output = Result<(), InvocationError>> + 'a>>
    where
        Self: 'a;
    type Preflight<'a>
        = Ready<Result<Option<ContextChallenge>, InvocationError>>
    where
        Self: 'a;

    fn handle_invoke<'a>(
        &'a self,
        request: BindingRequest,
        mut io: ProviderIo,
        _: CancellationToken,
    ) -> Self::Invoke<'a> {
        Box::pin(async move {
            let binding = request
                .interface
                .binding(&request.binding)
                .ok_or_else(InvocationError::binding_not_found)?;
            let data = plain(&binding.data().ok_or_else(InvocationError::refused)?);
            let input = plain(&io.next().await.ok_or_else(InvocationError::refused)?);
            if io.next().await.is_some() {
                return Err(InvocationError::refused());
            }
            let output = self.follow(&request.interface, data, input).await?;
            io.send(exact(&output)).await
        })
    }

    fn handle_preflight<'a>(
        &'a self,
        _: BindingRequest,
        _: CancellationToken,
    ) -> Self::Preflight<'a> {
        ready(Ok(None))
    }
}

/// How one invocation ended, as its caller sees it.
#[derive(Debug, PartialEq)]
pub enum End {
    /// One output and a completion.
    Answer(Value),
    /// An error, from the provider or from the SDK.
    Stop { code: String, data: Option<Value> },
    /// Neither of these: it never started, or gave some other set of frames.
    Malformed(String),
}

#[derive(Debug)]
pub struct Ran {
    /// The bindings that the SDK's frames named.
    pub bindings: Vec<String>,
    pub end: End,
}

/// Invoke `operation` once with one input, through the SDK, which selects its
/// binding. The runner's own calls are made this way as well.
pub async fn invoke<P: BindingInvoker + CanActOnKind>(
    provider: &P,
    interface: ConformantDocument,
    operation: &str,
    value: &Value,
) -> Ran {
    let mut bindings = Vec::new();
    let invoker = DefaultOperationInvoker::new(provider);
    let request = OperationRequest::operation(interface, operation);
    let invocation = match invoker.invoke(request, CancellationToken::new()) {
        Ok(invocation) => invocation,
        Err(why) => {
            let end = End::Malformed(why.to_string());
            return Ran { bindings, end };
        }
    };
    let (mut input, mut output) = invocation.split();
    // If the call no longer takes an input, its output says how it ended.
    let _ = input.send(exact(value)).await;
    input.close();

    let (mut outputs, mut completed, mut stopped) = (Vec::new(), 0, None);
    while let Some(frame) = output.next_frame().await {
        bindings.extend(frame.binding);
        match frame.event {
            OutputEvent::Output(value) => outputs.push(plain(&value)),
            OutputEvent::Complete => completed += 1,
            OutputEvent::Error(error) => {
                let (code, data) = (error.code().to_owned(), error.data().map(plain));
                stopped = Some(End::Stop { code, data });
            }
            _ => {}
        }
    }
    let end = match (stopped, outputs.len(), completed) {
        (Some(stop), _, _) => stop,
        (None, 1, 1) => End::Answer(outputs.remove(0)),
        (None, count, _) => End::Malformed(format!("{count} outputs and {completed} completions")),
    };
    Ran { bindings, end }
}

pub fn exact(value: &Value) -> JsonValue {
    JsonValue::parse(value.to_string()).expect("serialized JSON parses")
}

pub fn plain(value: &JsonValue) -> Value {
    serde_json::from_str(&value.text()).expect("the SDK's JSON parses")
}
