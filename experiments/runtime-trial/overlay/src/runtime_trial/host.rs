//! What any host of the trial shares: registered natives, the runtime OBI made
//! from them, named groups, and calls through the SDK's operation invoker. It
//! knows no terminal, HTTP or async runtime, and nothing here starts a process
//! or opens a connection.
use ob_validate::{document_limits, verdict};
use openbindings::{ConformantDocument, ExternalSchemas, JsonValue, Schema, ValueOutcome};
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CanActOnKind, CancellationToken, ContextChallenge,
    DefaultOperationInvoker, InvocationError, InvocationOutput, OperationRequest, OutputEvent,
    ProviderIo,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    future::{Future, Ready, ready},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

/// The trial's own kind, which nothing publishes. A source's data names a
/// program; a binding's data gives the exact `argv`, optionally `stdin`, a JSON
/// Pointer to the input text that becomes standard input, and `stdout`, the
/// output member that takes the JSON value read from standard output. This host
/// needs `stdin` for a [native] and refuses it for an [input_free] one, whoever
/// calls and whatever the input is.
pub const CLI_KIND: &str = "ob.trial.cli@1";
/// The code of a call whose native exited nonzero; its data is the status.
pub const EXITED: &str = "CLI_EXIT";
/// The group every host has, whatever else is registered.
pub const RUNTIME: &str = "runtime";

/// Where a CLI binding goes, compared whole. `program` is a name the host
/// gives itself and never a path to look up.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Destination {
    program: String,
    argv: Vec<String>,
}
impl Destination {
    pub fn new(program: &str, argv: &[&str]) -> Self {
        Self {
            program: program.to_owned(),
            argv: argv.iter().map(|&arg| arg.to_owned()).collect(),
        }
    }
}

/// What a command leaves behind.
pub struct Exit {
    pub status: u8,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

type Running = Pin<Box<dyn Future<Output = Exit> + Send>>;
type Work = Box<dyn Fn(Vec<u8>, CancellationToken) -> Running + Send + Sync>;

/// What a primitive runs, and whether that reads standard input.
pub struct Run {
    reads_stdin: bool,
    work: Work,
}
impl Run {
    /// Whether it was made by [native], and not by [input_free].
    pub fn reads_stdin(&self) -> bool {
        self.reads_stdin
    }
    /// Start the work itself, which records nothing.
    pub fn start(&self, stdin: Vec<u8>, token: CancellationToken) -> Running {
        (self.work)(stdin, token)
    }
}

/// `work` as a registered native: standard input in, an exit out. Cancellation
/// drops its future, so work that never yields cannot be interrupted.
pub fn native<F, W>(work: W) -> Run
where
    F: Future<Output = Exit> + Send + 'static,
    W: Fn(Vec<u8>, CancellationToken) -> F + Send + Sync + 'static,
{
    Run {
        reads_stdin: true,
        work: Box::new(move |stdin, token| Box::pin(work(stdin, token))),
    }
}

/// [native] for work that reads no standard input, and so is given none.
pub fn input_free<F, W>(work: W) -> Run
where
    F: Future<Output = Exit> + Send + 'static,
    W: Fn(CancellationToken) -> F + Send + Sync + 'static,
{
    Run {
        reads_stdin: false,
        work: Box::new(move |_, token| Box::pin(work(token))),
    }
}

/// One host primitive: the single source of its command, its operation in the
/// runtime OBI and its registration.
pub struct Primitive {
    pub command: &'static str,
    pub operation: &'static str,
    pub description: &'static str,
    pub input: Value,
    pub output: Value,
    pub run: Run,
}

pub struct Runtime {
    document: ConformantDocument,
    registered: BTreeMap<Destination, Primitive>,
    entered: Mutex<Vec<&'static str>>,
    delivered: AtomicUsize,
}
impl Runtime {
    /// Register `primitives` as `program`'s, and declare the same ones.
    pub fn new(program: &str, primitives: Vec<Primitive>) -> Result<Self, String> {
        let (mut operations, mut bindings) = (Map::new(), Map::new());
        let mut registered = BTreeMap::new();
        for primitive in primitives {
            let (command, operation) = (primitive.command, primitive.operation);
            // The command as its adapter takes it: only a reader has a `-`.
            let mut argv = vec![RUNTIME, command];
            if primitive.run.reads_stdin() {
                argv.push("-");
            }
            let declared = operations.insert(
                operation.to_owned(),
                json!({
                    "description": primitive.description,
                    "input": primitive.input,
                    "output": primitive.output,
                }),
            );
            let mut data = json!({"argv": argv});
            if primitive.run.reads_stdin() {
                data["stdin"] = json!("");
            }
            bindings.insert(
                format!("{operation}.native"),
                json!({"operation": operation, "source": "ob", "data": data}),
            );
            let taken = registered.insert(Destination::new(program, &argv), primitive);
            if declared.is_some() || taken.is_some() {
                return Err(format!("{command} ({operation}) is registered twice"));
            }
        }
        let document = json!({
            "openbindings": "0.2.0",
            "name": "ob runtime trial",
            "description": "Primitives this host runs itself",
            "operations": operations,
            "sources": {"ob": {"kind": CLI_KIND, "data": {"program": program}}},
            "bindings": bindings,
        });
        Ok(Self {
            document: admit(document.to_string().as_bytes())?,
            registered,
            entered: Mutex::default(),
            delivered: AtomicUsize::default(),
        })
    }

    /// The one place a native is started.
    fn enter(&self, primitive: &Primitive, stdin: Vec<u8>, token: CancellationToken) -> Running {
        self.entered.lock().unwrap().push(primitive.command);
        primitive.run.start(stdin, token)
    }
}

/// Read a document that must be conformant.
pub fn admit(bytes: &[u8]) -> Result<ConformantDocument, String> {
    document_limits::validate(bytes)
        .map_err(|refusal| format!("the OBI declares OpenBindings {}", refusal.declared()))?
        .conformant()
        .ok_or_else(|| "the OBI is not conformant".to_owned())
}

/// The CLI kind over registered natives. It knows only what a document says,
/// what the host registered and what it granted the document's group.
struct Cli<'h> {
    runtime: &'h Runtime,
    grants: &'h BTreeSet<Destination>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceData {
    program: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BindingData {
    argv: Vec<String>,
    stdin: Option<String>,
    stdout: Option<String>,
}

fn data<T: DeserializeOwned>(data: Option<JsonValue>) -> Option<T> {
    serde_json::from_str(&data?.text()).ok()
}

fn diagnostic(text: impl Into<String>) -> Arc<dyn Error + Send + Sync> {
    Arc::from(Box::<dyn Error + Send + Sync>::from(text.into()))
}

impl Cli<'_> {
    /// The native a binding reaches, or why it reaches none. The reason stays
    /// with the host: a caller learns only that the call was refused.
    fn authorize(
        &self,
        request: &BindingRequest,
    ) -> Result<(BindingData, &Primitive), &'static str> {
        const UNREAD: &str = "the binding is not one this CLI kind reads";
        let binding = request.interface.binding(&request.binding).ok_or(UNREAD)?;
        let source = binding.source();
        if source.kind() != CLI_KIND {
            return Err(UNREAD);
        }
        let SourceData { program } = data(source.data()).ok_or(UNREAD)?;
        let mut plan: BindingData = data(binding.data()).ok_or(UNREAD)?;
        let argv = std::mem::take(&mut plan.argv);
        let destination = Destination { program, argv };
        if !self.grants.contains(&destination) {
            return Err("the destination is not granted to this group");
        }
        let primitive = self.runtime.registered.get(&destination);
        Ok((plan, primitive.ok_or("the destination is not registered")?))
    }
}

impl CanActOnKind for Cli<'_> {
    fn can_act_on(&self, kind: &str) -> bool {
        kind == CLI_KIND
    }
}

impl BindingInvoker for Cli<'_> {
    type Invoke<'a>
        = Pin<Box<dyn Future<Output = Result<(), InvocationError>> + Send + 'a>>
    where
        Self: 'a;
    type Preflight<'a>
        = Ready<Result<Option<ContextChallenge>, InvocationError>>
    where
        Self: 'a;

    fn handle_invoke<'a>(
        &'a self,
        request: BindingRequest,
        io: ProviderIo,
        control: CancellationToken,
    ) -> Self::Invoke<'a> {
        let authorized = self.authorize(&request);
        Box::pin(async move {
            let (mut input, mut output) = io.split();
            // Everything up to `enter` precedes any effect, so it refuses.
            let refuse = |why: &str| {
                output.report_diagnostic(diagnostic(why));
                InvocationError::refused()
            };
            let (plan, primitive) = authorized.map_err(refuse)?;
            let value = input.next().await;
            input.close();
            if value.is_some() {
                self.runtime.delivered.fetch_add(1, Ordering::Relaxed);
            }
            let stdin = match (primitive.run.reads_stdin(), &plan.stdin) {
                (true, Some(pointer)) => value
                    .as_ref()
                    .and_then(|value| value.at(pointer))
                    .and_then(|text| text.as_str())
                    .map(|text| text.into_owned().into_bytes())
                    .ok_or("the input has no text for standard input"),
                // The native would answer for no text as if it were the caller's.
                (true, None) => Err("the binding does not map the text its native reads"),
                (false, None) => Ok(Vec::new()),
                (false, Some(_)) => Err("the binding maps text to a native that reads none"),
            };
            let stdin = stdin.map_err(refuse)?;

            let exit = self.runtime.enter(primitive, stdin, control).await;
            if exit.status != 0 {
                output.report_diagnostic(diagnostic(exit.stderr));
                let status = JsonValue::parse(json!({"status": exit.status}).to_string());
                let failure = InvocationError::new(EXITED, status.ok());
                return Err(failure.unwrap_or_else(|_| InvocationError::execution_failed()));
            }
            let printed = JsonValue::parse(&exit.stdout).and_then(|value| match &plan.stdout {
                // The value keeps its own text, so no number is rewritten.
                Some(member) => JsonValue::parse(format!("{{{}:{}}}", json!(member), value.text())),
                None => Ok(value),
            });
            let Ok(printed) = printed else {
                output.report_diagnostic(diagnostic("standard output is not one JSON value"));
                return Err(InvocationError::execution_failed());
            };
            output.send(printed).await
        })
    }

    fn handle_preflight<'a>(
        &'a self,
        request: BindingRequest,
        _control: CancellationToken,
    ) -> Self::Preflight<'a> {
        ready(match self.authorize(&request) {
            Ok(_) => Ok(None),
            Err(_) => Err(InvocationError::refused()),
        })
    }
}

/// A command and the operation it calls, which discovery, help and dispatch
/// all read. An adapter that has only text puts it in the `text` member of the
/// input, or makes it the whole input.
pub struct Exposure {
    command: String,
    operation: String,
    takes_text: bool,
    text: Option<String>,
}
impl Exposure {
    pub fn new(command: &str, operation: &str, text: Option<&str>) -> Self {
        Self {
            command: command.to_owned(),
            operation: operation.to_owned(),
            takes_text: true,
            text: text.map(str::to_owned),
        }
    }
    /// A command that asks for nothing, so that an adapter sends no input.
    pub fn input_free(command: &str, operation: &str) -> Self {
        Self {
            takes_text: false,
            ..Self::new(command, operation, None)
        }
    }
}

struct Group {
    document: ConformantDocument,
    exposures: Vec<Exposure>,
    grants: BTreeSet<Destination>,
}

pub struct Host {
    runtime: Runtime,
    groups: BTreeMap<String, Group>,
}
impl Host {
    /// A host with the runtime's own group, granted exactly what it registers.
    pub fn new(runtime: Runtime) -> Self {
        let exposed = |primitive: &Primitive| {
            let (command, operation) = (primitive.command, primitive.operation);
            if primitive.run.reads_stdin() {
                Exposure::new(command, operation, None)
            } else {
                Exposure::input_free(command, operation)
            }
        };
        let group = Group {
            document: runtime.document.clone(),
            exposures: runtime.registered.values().map(exposed).collect(),
            grants: runtime.registered.keys().cloned().collect(),
        };
        Self {
            runtime,
            groups: BTreeMap::from([(RUNTIME.to_owned(), group)]),
        }
    }

    /// Give `document` a name of the host's choosing. `grants` are the host's
    /// too: nothing the document declares adds to them.
    pub fn register(
        &mut self,
        name: &str,
        document: ConformantDocument,
        exposures: Vec<Exposure>,
        grants: impl IntoIterator<Item = Destination>,
    ) -> Result<(), String> {
        if !plain(name) || self.groups.contains_key(name) {
            return Err(format!("{name:?} is taken or is not a group name"));
        }
        let mut commands = BTreeSet::new();
        for exposure in &exposures {
            let (command, operation) = (&exposure.command, &exposure.operation);
            if !plain(command) || !commands.insert(command) {
                return Err(format!("{command:?} is repeated or is not a command name"));
            }
            if document.operation(operation).is_none() {
                return Err(format!("{name} declares no operation {operation:?}"));
            }
        }
        let group = Group {
            document,
            exposures,
            grants: grants.into_iter().collect(),
        };
        self.groups.insert(name.to_owned(), group);
        Ok(())
    }

    pub fn groups(&self) -> impl Iterator<Item = &str> {
        self.groups.keys().map(String::as_str)
    }
    pub fn document(&self, group: &str) -> Option<&ConformantDocument> {
        self.groups.get(group).map(|group| &group.document)
    }
    pub fn routes(&self, group: &str) -> Vec<Route<'_>> {
        let Some(group) = self.groups.get(group) else {
            return Vec::new();
        };
        let route = |exposure| Route {
            runtime: &self.runtime,
            group,
            exposure,
        };
        group.exposures.iter().map(route).collect()
    }
    pub fn route(&self, group: &str, command: &str) -> Option<Route<'_>> {
        let mut routes = self.routes(group).into_iter();
        routes.find(|route| route.command() == command)
    }
    /// The natives entered so far, in order.
    pub fn entered(&self) -> Vec<&'static str> {
        self.runtime.entered.lock().unwrap().clone()
    }
    /// How many input values the CLI kind has received from the SDK.
    pub fn delivered(&self) -> usize {
        self.runtime.delivered.load(Ordering::Relaxed)
    }
}

/// Whether `name` can be a command: `help` is every group's own.
fn plain(name: &str) -> bool {
    name != "help"
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && (name.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// One exposed command, as any protocol's adapter calls it.
pub struct Route<'h> {
    runtime: &'h Runtime,
    group: &'h Group,
    exposure: &'h Exposure,
}

#[derive(Debug)]
pub struct Answer {
    /// The binding the SDK selected.
    pub binding: String,
    pub value: JsonValue,
}

#[derive(Debug)]
pub enum Stopped {
    /// The input does not satisfy the operation's schema. Nothing was called.
    Input,
    /// The schema gives no verdict on the input. Nothing was called.
    InputUndecided,
    /// The call ran and its answer is not usable. It is not repeated.
    Output(&'static str),
    /// The invocation's own failure. The diagnostic is for the host alone.
    Invocation {
        error: InvocationError,
        diagnostic: Option<String>,
    },
}

impl Route<'_> {
    pub fn command(&self) -> &str {
        &self.exposure.command
    }
    pub fn description(&self) -> Option<String> {
        let operation = self.group.document.operation(&self.exposure.operation)?;
        operation.description().map(|text| text.into_owned())
    }
    /// Whether an adapter asks for text. Where it does not, it sends no input.
    pub fn takes_text(&self) -> bool {
        self.exposure.takes_text
    }
    /// The input an adapter that has only text sends; `None` if it is too large.
    pub fn text(&self, text: &str) -> Option<JsonValue> {
        let value = match &self.exposure.text {
            Some(member) => json!({ (member.as_str()): text }),
            None => json!(text),
        };
        JsonValue::parse(value.to_string()).ok()
    }

    /// Call the operation once: at most one input and one output, each held to
    /// its schema. With no input the stream is closed empty, and there is no
    /// value for the input schema to judge. The SDK selects the binding.
    pub async fn call(
        &self,
        value: impl Into<Option<JsonValue>>,
        token: CancellationToken,
    ) -> Result<Answer, Stopped> {
        let value: Option<JsonValue> = value.into();
        let document = &self.group.document;
        let operation = document.operation(&self.exposure.operation);
        let operation = operation.expect("an exposed operation is declared");
        if let Some(value) = &value {
            match satisfies(operation.input(), value) {
                Some(true) => {}
                Some(false) => return Err(Stopped::Input),
                None => return Err(Stopped::InputUndecided),
            }
        }
        let invoker = DefaultOperationInvoker::new(Cli {
            runtime: self.runtime,
            grants: &self.group.grants,
        });
        let request = OperationRequest::operation(document.clone(), operation.key());
        let invocation = (invoker.invoke(request, token)).map_err(|why| Stopped::Invocation {
            error: InvocationError::refused(),
            diagnostic: Some(why.to_string()),
        })?;
        let (mut input, mut output) = invocation.split();
        if let Some(value) = value {
            // An input the call no longer takes is no failure of its own: the
            // output says how the call ended.
            let _ = input.send(value).await;
        }
        input.close();
        let answer = one_value(&mut output).await?;
        match satisfies(operation.output(), &answer.value) {
            Some(true) => Ok(answer),
            Some(false) => Err(Stopped::Output("it does not satisfy the output schema")),
            None => Err(Stopped::Output(
                "whether it satisfies the output schema could not be decided",
            )),
        }
    }
}

/// Read an invocation to its end for its one value, which no schema has judged
/// yet. A failure wins over any value before it.
pub(super) async fn one_value<F>(output: &mut InvocationOutput<F>) -> Result<Answer, Stopped>
where
    F: Future<Output = Result<(), InvocationError>>,
{
    let (mut binding, mut values) = (None, Vec::new());
    while let Some(frame) = output.next_frame().await {
        binding = binding.or(frame.binding);
        match frame.event {
            OutputEvent::Output(value) => values.push(value),
            OutputEvent::Error(error) => {
                let diagnostic = output.control().diagnostic().map(|why| why.to_string());
                return Err(Stopped::Invocation { error, diagnostic });
            }
            _ => {}
        }
    }
    let (Some(binding), Ok([value])) = (binding, <[JsonValue; 1]>::try_from(values)) else {
        return Err(Stopped::Output("it is not one value"));
    };
    Ok(Answer { binding, value })
}

/// Whether `value` satisfies `schema`; `None` where neither is established,
/// which no caller may take for a yes.
fn satisfies(schema: Option<Schema>, value: &JsonValue) -> Option<bool> {
    let Some(prepared) = verdict::prepare(schema, &ExternalSchemas::default()) else {
        return Some(true);
    };
    match prepared.ok()?.evaluate(value) {
        ValueOutcome::Satisfies => Some(true),
        ValueOutcome::Fails { .. } => Some(false),
        _ => None,
    }
}
