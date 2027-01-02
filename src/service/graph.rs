//! The kind `local.operation-graph.r1`: an operation made of other operations of
//! its document. `ob_graph` holds the rules. This file makes each invocation a call
//! of ob invoke, inside this ob ([`ob_tool::enter`]), so that a step finds its
//! binding, its sign-in and its program as any other call does.
use super::{
    Error, Warnings,
    covered::{self, Called, Sends},
    invoke,
};
use crate::{
    json::quoted,
    kinds::{
        self, BindingCheck, BindingExplanation, BindingProblem, BindingRemedy, CallEnd,
        Explanation, InvocationBindingCheck, Outlined, Provider, Registry,
    },
    network::address::{HandedOut, Lookups},
    output::Warning,
    programs::Runs,
    run::Run,
    text,
};
use ob_graph::{
    Calls, Cause, Count, Ending, FAILED, Found, Gives, Graph, Input, KIND, Ledger, Limits, Nest,
    Node, Outcome, Pace, Report, Stop, Suppliers, Takes, Tells, look_with_input, run,
};
use ob_tool::{Code, NotStarted, Together};
use ob_usage::Part;
use openbindings::{Binding, ConformantDocument, JsonLimits, JsonRef, JsonValue};
use openbindings_context::ContextChallenge;
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CancellationToken, INVOKE_BINDING, InvocationError,
    ProviderInput, ProviderIo, ProviderOutput,
};
use openbindings_kind_description::{
    DescribeKindRequest, InvokeDescription, KindDescription, KindDescriptor, KindSummary,
};
use serde_json::json;
#[cfg(test)]
use std::path::Path;
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap},
    env,
    future::{Future, Ready, pending, ready},
    io::{self, Read},
    ops::ControlFlow::{self, Break, Continue},
    pin::Pin,
    rc::Rc,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::mpsc;

const SUMMARY: &str = "An operation made of other operations of the same document.";
const INVOKES: &str = "Calls the operations that the graph names. By default the values of one call reach one call at the next step. An independent step gets a call per value. A shared step gets one call across all incoming edges. Each step can do whatever its binding does.";
/// How long a graph may run where the caller gives no `--timeout`. It is only there
/// so that a step that never ends holds up no other one for ever.
const TIME: (Duration, &str) = (
    Duration::from_secs(24 * 60 * 60),
    "ob ended the graph, as it was still at work after 24 hours. Set another limit with --timeout, such as --timeout 72h",
);
/// How long ob may look through a graph before its first step, where the caller gives
/// no `--timeout`.
const LOOK: (Duration, &str) = (
    Duration::from_secs(2 * 60),
    "ob had not looked through the whole graph after 2 minutes. No step has begun. Set another limit with --timeout, such as --timeout 10m",
);
/// How many values can wait for a step, and for the caller.
const AHEAD: usize = 64;
/// How many bytes the values of a graph can have that wait for a step or the caller.
const SIZE: (usize, &str) = (
    256 << 20,
    "more than 256 MiB of values would wait at the same time, and ob allows no more",
);
/// How many calls one run of a graph can make, with those of the graphs in it.
/// Independent receivers can reach this limit even with a single edge.
const CALLS: (usize, &str) = (
    10_000,
    "it would be call number 10001 in one run of the graph, and ob allows 10000",
);
/// How long the steps at work may take to end after a failure.
const PATIENCE: Duration = Duration::from_secs(30);
/// A graph that a step of another one calls has half as many calls, so that those
/// of all processes together are bounded.
fn limits() -> Limits {
    let inside = u32::try_from(ob_tool::inside()).unwrap_or(u32::MAX);
    Limits {
        nodes: 1000,
        levels: 8,
        calls: 16_usize.checked_shr(inside).unwrap_or(0).max(2),
    }
}

/// What one step's call of ob invoke has of the graph that makes it.
pub(crate) struct Step {
    // Only for an ordinary step's planning pass. Never an argument to its program.
    pub(super) direct_value: Option<JsonValue>,
    pub(super) value_dependent: AtomicBool,
    /// How ob names it to a person.
    name: String,
    /// The run of the graph.
    around: Run,
    /// The caller of the graph gave it a deadline, which ends its steps too.
    has_deadline: bool,
    /// The one copy that everything in the graph is of.
    document: ConformantDocument,
    handed_out: Option<HandedOut>,
    /// None where ob does not ask about the document.
    allowed: Option<Arc<Allowed>>,
    sent: Arc<BTreeSet<Called>>,
    seen: Mutex<Option<Seen>>,
    lookups: Arc<Lookups>,
    tells: Arc<Tells>,
    waits: OnceLock<invoke::Waiting>,
    /// Something was sent or started, or may have been.
    acted: Arc<AtomicBool>,
    /// The run of the call ended, and ob knows that the call was not sent.
    not_sent: AtomicBool,
    /// The input values that the current attempt has.
    accepted: AtomicUsize,
    /// Those that a call which ended well had taken.
    taken: AtomicUsize,
    /// The binding that a look took, if others were passed over, and why each was.
    chosen: OnceLock<String>,
    /// What the kind had to say of a call that ended well, and how to go on.
    notes: Mutex<(Vec<String>, Vec<String>)>,
    /// Whether the call gave up on something that it tried to stop. It says so as
    /// it ends, and says nothing if it goes on after its own stop.
    gave_up: OnceLock<bool>,
    /// The tasks that may go on at a server, in lines.
    tasks: OnceLock<Vec<String>>,
}
impl Step {
    fn new(name: String, tells: Arc<Tells>, session: &Session) -> Self {
        Self {
            name,
            around: Run::here(),
            direct_value: None,
            value_dependent: AtomicBool::default(),
            has_deadline: invoke::has_deadline(),
            document: session.document.clone(),
            handed_out: invoke::handed_out().expect("a graph runs in a call"),
            allowed: session.allowed.clone(),
            sent: session.sent.clone(),
            seen: Mutex::default(),
            lookups: session.lookups.clone(),
            tells,
            waits: OnceLock::new(),
            acted: Arc::default(),
            not_sent: AtomicBool::default(),
            accepted: AtomicUsize::default(),
            taken: AtomicUsize::default(),
            chosen: OnceLock::new(),
            notes: Mutex::default(),
            gave_up: OnceLock::new(),
            tasks: OnceLock::new(),
        }
    }
    pub(super) fn has_deadline(&self) -> bool {
        self.has_deadline
    }
    pub(super) fn document(&self) -> &ConformantDocument {
        &self.document
    }
    /// What handed that out, if ob read it from an address.
    pub(super) fn handed_out(&self) -> Option<&HandedOut> {
        self.handed_out.as_ref()
    }
    pub(super) fn lookups(&self) -> &Lookups {
        &self.lookups
    }
    pub(super) fn may_start(&self, start: &ob_tool::Start<'_>) -> bool {
        (self.allowed.as_ref()).is_none_or(|allowed| allowed.has(start))
    }
    /// Whether what a kind says of the call is what it said before the first step.
    pub(super) fn may_do(&self, says: &str) -> bool {
        (self.allowed.as_ref()).is_none_or(|allowed| allowed.says.contains(says))
    }
    /// Whether it was settled before the first step that this call sends the
    /// sign-in that is stored.
    pub(super) fn may_send(&self, call: &Called) -> bool {
        self.sent.contains(call)
    }
    pub(crate) fn notice(&self, line: &str) {
        self.around.notice(&format!("{}: {line}", self.name));
    }
    /// Notes where the call says what it waits for, and gives what tells here that
    /// it sent something.
    pub(super) fn starts(&self, waits: invoke::Waiting) -> Arc<AtomicBool> {
        let _ = self.waits.set(waits);
        self.acted.clone()
    }
    pub(super) fn takes_no_more(&self) {
        // Only an explicit input closure supplies this evidence. A
        // context challenge by itself can still permit a second attempt.
        self.tells
            .takes_no_more_after(self.accepted.load(Ordering::Relaxed));
    }
    /// Whether the supplier may be asked once more, after it refused a sign-in.
    pub(super) fn may_ask_again(&self) -> bool {
        self.tells.may_ask_again()
    }
    /// Notes that it is, if it still may be.
    pub(super) fn asks_again(&self) -> bool {
        self.tells.asks_again()
    }
    pub(super) fn saw(&self, seen: Seen) {
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) = Some(seen);
    }
    pub(super) fn begins(&self) -> bool {
        self.accepted.store(0, Ordering::Relaxed);
        self.tells.begin_handoff()
    }
    pub(super) fn hand_off_end(&self, close: impl FnOnce()) -> bool {
        self.tells.hand_off_end(close)
    }
    pub(super) fn accepted(&self) {
        self.accepted.fetch_add(1, Ordering::Relaxed);
    }
    /// Of a call that was cut off and does not go on.
    fn did_nothing(&self) -> bool {
        self.not_sent.load(Ordering::SeqCst) || !self.acted.load(Ordering::SeqCst)
    }
    fn may_go_on(&self) -> bool {
        self.gave_up.get() != Some(&false)
    }
    /// Of a call that was cut off: what it was still waiting for, for a person.
    fn waited(&self) -> Option<String> {
        let what = self.waits.get()?.get()?;
        let sent = match self.did_nothing() {
            true => ". Its call was not sent",
            false => "",
        };
        let name = &self.name;
        Some(match what {
            invoke::LOCK => format!("{name} was still waiting for {what}{sent}"),
            asks => {
                let asking = super::credentials::ASKING;
                format!("{name} was still waiting: {asks}{asking}{sent}")
            }
        })
    }
    /// Notes them for the graph, which reads nothing that a stopped call says.
    pub(super) fn leaves(&self, tasks: &[String]) {
        let _ = self.tasks.set(tasks.into());
    }
    /// What such a call leaves at a server, for a person.
    fn left(&self) -> impl Iterator<Item = String> {
        let tasks = self.tasks.get().into_iter().flatten();
        tasks.map(|task| format!("{}: {task}", self.name))
    }
    pub(super) fn chooses(&self, line: String) {
        let _ = self.chosen.set(line);
    }
    pub(super) fn notes(&self, of: &Explanation) {
        *self.notes.lock().unwrap_or_else(PoisonError::into_inner) =
            (of.notes.clone(), of.hints.clone());
    }
    pub(super) fn ended_well(&self, untaken: usize) {
        let accepted = self.accepted.load(Ordering::Relaxed);
        self.taken
            .store(accepted.saturating_sub(untaken), Ordering::Relaxed);
    }
}

/// What a person allowed the steps of a graph, before the first one.
#[derive(Default)]
struct Allowed {
    /// Each as it was shown.
    programs: Vec<Outlined>,
    says: BTreeSet<String>,
}
impl Allowed {
    fn of(runs: BTreeMap<String, Runs>) -> Self {
        let mut allowed = Self::default();
        for runs in runs.into_values() {
            match runs {
                Runs::Program(it) => allowed.programs.push(it),
                Runs::Says(says) => drop(allowed.says.insert(says)),
            }
        }
        allowed
    }
    fn has(&self, start: &ob_tool::Start<'_>) -> bool {
        self.programs.iter().any(|shown| is_of(shown, start))
    }
}
/// Whether this is a start of the program that was shown. A variable can decide what a
/// program does.
fn is_of(shown: &Outlined, start: &ob_tool::Start<'_>) -> bool {
    let all = shown.environment.as_ref();
    let all = all.map(|names| names.iter().collect::<BTreeSet<_>>());
    let gets = start.environment;
    let gets = gets.map(|gets| gets.iter().map(|(name, _)| name).collect::<BTreeSet<_>>());
    let talks = match (&shown.talks, start.talks) {
        // Its words can come from the input, which nobody knew then.
        (None, None) => true,
        // Everything was shown but the values from context. One of them can be missing.
        (Some(added), Some(beside)) => {
            let mut withheld = beside.withheld.iter();
            let words = start.words.iter().cloned().map(Part::Fixed);
            words.eq(shown.fixed.words.iter().cloned())
                && start.folder == shown.folder
                && withheld.all(|(name, _)| added.from_context.contains(name))
                && beside.shown == added.fixed
        }
        _ => false,
    };
    start.file == shown.file && gets == all && talks
}

/// What a look at a step finds, which starts and sends nothing.
#[derive(Clone)]
pub(super) struct Seen {
    pub check: Option<kinds::InputCheck>,
    pub binding: String,
    /// It is a graph too, and nothing else of it was looked at.
    pub graph: bool,
    pub takes: Takes,
    pub gives: Gives,
    /// What it would run on this computer.
    pub runs: Option<Runs>,
    /// The call, where it would send a stored sign-in that ob asks about.
    pub sends: Option<Sends>,
}
impl Seen {
    pub fn graph(binding: &Binding) -> Self {
        Self {
            binding: binding.key().to_owned(),
            graph: true,
            check: None,
            takes: Takes::NotSaid,
            gives: Gives::NotSaid,
            runs: None,
            sends: None,
        }
    }
}

/// How far a run got, for an end that comes from outside.
pub(super) struct SoFar {
    pub report: JsonValue,
    pub lines: Vec<String>,
}

/// How a step's ob invoke ended.
struct Ended {
    failed: Option<Failed>,
    warnings: Vec<Warning>,
}
/// What is left of an [`Error`] once it leaves the step's thread.
struct Failed {
    code: String,
    data: Option<JsonValue>,
    /// ob knows that the call was not sent or run, whatever opened the way for it.
    nothing_done: bool,
    /// ob let nothing begin.
    not_begun: bool,
    said: Said,
}
impl From<Error> for Failed {
    fn from(error: Error) -> Self {
        let mut details = error.details;
        details.extend(error.report.text_details);
        Self {
            nothing_done: (error.status == 2 || error.report.call_not_sent)
                && error.report.may_have_taken_effect != Some(true),
            not_begun: error.report.not_begun,
            code: match error.code.is_empty() {
                true => error.report.code.unwrap_or("ERR_INVOKE_FAILED").into(),
                false => error.code,
            },
            data: error.frame.data.or(error.report.challenge),
            said: Said {
                // The end of the graph says it once, and its details name the steps.
                message: error.message.replacen(invoke::TAKEN_EFFECT, "", 1),
                details,
                hints: error.hints,
            },
        }
    }
}
impl Failed {
    fn stop(self) -> Stop {
        if self.not_begun {
            // That is no word of the call's own (OG-018, OG-044).
            return Stop::not_begun(self.said.message);
        }
        let stop = match (&*self.code, self.data) {
            ("CONTEXT_REQUIRED", Some(description)) => Stop::needs(description),
            ("CONTEXT_REQUIRED" | "ERR_REFUSED", data) => Stop::refused(data),
            (
                "ERR_OPERATION_NOT_FOUND"
                | "ERR_BINDING_NOT_FOUND"
                | "ERR_BINDING_SELECTION_REQUIRED",
                data,
            ) => Stop {
                identifier: Some(self.code),
                ..Stop::refused(data)
            },
            (_, data) => Stop {
                outcome: Some(Outcome::Failed),
                identifier: Some(self.code),
                data,
                no_effect: self.nothing_done,
                ..Stop::of(Cause::Call)
            },
        };
        Stop {
            message: Some(self.said.message),
            ..stop
        }
    }
}

/// What ob tells a person of an end. A caller gets the report.
#[derive(Clone, Debug, Default)]
pub(super) struct Said {
    pub message: String,
    pub details: Vec<String>,
    pub hints: Vec<String>,
}
impl std::fmt::Display for Said {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Said {}

impl Error {
    /// Takes over what a call that makes other calls ended with.
    pub(super) fn tell(&mut self, error: &InvocationError) {
        let data = error.data().cloned();
        match error.code() {
            "CONTEXT_REQUIRED" => self.report.challenge.clone_from(&data),
            _ => self.report.graph.clone_from(&data),
        }
        self.frame.data = data;
    }
}

pub(crate) fn register(registry: &mut Registry) {
    let graphs = Rc::new(Graphs::default());
    let looked = graphs.clone();
    let provider = Provider::new(KIND, "built-in", graphs.clone())
        .with_invoker(graphs, 0)
        .with_binding_check(Rc::new(check))
        // The run itself says what is wrong with a graph, in its report. Only a choice
        // among several bindings passes over one that cannot run.
        .with_invocation_binding_check(Rc::new(|document, key, _| {
            let binding = document.binding(key);
            let source = binding.and_then(|binding| source_data(&binding));
            let found = match source {
                None => check(document, key),
                Some((at, message)) => problem(
                    message.clone(),
                    Some(format!("remove {at} from the OBI")),
                    Some(BindingExplanation {
                        at: String::new(),
                        message,
                        remedy: BindingRemedy {
                            kind: "sourceData",
                            target: String::new(),
                        },
                    }),
                ),
            };
            match found {
                BindingCheck::Met => InvocationBindingCheck::Checked(BindingCheck::Met),
                found => InvocationBindingCheck::Refused(found),
            }
        }))
        // What its steps reach is that of their own sources.
        .with_reach(Rc::new(|_, _| kinds::Reach {
            to: Some(BTreeSet::new()),
            bound: true,
            credentials: Some(std::collections::BTreeMap::new()),
            partial: false,
        }))
        // A graph takes no context, so nothing that is stored for its source is sent.
        .with_held(|_, _| Some(kinds::Held::default()))
        .with_recall(Rc::new(|(_, was), (_, is)| {
            let text = |data: Option<JsonRef<'_>>| data.map(|data| data.text().into_owned());
            match text(was) == text(is) {
                true => kinds::Recalled::Same,
                false => kinds::Recalled::Other("now is a graph of other steps".into()),
            }
        }))
        .with_explanation(Rc::new(move |end, _| {
            let said = match end {
                CallEnd::Invocation { control, .. } => {
                    let diagnostic = control.diagnostic();
                    diagnostic.and_then(|said| said.downcast_ref::<Said>().cloned())
                }
                CallEnd::Preflight(..) | CallEnd::Challenge(_) => looked.said.borrow().clone(),
            };
            let said = said.unwrap_or_default();
            Explanation {
                words: Some(said.message).filter(|words| !words.is_empty()),
                details: said.details,
                hints: said.hints,
                ..Explanation::default()
            }
        }))
        .marked_making_calls()
        .marked_local_preflight()
        .marked_own_errors()
        .marked_reporting()
        .marked_preview();
    registry.register(provider);
}

fn problem(
    message: String,
    hint: Option<String>,
    explanation: Option<BindingExplanation>,
) -> BindingCheck {
    BindingCheck::Problem(BindingProblem {
        code: format!("{KIND}.notValid"),
        at: Some("".into()),
        message,
        hint,
        explanation,
    })
}
/// Whether the data of a binding is a graph that can be looked through, by itself.
fn check(document: &ConformantDocument, key: &str) -> BindingCheck {
    match names_exist(document, key) {
        Ok(()) => BindingCheck::Met,
        Err(why) => problem(why, Some("correct the binding's data".into()), None),
    }
}
fn names_exist(document: &ConformantDocument, key: &str) -> Result<(), String> {
    let binding = document
        .binding(key)
        .expect("ob asks about its own binding");
    let graph = Graph::read(binding.value().get("data"))?;
    let mut missing = graph.nodes.iter().filter_map(|node| {
        let names = missing(document, &node.operation)?;
        Some(format!("node {} names {names}", quoted(&node.name)))
    });
    missing.next().map_or(Ok(()), Err)
}
fn read(binding: &Binding) -> Result<Graph, String> {
    match source_data(binding) {
        Some((_, why)) => Err(why),
        None => Graph::read(binding.value().get("data")),
    }
}
/// The steps of a graph that name an operation, each with the key of that, or why ob
/// cannot read the graph. None for a binding of another kind.
pub(crate) fn steps(binding: &Binding) -> Option<Result<Vec<(String, String)>, String>> {
    if binding.source().kind() != KIND {
        return None;
    }
    Some(read(binding).map(|graph| {
        let named = graph
            .nodes
            .into_iter()
            .map(|node| (node.name, node.operation));
        named.collect()
    }))
}
/// Where the source of a graph has data, and what is wrong with that.
fn source_data(binding: &Binding) -> Option<(String, String)> {
    let source = binding.source();
    source.value().get("data")?;
    let at = format!("/sources/{}/data", super::challenge::token(source.key()));
    let why = format!("a source of graphs has no data, and this OBI has {at}");
    Some((at, why))
}
/// How many input values one call takes, as far as its kind says.
pub(super) fn takes(provider: &Provider, binding: &Binding) -> Takes {
    match provider.one_input_per_call(binding) {
        // Only support that comes with ob says whether it takes one.
        _ if provider.origin() != "built-in" => Takes::NotSaid,
        one => match provider.unused_input(binding) {
            Some(kinds::Unused::Any) => Takes::Nothing,
            Some(kinds::Unused::UniqueNames) => Takes::UniqueNames,
            None if one => Takes::One,
            None if provider.complete_input() => Takes::Complete,
            None => Takes::NotSaid,
        },
    }
}
/// How many values one call gives, as far as its kind says.
pub(super) fn gives(provider: &Provider, binding: &Binding) -> Gives {
    match provider.several_outputs(binding) {
        Some(true) => Gives::Several,
        Some(false) => Gives::One,
        None => Gives::NotSaid,
    }
}
/// What is not known of a step, as a verb.
fn unknown(takes: bool, gives: bool) -> &'static str {
    match (takes, gives) {
        (true, true) => "takes or gives",
        (true, false) => "takes",
        (false, _) => "gives",
    }
}
/// Names each step of which something is not known, before the first call (OG-051).
fn unsaid(nest: &Nest) -> Option<String> {
    let steps = nest.unsaid().into_iter().map(|it| {
        let way: Vec<_> = it.nodes.iter().map(|node| quoted(node)).collect();
        format!(
            "step {} ({})",
            way.join(": step "),
            unknown(it.takes, it.gives)
        )
    });
    let steps: Vec<_> = steps.collect();
    (!steps.is_empty()).then(|| {
        format!(
            "ob does not know how many values some steps take or give, so values can wait there until a call has ended: {}",
            steps.join(", ")
        )
    })
}
/// Names each step that can be called more than once.
fn often(nest: &Nest) -> Option<String> {
    let steps = nest.often().into_iter().map(|it| {
        let way: Vec<_> = it.nodes.iter().map(|node| quoted(node)).collect();
        let how = match it.most {
            Some(most) => format!("up to {} times", most.min(CALLS.0)),
            None => "the values decide how often".into(),
        };
        format!("step {} ({how})", way.join(": step "))
    });
    let steps: Vec<_> = steps.collect();
    (!steps.is_empty()).then(|| {
        format!(
            "a step of this graph can be called more than once: {}",
            steps.join(", ")
        )
    })
}
/// The nodes of a graph of which something is not known. A graph that one of them
/// names is a binding of the same document, and gets its own notes.
pub(crate) fn unknowns<'a>(
    binding: &Binding,
    data: JsonRef<'a>,
    registry: &Registry,
) -> Vec<(JsonRef<'a>, String)> {
    let (Ok(graph), Some(nodes)) = (read(binding), data.get("nodes")) else {
        return Vec::new();
    };
    let document = binding.document();
    let found = graph.nodes.iter().filter_map(|node| {
        let operation = &node.operation;
        let (mut no_takes, mut no_gives) = (false, false);
        for binding in document.operation(operation)?.bindings() {
            // The one that makes the call. Another one can come first for a pull.
            if let Some(provider) = registry.for_invoke(&binding.source().kind())
                && !provider.makes_calls()
            {
                no_takes |= takes(provider, &binding) == Takes::NotSaid;
                no_gives |= gives(provider, &binding) == Gives::NotSaid;
            }
        }
        let said = match (no_takes, no_gives) {
            (false, false) => return None,
            (true, false) if node.independent() => "Each value reaches a separate call",
            (true, true) if node.independent() => {
                "Each value reaches a separate call. Its output waits until that call ends"
            }
            (true, false) => "Values from other steps wait there until those have ended",
            (false, true) => "Other steps get them only once its call has ended",
            (true, true) => {
                "Values from other steps wait there until those have ended, and other steps get its own only once its call has ended"
            }
        };
        let how = unknown(no_takes, no_gives);
        let name = quoted(&node.name);
        let said = format!("ob does not know how many values step {name} {how}. {said}");
        Some((nodes.get(&node.name)?, said))
    });
    found.collect()
}
/// The operations that a check has looked at, and whether each takes one value.
pub(crate) type TakeOne = HashMap<String, bool>;
/// Whether each binding of `operation` takes one value, so that a second one ends the
/// graph (OG-030). A graph does if a step does that its input leads to. It looks at
/// an operation once, and into no more `levels` of graphs than ob would run.
fn takes_one(
    document: &ConformantDocument,
    operation: &str,
    registry: &Registry,
    levels: usize,
    known: &mut TakeOne,
) -> bool {
    if let Some(one) = known.get(operation) {
        return *one;
    }
    // This also ends a circle, which cannot run.
    known.insert(operation.to_owned(), false);
    let bindings = document.operation(operation).map(|it| it.bindings());
    let bindings = bindings.unwrap_or_default();
    let one = !bindings.is_empty()
        && bindings.iter().all(|binding| {
            let Some(provider) = registry.for_invoke(&binding.source().kind()) else {
                return false;
            };
            if !provider.makes_calls() {
                return takes(provider, binding) == Takes::One;
            }
            let (Ok(graph), Some(levels)) = (read(binding), levels.checked_sub(1)) else {
                return false;
            };
            let mut first = graph
                .first
                .iter()
                .map(|at| &graph.nodes[*at])
                .filter(|node| !node.independent())
                .map(|node| &node.operation);
            first.any(|names| takes_one(document, names, registry, levels, known))
        });
    known.insert(operation.to_owned(), one);
    one
}
/// Where branches of a graph meet in one call that takes one value. That is no error:
/// a branch can end without a value.
pub(crate) fn meetings<'a>(
    binding: &Binding,
    data: JsonRef<'a>,
    registry: &Registry,
    known: &mut TakeOne,
) -> Vec<(JsonRef<'a>, String)> {
    let edges = data.get("edges").and_then(JsonRef::elements);
    let (Ok(graph), Some(edges)) = (read(binding), edges) else {
        return Vec::new();
    };
    // How many edges lead to a node, and the second of them.
    let mut led_to: HashMap<String, (usize, JsonRef<'a>)> = HashMap::new();
    for edge in edges {
        let to = edge.element(1).and_then(JsonRef::as_str);
        let to = to.expect("a graph's edges have two names").into_owned();
        let (count, second) = led_to.entry(to).or_insert((0, edge));
        *count += 1;
        if *count == 2 {
            *second = edge;
        }
    }
    let document = binding.document();
    let shared = graph.nodes.iter().filter(|node| node.shared());
    let found = shared.filter_map(|node| {
        let (count, second) = led_to.get(&node.name).filter(|(count, _)| *count > 1)?;
        takes_one(document, &node.operation, registry, limits().levels, known).then(|| {
            let said = format!(
                "{count} edges lead to step {}, which is shared and takes one value. If more than one of them brings a value, the graph fails there, after the steps before it have acted",
                quoted(&node.name)
            );
            (*second, said)
        })
    });
    found.collect()
}
/// What a node names, if the document does not have it.
fn missing(document: &ConformantDocument, operation: &str) -> Option<String> {
    document.operation(operation).is_none().then(|| {
        format!(
            "operation {}, which the document does not have",
            quoted(operation)
        )
    })
}

#[derive(Default)]
struct Graphs {
    /// Why the last look found that the graph cannot run.
    said: RefCell<Option<Said>>,
}
/// How a run ends without success.
type End = (InvocationError, Said);

impl Graphs {
    /// Goes through the whole graph, and notes the programs that it would start.
    async fn look(&self, session: &Session) -> Result<Rc<Nest>, End> {
        // For an end from outside. There can already be one while this looks.
        invoke::steps_tell(session.so_far());
        let refused = |cause, why: &str| {
            let report = Report::refused(Stop::said(cause, why));
            session.end(Ending::Refused, &report)
        };
        let Some(binding) = session.document.binding(&session.binding) else {
            return Err((InvocationError::binding_not_found(), Said::default()));
        };
        if session.has_context {
            let why = "a graph takes no context for its steps. Each step uses what is stored for its own source";
            return Err(refused(Cause::Host, why));
        }
        let graph = read(&binding).map_err(|why| refused(Cause::Graph, &why))?;
        // If the input already broke off, a count of the complete
        // values before the break cannot explain why the call stops.
        let known = invoke::graph_input().map_err(|said| {
            let stop = Stop::said(Cause::Input, &*said.message);
            session.failed.borrow_mut().push((None, said));
            session.end(Ending::Refused, &Report::refused(stop))
        })?;
        let looked = async {
            // A look that takes a day, on a clock that jumps.
            #[cfg(test)]
            if env::var_os("OB_SERVICE_FIXTURE_PAUSED").is_some_and(|it| it == "look") {
                tokio::time::pause();
                tokio::time::sleep(TIME.0).await;
            }
            look_with_input(&session.binding, graph, session, limits(), known).await
        };
        let looked = in_time(looked, (!invoke::has_deadline()).then_some(LOOK)).await;
        let nest = looked.map_err(|report| {
            let ending = match report.challenge() {
                Some(_) => Ending::ContextRequired,
                None => Ending::Refused,
            };
            session.end(ending, &report)
        })?;
        nest.check_calls(CALLS)
            .map_err(|report| session.end(Ending::Refused, &report))?;
        invoke::steps_start(session.programs(), unsaid(&nest), often(&nest));
        invoke::steps_send(session.calls());
        let nest = Rc::new(nest);
        let _ = session.nest.set(nest.clone());
        Ok(nest)
    }

    async fn call(
        &self,
        request: &BindingRequest,
        input: &mut ProviderInput,
        output: &mut ProviderOutput,
    ) -> Result<(), End> {
        let mut session = Session::new(request);
        let nest = self.look(&session).await?;
        kinds::tell_first(|| unsaid(&nest)).await;
        // Nothing has begun, so a no is the end of all of it.
        let refused = |why| {
            let report = Report::refused(Stop::said(Cause::Host, why));
            session.end(Ending::Refused, &report)
        };
        let sign_ins = invoke::allow_sign_ins(&session.binding).await;
        sign_ins.map_err(refused)?;
        let asked = invoke::allow_steps().await.map_err(refused)?;
        let sent = session.calls().sends.into_iter().map(|it| it.call);
        session.sent = Arc::new(sent.collect());
        if asked {
            session.allowed = Some(Arc::new(Allowed::of(session.programs())));
        }
        // The runner watches Session::input_breaks_off during reads and delivery.
        let input = async || Ok(input.next().await);
        // A caller that is gone has cancelled the call, and hears nothing of this.
        let out = async |value| match output.send(value).await {
            Ok(()) => Continue(()),
            Err(_) => Break(()),
        };
        let pace = Pace {
            at_once: limits().calls,
            ahead: AHEAD,
            patience: PATIENCE,
            time: (!invoke::has_deadline()).then_some(TIME),
            size: SIZE,
            calls: CALLS,
        };
        #[cfg(test)]
        if let Some(begun) = env::var_os("OB_SERVICE_FIXTURE_PAUSED").filter(|it| it != "look") {
            // A clock that jumps would be over before the step has its first turn.
            tokio::spawn(async move {
                while !begun.is_empty() && !Path::new(&begun).exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                tokio::time::pause();
            });
        }
        let ended = run(&nest, &session, pace, &session.ledger, input, out).await;
        session.over.set(true);
        session.nothing_done();
        ended.map_err(|(ending, report)| session.end(ending, &report))
    }
}
/// What `look` finds, if it is over in time.
async fn in_time(
    look: impl Future<Output = Result<Nest, Box<Report>>>,
    limit: Option<(Duration, &str)>,
) -> Result<Nest, Box<Report>> {
    let Some((limit, why)) = limit else {
        return look.await;
    };
    let looked = tokio::time::timeout(limit, look).await;
    looked.unwrap_or_else(|_| Err(Report::refused(Stop::said(Cause::Host, why))))
}
/// What became of each step that began, for a person.
fn lines(report: &Report) -> Vec<String> {
    // A terminal can be much smaller than a report. Limit the work as well
    // as the output, and do not leave a shortened path looking complete.
    const BYTES: usize = 60 << 10;
    const LINES: usize = 256;
    const DEPTH: usize = 32;
    const OMITTED: &str = "Some graph call details are omitted because the report is long.";
    struct Summary {
        lines: Vec<String>,
        remaining: usize,
        direct: usize,
        visits: usize,
    }
    fn describe(count: &Count) -> String {
        let all = [
            (count.completed, "completed"),
            (count.no_effect, "had no effect"),
            (count.may_have_acted, "may have acted"),
        ];
        // One of several calls can end otherwise than others.
        let once = all.iter().fold(0usize, |n, (c, _)| n.saturating_add(*c)) == 1;
        let said = all.iter().filter(|(count, _)| *count > 0);
        let said = said.map(|(count, how)| match count {
            _ if once => (*how).to_owned(),
            1 => format!("{how} once"),
            count => format!("{how} {count} times"),
        });
        let said: Vec<_> = said.collect();
        text::series(&said, "and")
    }
    impl Summary {
        fn push(&mut self, line: String) -> Option<()> {
            if self.lines.len() >= LINES - 1 {
                return None;
            }
            self.remaining = self.remaining.checked_sub(line.len() + 1)?;
            self.lines.push(line);
            Some(())
        }
        fn visit(&mut self, report: &Report, prefix: &str, depth: usize) -> Option<()> {
            self.visits = self.visits.checked_sub(1)?;
            if depth > DEPTH {
                return None;
            }
            let path = |node: &str| {
                if prefix.len() + node.len() > BYTES {
                    return None;
                }
                let name = format!("{prefix}{}", quoted(node));
                (name.len() <= BYTES).then_some(name)
            };
            let indent = "  ".repeat(depth);
            for (node, count) in &report.calls {
                let line = format!("{indent}step {} {}", path(node)?, describe(count));
                // Top-level counts used to be shown in full. They have no
                // repeated path prefix. Reserve the expansion budget for
                // nested paths and auxiliary details, keeping the line and
                // individual path bounds for every level.
                if depth == 0 {
                    if self.lines.len() >= LINES - 1 || line.len() + 1 > BYTES {
                        return None;
                    }
                    self.direct = self.direct.checked_sub(line.len() + 1)?;
                    self.lines.push(line);
                } else {
                    self.push(line)?;
                }
            }
            for node in &report.asked_again {
                let label = path(node)?;
                if node.contains('/') {
                    // The ledger flattens retries from completed children.
                    // A slash is also legal in a single step's name.
                    self.push(format!("{indent}sign-in was rejected and another attempt was made at {label} (the report may combine several paths under this name)"))?;
                } else {
                    self.push(format!("{indent}step {label} was asked a second time, after its sign-in was rejected"))?;
                }
            }
            // A failed nested call and interrupted siblings carry separate
            // typed reports. Supplier data can never establish these counts.
            // Number reports for this display only. Two simultaneous calls
            // can have the very same node path, even with no counts to show.
            let mut nested = |name: &str, child: &Report, role: &str| {
                let label = path(name)?;
                let number = LINES - self.visits;
                let mut reason = child.stop.cause.word().to_owned();
                if let Some(node) = &child.node {
                    if node.len() > BYTES {
                        return None;
                    }
                    reason.push_str(&format!(" at step {}", quoted(node)));
                }
                if let Some(outcome) = child.stop.outcome {
                    reason.push_str(&format!(", stopping call outcome {}", outcome.word()));
                }
                self.push(format!(
                    "{indent}nested report {number} for step {label} ({role}, cause {reason})"
                ))?;
                self.visit(child, &format!("{label} / "), depth + 1)
            };
            if let Some(child) = &report.stop.report {
                nested(report.node.as_deref()?, child, "stopping call")?;
            }
            for (node, child) in &report.within {
                nested(node, child, "within the graph")?;
            }
            Some(())
        }
    }
    let mut summary = Summary {
        lines: Vec::new(),
        remaining: BYTES - OMITTED.len() - 1,
        direct: 128 << 10,
        visits: LINES,
    };
    if summary.visit(report, "", 0).is_none() {
        summary.lines.push(OMITTED.into());
    }
    summary.lines
}

/// One call of a graph.
struct Session {
    document: ConformantDocument,
    binding: String,
    has_context: bool,
    /// How the call names the document.
    argument: String,
    seen: RefCell<HashMap<String, Seen>>,
    /// This host uses the ordinary local binding choice for an operation.
    local: RefCell<HashMap<(String, bool), Found>>,
    /// A graph inside another one looks up no name again.
    lookups: Arc<Lookups>,
    /// The graph, once it was looked through.
    nest: Rc<OnceCell<Rc<Nest>>>,
    ledger: Rc<Ledger>,
    /// The run has ended by itself.
    over: Cell<bool>,
    allowed: Option<Arc<Allowed>>,
    /// The calls that may send a stored sign-in.
    sent: Arc<BTreeSet<Called>>,
    /// What ob says beside the message of each step that failed, with the node of
    /// the outermost graph that it is in. A look does not know that node.
    failed: RefCell<Vec<(Option<String>, Said)>>,
    /// Takes back that the call may have had an effect.
    begun: Cell<Option<Box<dyn FnOnce()>>>,
    together: Together,
    /// The calls that were cut off, or may go on.
    left: RefCell<Vec<Arc<Step>>>,
    /// What those of them that were cut off waited for, and what they leave at a server,
    /// in lines.
    waited: Rc<RefCell<Vec<String>>>,
}
impl Drop for Session {
    /// Nothing of a run goes on after its end, as far as ob can stop it.
    fn drop(&mut self) {
        self.together.wait();
        // A run that ended by itself has said how its calls count.
        let cut_off = !self.over.get();
        let mut go_on = BTreeSet::new();
        for step in self.left.take() {
            let goes_on = step.may_go_on();
            if goes_on {
                go_on.insert(step.name.clone());
            }
            // What goes on of a call that was not sent only opened the way for it.
            let known = !goes_on || step.not_sent.load(Ordering::SeqCst);
            if cut_off && known && step.did_nothing() {
                step.tells.did_nothing();
            }
            let mut waited = self.waited.borrow_mut();
            waited.extend(step.waited());
            waited.extend(step.left());
        }
        if cut_off {
            self.nothing_done();
        }
        if !go_on.is_empty() {
            invoke::steps_outlive(go_on.into_iter().collect());
        }
    }
}
/// The call of one step, for as long as the graph waits for it.
struct Open<'a> {
    session: &'a Session,
    step: Arc<Step>,
    ended: Cell<bool>,
}
impl Drop for Open<'_> {
    fn drop(&mut self) {
        if !self.ended.get() || self.step.may_go_on() {
            self.session.left.borrow_mut().push(self.step.clone());
        }
    }
}
impl Session {
    fn new(request: &BindingRequest) -> Self {
        Self {
            document: request.interface.clone(),
            binding: request.binding.clone(),
            has_context: request.context.is_some(),
            argument: invoke::document_argument(),
            seen: RefCell::default(),
            local: RefCell::default(),
            lookups: (Run::here().step()).map_or_else(Arc::default, |step| step.lookups.clone()),
            nest: Rc::default(),
            ledger: Rc::default(),
            over: Cell::default(),
            allowed: None,
            sent: Arc::default(),
            failed: RefCell::default(),
            begun: Cell::default(),
            together: Together::default(),
            left: RefCell::default(),
            waited: Rc::default(),
        }
    }

    /// What tells how far this got, also once it was dropped.
    fn so_far(&self) -> impl Fn() -> SoFar + 'static {
        let (ledger, nest) = (self.ledger.clone(), self.nest.clone());
        let waited = self.waited.clone();
        move || {
            let report = match nest.get() {
                Some(nest) => ledger.cancelled(nest),
                None => Report::refused(Stop::said(Cause::Cancelled, "it was cancelled")),
            };
            let mut lines = lines(&report);
            lines.extend_from_slice(&waited.borrow());
            SoFar {
                report: report.json(),
                lines,
            }
        }
    }

    fn begins(&self) {
        let begun = self.begun.take();
        let begun = begun.unwrap_or_else(|| Box::new(kinds::program_starting()));
        self.begun.set(Some(begun));
    }
    /// Takes that back if it is sure now that nothing was done.
    fn nothing_done(&self) {
        if self.ledger.is_clean()
            && let Some(take_back) = self.begun.take()
        {
            take_back();
        }
    }

    /// What the operations of the steps would run on this computer.
    fn programs(&self) -> BTreeMap<String, Runs> {
        let seen = self.seen.borrow();
        let runs = seen
            .iter()
            .filter_map(|(operation, seen)| Some((operation.clone(), seen.runs.clone()?)));
        runs.collect()
    }

    /// Its steps, with those that would send a stored sign-in.
    fn calls(&self) -> covered::Calls {
        let mut calls = covered::Calls::default();
        for (operation, seen) in &*self.seen.borrow() {
            match &seen.sends {
                Some(sends) => calls.sends.push(sends.clone()),
                None => calls.others.push(Called {
                    name: operation.clone(),
                    binding: seen.binding.clone(),
                }),
            }
        }
        calls
    }

    /// The end of the whole call, for its caller and in words.
    fn end(&self, ending: Ending, report: &Report) -> End {
        let (failed, message) = (self.failed.borrow(), message(report));
        let own = |(outer, said): &&(Option<String>, Said)| match outer {
            Some(_) => *outer == report.node,
            // A look goes on after it, and can find more.
            None => message.ends_with(&said.message),
        };
        let beside = failed.iter().find(own);
        let mut said = beside.map(|(_, said)| said.clone()).unwrap_or_default();
        said.message = message;
        said.details.splice(0..0, lines(report));
        let challenge = report.challenge();
        if ending == Ending::ContextRequired && matches!(challenge, Some((_, true))) {
            let why = "the description of what it needs is shortened, as it would be too long";
            said.details.push(why.into());
        }
        let (code, data) = match (ending, challenge) {
            (Ending::ContextRequired, Some((challenge, _))) => ("CONTEXT_REQUIRED", challenge),
            (Ending::Failed, _) => (FAILED, report.json()),
            (Ending::Cancelled, _) => ("ERR_CANCELLED", report.json()),
            _ => ("ERR_REFUSED", report.json()),
        };
        let error = InvocationError::new(code, Some(data))
            // What a step called a challenge is none. It did nothing all the same.
            .or_else(|_| InvocationError::new("ERR_REFUSED", Some(report.json())));
        (error.unwrap_or_else(|_| InvocationError::refused()), said)
    }

    /// Makes one call of ob invoke for `operation`, with these options, and gives
    /// `take` its output.
    async fn invoke(
        &self,
        operation: &str,
        options: Vec<String>,
        stdin: impl Read + Send + 'static,
        step: &Arc<Step>,
        take: impl AsyncFnMut(&[u8]) -> ControlFlow<()>,
    ) -> Result<Ended, String> {
        let open = Open {
            session: self,
            step: step.clone(),
            ended: Cell::default(),
        };
        let words: Vec<_> = (["ob", "invoke", "-F", "json", "--no-input"].into_iter())
            .map(str::to_owned)
            .chain(options)
            .chain(["--".into(), self.argument.clone(), operation.to_owned()])
            .collect();
        let ended = Arc::new(Mutex::new(None));
        let (step, around, end) = (step.clone(), Run::here(), ended.clone());
        let enter = move |entered: ob_tool::Entered| {
            let run = Run::given(entered.folder, stdin, entered.output, entered.messages);
            let run = (run.stopped_by(entered.stop))
                .for_step(step.clone(), &around)
                .inside(around);
            run.clone().within(|| {
                let warnings = Warnings::new(false, false, Rc::new(run));
                let words = crate::commands::root().try_get_matches_from(words);
                let mut words = words.expect("ob wrote these words");
                let (_, words) = words.remove_subcommand().expect("they name a command");
                let result = super::invoke(&words, &warnings);
                let failed = result.err().map(Failed::from);
                // Nobody reads the error of a call that was cut off.
                let nothing_done = failed.as_ref().is_some_and(|it| it.nothing_done);
                step.not_sent.store(nothing_done, Ordering::SeqCst);
                if failed.is_some() {
                    // Its last value can still wait for room.
                    step.tells.failed();
                }
                *end.lock().unwrap_or_else(PoisonError::into_inner) = Some(Ended {
                    failed,
                    warnings: warnings.into_added(),
                });
                let _ = step.gave_up.set(Run::here().gave_up());
            });
            0
        };
        let code = Code {
            enter: Box::new(enter),
            only_reads: false,
        };
        let folder = env::current_dir().map_err(|error| error.to_string())?;
        let limits = ob_tool::Limits::default();
        let started = ob_tool::enter(operation, code, folder, &limits, &self.together, take).await;
        // One that wrote what nobody could take was cut off too.
        open.ended
            .set(open.step.gave_up.get().is_some() || started.is_err());
        if let Err(NotStarted::Refused(why)) = started {
            return Err(why);
        }
        let ended = ended.lock().unwrap_or_else(PoisonError::into_inner).take();
        // Only a crash of its thread leaves nothing.
        Ok(ended.unwrap_or_else(|| Ended {
            failed: Some(Failed {
                code: "ERR_INVOKE_FAILED".into(),
                data: None,
                nothing_done: false,
                not_begun: false,
                said: Said {
                    message: "its call ended in a way that is not known".into(),
                    ..Said::default()
                },
            }),
            warnings: Vec::new(),
        }))
    }

    /// Calls `node`'s operation through the binding that was looked at.
    async fn step(
        &self,
        node: &Node,
        outer: &str,
        input: &mut Input,
        mut give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        let operation = &node.operation;
        let binding = self.seen.borrow()[&node.operation].binding.clone();
        let mut options = vec![format!("--binding={binding}")];
        let (values, stdin) = mpsc::channel(1);
        let first = input.next_for_forwarding().await;
        let mut given = usize::from(first.is_some());
        match first {
            None => {}
            Some(value) if input.is_whole() => options.push(format!("--input={}", value.text())),
            Some(value) => {
                options.push("--input=-".into());
                let sent = values.try_send(Some(value));
                sent.expect("there is room for the first of them");
            }
        }
        let mut name = format!("step {}", quoted(&node.name));
        if outer != node.name {
            name = format!("step {}: {name}", quoted(outer));
        }
        let step = Arc::new(Step::new(name, input.tells(), self));
        let stdin = Values {
            values: stdin,
            line: io::Cursor::default(),
        };
        let (mut line, mut unread) = (Vec::new(), None);
        // ob wrote it from a value that it had. As JSON, a text can be longer than
        // what ob takes from others.
        let mut limits = JsonLimits::default();
        limits.max_bytes = usize::MAX;
        let take = async |mut piece: &[u8]| {
            while let Some(end) = piece.iter().position(|byte| *byte == b'\n') {
                line.extend_from_slice(&piece[..end]);
                piece = &piece[end + 1..];
                let value = JsonValue::parse_with_limits(&line, limits);
                line.clear();
                let value = match value {
                    Ok(value) => value,
                    Err(why) => {
                        unread = Some(why);
                        return Break(());
                    }
                };
                if give(value).await.is_break() {
                    return Break(());
                }
            }
            line.extend_from_slice(piece);
            Continue(())
        };
        self.begins();
        let feed = async {
            while let Some(value) = input.next_for_forwarding().await {
                given += 1;
                if values.send(Some(value)).await.is_err() {
                    break;
                }
            }
            // The last value can have waited for room through a stop.
            // This ends the step's stdin. An individual attempt declining
            // further input does not turn genuine EOF into an interruption.
            if !input.tells().stopped() {
                let _ = values.send(None).await;
            }
            // An interrupted reader must wake even while the step finishes.
            drop(values);
            pending::<()>().await;
        };
        let ended = tokio::select! {
            ended = self.invoke(operation, options, stdin, &step, take) => ended,
            () = feed => unreachable!("it waits for the end of the call"),
        };
        // It has not started (OG-045).
        let ended = ended.map_err(Stop::not_begun)?;
        if let Some(why) = unread {
            let why = format!("ob cannot hand on what it gave: {why}");
            return Err(Stop::said(Cause::Host, why));
        }
        let mut warnings = ended.warnings;
        let (notes, hints) =
            std::mem::take(&mut *step.notes.lock().unwrap_or_else(PoisonError::into_inner));
        warnings.extend(notes.into_iter().enumerate().map(|(at, note)| {
            // The hints are of all the notes together.
            let hints = hints.iter().filter(|_| at == 0);
            let hints = hints.map(|hint| text::visible(hint).into_owned());
            Warning::new(text::visible(&note).into_owned()).hints(hints.collect())
        }));
        let name = &step.name;
        invoke::step_warns(warnings.into_iter().map(|it| it.of(name)).collect());
        match ended.failed {
            None if given > step.taken.load(Ordering::Relaxed) => Err(Stop::said(
                Cause::NotTaken,
                "it ended before it had taken all of its values",
            )),
            None => Ok(()),
            Some(failed) => {
                let failure = (Some(outer.to_owned()), failed.said.clone());
                self.failed.borrow_mut().push(failure);
                Err(failed.stop())
            }
        }
    }
}
impl Calls for Session {
    fn forwards_input(&self) -> bool {
        true
    }

    async fn call(
        &self,
        _: &str,
        node: &Node,
        outer: &str,
        input: &mut Input,
        give: impl AsyncFnMut(JsonValue) -> ControlFlow<()>,
    ) -> Result<(), Stop> {
        self.step(node, outer, input, give).await
    }
    async fn input_breaks_off(&self) -> Stop {
        let said = invoke::input_breaks_off().await;
        let stop = Stop::said(Cause::Input, &*said.message);
        self.failed.borrow_mut().push((None, said));
        stop
    }
}
/// Why a run ended, for a person, with the steps that lead there.
fn message(report: &Report) -> String {
    let (mut words, mut at) = (String::new(), report);
    loop {
        if let Some(node) = &at.node {
            words += &format!("step {}: ", quoted(node));
        }
        match (&at.stop.message, &at.stop.report, &at.stop.needs) {
            (Some(message), _, _) => return words + message,
            (None, Some(within), _) => at = within,
            (None, None, needs) => {
                // The first of the nodes is the one that is named already.
                let nodes = needs.iter().flat_map(|needs| needs.nodes.iter().skip(1));
                words.extend(nodes.map(|node| format!("step {}: ", quoted(node))));
                return words
                    + if needs.is_some() {
                        "it needs a context"
                    } else {
                        "it did not end well"
                    };
            }
        }
    }
}

impl Suppliers for Session {
    fn check_known(&self, nest: &Nest) -> Result<(), Box<Report>> {
        let Some(values) = invoke::graph_values() else {
            return Ok(());
        };
        nest.check_calls(CALLS)?;
        // Only refine the prediction while there is room to inspect
        // the complete group. This allowance never limits invocation.
        let mut remaining = CALLS.0;
        let mut bytes = SIZE.0;
        let mut checked = BTreeSet::new();
        nest.check_caller(|node, separate| {
            if invoke::graph_over() {
                return None;
            }
            let seen = self.seen.borrow();
            let supplier = seen.get(&node.operation)?;
            let check = supplier.check.as_ref()?;
            // The provider already established whether this plan uses values.
            // A fixed plan still has to form a valid command once.
            let fixed = matches!(supplier.takes, Takes::UniqueNames | Takes::Nothing);
            let separate = separate && !fixed;
            if !checked.insert((node.operation.clone(), separate)) {
                return None;
            }
            let group = if fixed { &[][..] } else { values.as_ref() };
            remaining = remaining.checked_sub(group.len().max(1))?;
            bytes = group
                .iter()
                .try_fold(bytes, |left, value| left.checked_sub(value.text().len()))?;
            let reason = check(group, separate, invoke::graph_over)?;
            if invoke::graph_over() {
                return None;
            }
            Some(match reason {
                kinds::InputProblem::Host(why) => Stop::not_begun(why),
                kinds::InputProblem::Refused(why) => Stop {
                    message: Some(why),
                    ..Stop::refused(None)
                },
            })
        })
    }

    fn checks_caller_input(&self) -> bool {
        invoke::graph_value().is_some()
    }

    async fn find_for_caller(&self, _: &str, node: &Node) -> Result<Found, Stop> {
        self.predict(node, invoke::graph_value()).await
    }

    async fn find(&self, _: &str, node: &Node) -> Result<Found, Stop> {
        self.predict(node, None).await
    }
}

impl Session {
    async fn predict(&self, node: &Node, value: Option<JsonValue>) -> Result<Found, Stop> {
        let operation = &node.operation;
        // One session, one immutable outer value. There are at most two
        // views of this operation: with that exact value or without it.
        let known = value.is_some();
        if let Some(found) = self.local.borrow().get(&(operation.clone(), known)) {
            return Ok(found.clone());
        }
        let name = format!("operation {}", quoted(operation));
        let mut step = Step::new(name, Arc::default(), self);
        step.direct_value = value;
        let step = Arc::new(step);
        let found = self.local_supplier(operation, &step).await?;
        let mut cache = self.local.borrow_mut();
        cache.insert((operation.clone(), known), found.clone());
        if !step.value_dependent.load(Ordering::Relaxed) {
            cache
                .entry((operation.clone(), !known))
                .or_insert_with(|| found.clone());
        }
        Ok(found)
    }
}
impl Session {
    async fn local_supplier(&self, operation: &str, step: &Arc<Step>) -> Result<Found, Stop> {
        if let Some(what) = missing(&self.document, operation) {
            return Err(Stop::said(Cause::Graph, format!("it names {what}")));
        }
        let words = vec!["--preflight".into()];
        let nothing = async |_: &[u8]| Continue(());
        let ended = self.invoke(operation, words, io::empty(), step, nothing);
        let ended = ended.await.map_err(|why| Stop::said(Cause::Host, why))?;
        // As a call of its own says it, before anything begins.
        if let Some(line) = step.chosen.get()
            && invoke::is_new(operation, line)
        {
            step.notice(line);
        }
        // Why a call would not do, if ob knows that already.
        let trouble = match ended.failed {
            None => None,
            Some(failed) => {
                self.failed.borrow_mut().push((None, failed.said.clone()));
                Some(match &*failed.code {
                    "CONTEXT_REQUIRED" => failed.stop(),
                    "ERR_BINDING_NOT_FOUND" | "ERR_BINDING_SELECTION_REQUIRED" => {
                        return Err(Stop::said(Cause::Supplier, failed.said.message));
                    }
                    _ => Stop::said(Cause::Host, failed.said.message),
                })
            }
        };
        let seen = step.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(seen) = seen.clone() else {
            assert!(trouble.is_some(), "a look that ends well has seen the step");
            return Ok(Found::Binding(Takes::NotSaid, Gives::NotSaid, trouble));
        };
        {
            let mut choices = self.seen.borrow_mut();
            if let Some(first) = choices.get(operation) {
                // A second local prediction must not replace the supplier
                // or the permission the first one was going to rely on.
                let same_permission = match (&first.sends, &seen.sends) {
                    (None, None) => true,
                    (Some(a), Some(b)) => {
                        a.key.same_entry(&b.key) && a.call == b.call && a.found.is(&b.found)
                    }
                    _ => false,
                };
                if first.binding != seen.binding
                    || !same_permission
                    || first.runs.is_some()
                    || seen.runs.is_some()
                    || first.graph != seen.graph
                    || first.takes != seen.takes
                    || first.gives != seen.gives
                {
                    return Err(Stop::said(
                        Cause::Host,
                        "the binding or its stored context changed while checking this operation",
                    ));
                }
            } else {
                choices.insert(operation.to_owned(), seen.clone());
            }
        }
        if seen.graph {
            let binding = self.document.binding(&seen.binding);
            let graph = read(&binding.expect("it was selected"));
            // As if it had been called, and had found that itself (OG-036).
            let graph = graph.map_err(|why| {
                let report = Report::refused(Stop::said(Cause::Graph, why));
                Stop {
                    report: Some(report),
                    ..Stop::refused(None)
                }
            })?;
            return Ok(Found::Graph(seen.binding, graph));
        }
        Ok(Found::Binding(seen.takes, seen.gives, trouble))
    }
}

/// The standard input of a step that takes several values: one line of JSON for
/// each, and its end only once somebody says that there is no more.
struct Values {
    values: mpsc::Receiver<Option<JsonValue>>,
    line: io::Cursor<Vec<u8>>,
}
impl Read for Values {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if self.line.position() == self.line.get_ref().len() as u64 {
            match self.values.blocking_recv() {
                Some(Some(value)) => {
                    self.line = io::Cursor::new(format!("{}\n", value.text()).into_bytes());
                }
                Some(None) => return Ok(0),
                None => return Err(io::Error::other("the graph has stopped")),
            }
        }
        self.line.read(into)
    }
}

impl BindingInvoker for Graphs {
    type Invoke<'a> = Pin<Box<dyn Future<Output = Result<(), InvocationError>> + 'a>>;
    type Preflight<'a> =
        Pin<Box<dyn Future<Output = Result<Option<ContextChallenge>, InvocationError>> + 'a>>;

    fn handle_invoke(
        &self,
        request: BindingRequest,
        io: ProviderIo,
        _: CancellationToken,
    ) -> Self::Invoke<'_> {
        Box::pin(async move {
            let (mut input, mut output) = io.split();
            let ended = self.call(&request, &mut input, &mut output).await;
            ended.map_err(|(error, said)| {
                output.report_diagnostic(Arc::new(said));
                error
            })
        })
    }

    fn handle_preflight(
        &self,
        request: BindingRequest,
        _: CancellationToken,
    ) -> Self::Preflight<'_> {
        Box::pin(async move {
            self.said.take();
            match self.look(&Session::new(&request)).await {
                Ok(_) => Ok(None),
                Err((error, said)) => {
                    self.said.replace(Some(said));
                    error.context_required().map(Some).ok_or(error)
                }
            }
        })
    }
}

impl KindDescriptor for Graphs {
    type Error = io::Error;
    type List<'a> = Ready<io::Result<Vec<KindSummary>>>;
    type Describe<'a> = Ready<io::Result<KindDescription>>;

    fn handle_list_kinds(&self, _: CancellationToken) -> Self::List<'_> {
        let summary = KindSummary::builder(KIND)
            .description(SUMMARY)
            .supports([INVOKE_BINDING])
            .build();
        let summary = summary.map_err(io::Error::other);
        ready(summary.map(|summary| vec![summary]))
    }

    fn handle_describe_kind(
        &self,
        _: DescribeKindRequest,
        _: CancellationToken,
    ) -> Self::Describe<'_> {
        let schema = |value: serde_json::Value| {
            JsonValue::parse(value.to_string()).expect("ob wrote this JSON")
        };
        let description = InvokeDescription::new(INVOKES, true).and_then(|invoke| {
            KindDescription::builder(KIND, SUMMARY)
                .supports([INVOKE_BINDING])
                .invoke(invoke)
                .binding_data(schema(binding_data()))
                .build()
        });
        ready(description.map_err(io::Error::other))
    }
}

fn binding_data() -> serde_json::Value {
    let end = |of: &str| json!({"type": "string", "minLength": 1, "description": of});
    json!({
        "type": "object",
        "properties": {
            "nodes": {
                "type": "object",
                "description": "The steps, by their names.",
                "minProperties": 1,
                "propertyNames": {"pattern": "^[^$]"},
                "additionalProperties": {
                    "type": "object",
                    "properties": {
                        "operation": {
                            "type": "string",
                            "minLength": 1,
                            "description": "The key of an operation of this document."
                        },
                        "inputValueDistribution": {
                            "enum": ["corresponding", "independent", "shared"],
                            "description": "By default (corresponding), values from one call go into one call. Independent gives each value a call of its own. Shared uses one call across all incoming edges."
                        }
                    },
                    "patternProperties": {"^x-": true},
                    "required": ["operation"],
                    "additionalProperties": false
                }
            },
            "edges": {
                "type": "array",
                "description": "Where values go. Each is a pair of names.",
                "minItems": 1,
                "uniqueItems": true,
                "items": {
                    "type": "array",
                    "prefixItems": [
                        end("A step, or $input for what the caller gives."),
                        end("A step, or $output for what the caller gets.")
                    ],
                    "items": false,
                    "minItems": 2
                }
            }
        },
        "patternProperties": {"^x-": true},
        "required": ["nodes", "edges"],
        "additionalProperties": false
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_shows_failed_and_interrupted_graphs_by_path() {
        let mut outer = Report::refused(Stop::of(Cause::Call));
        let mut child = Report::refused(Stop::of(Cause::Cancelled));
        let done = Count {
            completed: 1,
            no_effect: 0,
            may_have_acted: 0,
        };
        child.calls.push(("receive".into(), done));
        outer.node = Some("a/b".into());
        outer.calls.push((
            "a/b".into(),
            Count {
                completed: 0,
                no_effect: 1,
                may_have_acted: 2,
            },
        ));
        outer.stop.report = Some(child.clone());
        outer.within.push(("a".into(), *child));
        outer.within[0].1.calls[0].0 = "b/receive".into();
        outer.within[0].1.asked_again.push("line\n".into());
        assert_eq!(
            lines(&outer),
            [
                r#"step "a/b" had no effect once and may have acted 2 times"#,
                r#"nested report 1 for step "a/b" (stopping call, cause cancelled)"#,
                r#"  step "a/b" / "receive" completed"#,
                r#"nested report 2 for step "a" (within the graph, cause cancelled)"#,
                r#"  step "a" / "b/receive" completed"#,
                r#"  step "a" / "line\n" was asked a second time, after its sign-in was rejected"#,
            ]
        );
        outer.stop = Stop::of(Cause::Cancelled);
        assert_eq!(lines(&outer)[2], r#"  step "a" / "b/receive" completed"#);
    }

    #[test]
    fn recovery_separates_parallel_reports_at_the_same_path() {
        let mut parent = Report::refused(Stop::of(Cause::Call));
        let mut child = Report::refused(Stop::of(Cause::Call));
        parent.node = Some("same".into());
        child.calls.push((
            "sink".into(),
            Count {
                completed: 1,
                ..Count::default()
            },
        ));
        parent.stop.report = Some(child);
        let mut active = Report::refused(Stop::of(Cause::Cancelled));
        parent.within.push(("same".into(), *active.clone()));
        active.calls.push((
            "sink".into(),
            Count {
                may_have_acted: 1,
                ..Count::default()
            },
        ));
        parent.within.push(("same".into(), *active));
        assert_eq!(
            lines(&parent),
            [
                r#"nested report 1 for step "same" (stopping call, cause call)"#,
                r#"  step "same" / "sink" completed"#,
                r#"nested report 2 for step "same" (within the graph, cause cancelled)"#,
                r#"nested report 3 for step "same" (within the graph, cause cancelled)"#,
                r#"  step "same" / "sink" may have acted"#,
            ]
        );
    }

    #[test]
    fn recovery_keeps_both_children_when_the_parent_is_cancelled() {
        let mut parent = Report::refused(Stop::of(Cause::Cancelled));
        let mut child = Report::refused(Stop::of(Cause::Call));
        child.node = Some("where".to_string());
        child.stop.outcome = Some(ob_graph::Outcome::Failed);
        parent.within.push(("inner".into(), *child));
        parent
            .within
            .push(("inner".into(), *Report::refused(Stop::of(Cause::Cancelled))));
        parent.asked_again.push("a/b".into());
        let shown = lines(&parent);
        assert_eq!(shown.len(), 3);
        assert!(shown[0].contains("may combine several paths"));
        assert!(shown[1].contains(r#"cause call at step "where", stopping call outcome failed"#));
        assert!(shown[2].contains("nested report 2"));
        assert!(shown[2].contains("cause cancelled"));
    }

    #[test]
    fn recovery_announces_omissions_for_wide_deep_and_long_reports() {
        let empty = || Report::refused(Stop::of(Cause::Cancelled));
        assert!(lines(&empty()).is_empty());
        let mut r = empty();
        r.asked_again = vec!["a".into(); 300];
        let bounded = |r: &Report| {
            let out = lines(r);
            assert!(out.len() <= 256 && out.join("\n").len() <= 60 << 10);
            assert!(out.last().unwrap().contains("omitted"));
        };
        bounded(&r);
        r.asked_again = vec!["\n".repeat(60000)];
        bounded(&r);
        r.asked_again = vec!["a".into()];
        for _ in 0..40 {
            let mut parent = empty();
            parent.within.push(("n".into(), *r));
            r = parent;
        }
        bounded(&r);
    }

    /// At the limit, and a millisecond over.
    #[tokio::test(start_paused = true)]
    async fn a_look_may_take_as_long_as_ob_says() {
        assert_eq!((LOOK.0.as_secs(), TIME.0.as_secs()), (120, 86_400));
        let (limit, why) = LOOK;
        for (over, says) in [(0, "found"), (1, why)] {
            let look = async {
                tokio::time::sleep(limit + Duration::from_millis(over)).await;
                Err(Report::refused(Stop::said(Cause::Graph, "found")))
            };
            let report = in_time(look, Some(LOOK)).await.unwrap_err();
            assert_eq!(report.stop.message.as_deref(), Some(says));
        }
    }

    fn pairs(names: &[&str], value: &str) -> Vec<(String, String)> {
        let names = names.iter().map(|&name| (name.into(), value.into()));
        names.collect()
    }
    /// What a person was shown of a program: one that ob talks to, unless `variables` are
    /// all that it gets.
    fn shown(file: &str, variables: Option<&[&str]>, fixed: &str) -> Outlined {
        Outlined {
            file: file.into(),
            folder: "/".into(),
            environment: variables.map(|names| names.iter().map(|&it| it.into()).collect()),
            talks: variables.is_none().then(|| kinds::Added {
                from_context: vec!["KEY".into()],
                fixed: pairs(&["LEVEL"], fixed),
            }),
            fixed: ob_usage::Outline {
                words: vec![Part::Fixed("one".into())],
                stdin: None,
            },
        }
    }
    fn allowed(programs: Vec<Outlined>) -> Allowed {
        Allowed {
            programs,
            says: BTreeSet::new(),
        }
    }
    fn start<'a>(file: &'a str, words: &'a [String]) -> ob_tool::Start<'a> {
        ob_tool::Start {
            name: "tool",
            file: Path::new(file),
            words,
            input: None,
            folder: Path::new("/"),
            environment: None,
            talks: None,
        }
    }

    /// Another file, and the same one with a variable that nobody was shown, or without
    /// one. Its words can come from the input.
    #[test]
    fn a_yes_holds_for_a_file_with_its_variables() {
        let allowed = allowed(vec![
            shown("/a", Some(&["A", "B"]), ""),
            shown("/b", None, "1"),
        ]);
        for (file, gets, may) in [
            ("/a", Some(&["B", "A"][..]), true),
            ("/a", Some(&["A"]), false),
            ("/a", Some(&["A", "B", "C"]), false),
            ("/a", None, false),
            ("/b", Some(&["A", "B"]), false),
            // It was shown as one that ob talks to.
            ("/b", None, false),
            ("/c", None, false),
        ] {
            let gets = gets.map(|names| pairs(names, "v"));
            let words = ["other".to_owned()];
            let start = ob_tool::Start {
                environment: gets.as_deref(),
                ..start(file, &words)
            };
            assert_eq!(allowed.has(&start), may, "{file} {gets:?}");
        }
    }

    fn with<'a>(
        withheld: &'a [(String, String)],
        shown: &'a [(String, String)],
    ) -> Option<ob_tool::Added<'a>> {
        Some(ob_tool::Added { withheld, shown })
    }
    /// Two steps talk to the same file, and a person was shown one of them. The other one
    /// differs in one thing alone.
    #[test]
    fn a_yes_to_a_program_that_ob_talks_to_holds_for_all_that_was_shown() {
        let one = || shown("/b", None, "1");
        let other = || shown("/b", None, "2");
        let key = pairs(&["KEY"], "secret");
        let level = pairs(&["LEVEL"], "2");
        let words = ["one".to_owned()];
        let second = ob_tool::Start {
            talks: with(&key, &level),
            ..start("/b", &words)
        };
        assert!(!allowed(vec![one()]).has(&second));
        let both = allowed(vec![one(), other()]);
        assert!(both.has(&second));

        let path = pairs(&["PATH"], "secret");
        for (talks, may) in [
            // The value of KEY was not shown, and it can be missing.
            (with(&[], &level), true),
            (with(&path, &level), false),
            (with(&key, &[]), false),
            // What the source sets is not what comes from context.
            (with(&level, &[]), false),
            (None, false),
        ] {
            assert_eq!(both.has(&ob_tool::Start { talks, ..second }), may);
        }
        let more = ["one".to_owned(), "two".to_owned()];
        for words in [&more[..], &[]] {
            assert!(!both.has(&ob_tool::Start { words, ..second }));
        }
        let folder = Path::new("/other");
        assert!(!both.has(&ob_tool::Start { folder, ..second }));
        // A program that gets all of its input from the start is another one.
        assert!(!allowed(vec![shown("/b", Some(&[]), "")]).has(&second));
    }
}

#[cfg(test)]
#[path = "../../tests/support/step_deadline.rs"]
mod step_deadline;
