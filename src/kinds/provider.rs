use super::{LeadsTo, SourceNote, declared::Declared};

use exact_json_value::decimal::Decimal;
use openbindings::{Binding, ConformantDocument, JsonRef, JsonValue};
use openbindings_context::{Context, ContextChallenge};
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CanActOnKind, InvocationError, ProviderIo,
};
use openbindings_kind_description::{
    CancellationToken, CheckFailure, CheckResult, CheckSourceRequest, DescribeKindRequest,
    KindDescription, KindDescriptor, KindSummary, SourceChecker,
};
use openbindings_source_pull::{PullFailure, PullNotice, PullOutcome, PullRequest, SourcePuller};
use std::{borrow::Cow, collections::BTreeSet, future::Future, io, pin::Pin, rc::Rc};

// SDK roles have borrowed associated futures and cannot be made into trait
// objects. Erase only the callables internally. The public boundary uses the
// SDK traits, including their checked blanket extensions, for every provider.
type Job<T> = Pin<Box<dyn Future<Output = T>>>;
type Call<A, T> = Rc<dyn Fn(A, CancellationToken) -> Job<T>>;
type Result<T> = io::Result<T>;
type Check = std::result::Result<CheckResult, CheckFailure<io::Error>>;
type Pull = std::result::Result<PullOutcome, PullFailure<io::Error>>;
type Invoke<T> = std::result::Result<T, InvocationError>;

type ValueCheck =
    Rc<dyn Fn(&BindingRequest, &JsonValue, &CancellationToken) -> Invoke<Option<ContextChallenge>>>;
type SingleInput = Rc<dyn Fn(&Binding) -> bool>;
type InvokeCall = Call<(BindingRequest, ProviderIo), Invoke<()>>;
/// The input members that a binding uses, or none where it uses all of them or
/// the kind cannot tell.
pub(super) type UsedInput = Rc<dyn Fn(&Binding) -> Option<BTreeSet<String>>>;
/// What a binding that reads no input members accepts. In a graph, check each
/// arrival before discarding it and count only admitted values as taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unused {
    /// It has no input at all, so any value will do.
    Any,
    /// It reads no members, but rejects duplicate names anywhere in a supplied value.
    UniqueNames,
}
pub(super) type UnusedInput = Rc<dyn Fn(&Binding) -> Option<Unused>>;
pub(super) type BindingRule = Rc<dyn Fn(&ConformantDocument, &str) -> BindingCheck>;
pub type InvocationBindingRule =
    Rc<dyn Fn(&ConformantDocument, &str, Option<&Context>) -> InvocationBindingCheck>;

pub enum InvocationBindingCheck {
    Checked(BindingCheck),
    /// What rules out this candidate when choosing among bindings. A call
    /// through this binding alone lets the kind report it.
    Refused(BindingCheck),
    /// The binding fails without a context that remedies this problem. When `relayed`, a
    /// call through this binding alone lets the kind report it.
    NeedsContext {
        problem: BindingProblem,
        relayed: bool,
    },
}
/// The completed attempt, or the input-independent check that predicted refusal.
#[derive(Clone, Copy)]
pub enum CallEnd<'a> {
    Invocation {
        completed_without_output: bool,
        error: Option<&'a InvocationError>,
        control: &'a openbindings_invocation::InvocationControl,
    },
    Challenge(&'a ContextChallenge),
    Preflight(&'a BindingRequest, &'a CancellationToken),
}

/// Commands available to the caller, rendered with the current document and context.
pub trait CallHints {
    /// A step may receive an upstream operation's result, even when the
    /// caller gave the graph an entirely different value.
    fn step_input(&self) -> bool {
        false
    }
    fn binding(&self) -> Option<&openbindings::Binding> {
        None
    }
    fn context(&self) -> Option<&JsonValue> {
        None
    }
    fn stored_context(&self) -> Option<&openbindings_context::Context> {
        None
    }
    /// Where to correct a credential supplied with the call, if known.
    fn supplied_credential_repair(&self, _shown: &str) -> Option<String> {
        None
    }
    fn destination(&self) -> Option<String>;
    fn supplied_destination(&self) -> Option<String>;
    /// How to replace the stored credential at `pointer`, said as `shown`.
    fn stored_credential_repair(&self, _pointer: &str, _shown: &str) -> Option<String> {
        None
    }
    fn show(&self, part: &str) -> Option<String> {
        let _ = part;
        None
    }
    fn check_source(&self) -> String;
    fn add_source(&self) -> Option<String>;
    fn readd_source(&self, options: &str) -> Option<String>;
    fn apply_binding(&self) -> String;
    fn source_location(&self, member: &str) -> Option<String>;
}
/// The source's data, and the data of the bindings to look at. Without them it
/// is about everything that the source describes.
type ReachOf = Rc<dyn Fn(Option<JsonRef<'_>>, Option<&[JsonRef<'_>]>) -> super::Reach>;
/// One call as it was, and as it is.
type Recall = Rc<dyn Fn(super::CallData<'_>, super::CallData<'_>) -> super::Recalled>;
/// What the data of a binding calls, in few words of the kind.
type CallName = fn(JsonRef<'_>) -> Option<String>;
/// What the data of a source says of the call that a binding with this data makes.
type SaidOf = fn(JsonRef<'_>, JsonRef<'_>) -> Option<JsonValue>;
/// The kind's context, as stored for a source with this data. None where it is
/// not the kind's.
type HeldBy = fn(JsonRef<'_>, Option<JsonRef<'_>>) -> Option<super::Held>;
/// A task that a server may go on with while the caller does not know its id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftTask {
    pub server: String,
    pub task: String,
}
type HandedOver = fn(&openbindings_invocation::InvocationControl) -> Option<LeftTask>;
type Explain = Rc<dyn Fn(CallEnd<'_>, Option<&dyn CallHints>) -> Explanation>;
/// Whether a call of a binding can give several output values, if it can tell.
type SeveralOutputs = Rc<dyn Fn(&Binding) -> Option<bool>>;
/// Pure input validation in a separate host thread.
pub enum InputProblem {
    Refused(String),
    Host(String),
}
/// The caller supplies a single complete group or independent singletons.
/// A plan known to ignore values is inspected once with an empty group.
pub type InputCheck =
    std::sync::Arc<dyn Fn(&[JsonValue], bool, fn() -> bool) -> Option<InputProblem> + Send + Sync>;
type StaticCheck = Rc<dyn Fn(&Binding) -> Option<InputCheck>>;
/// The program file that a call would start.
type OutlineOf = Rc<dyn Fn(&BindingRequest) -> Option<super::Outlined>>;
/// What a call with these input values would run on this computer, or the end
/// that the call would have instead.
type Plan = Rc<
    dyn Fn(
        &BindingRequest,
        &[JsonValue],
    ) -> std::result::Result<super::Planned, Box<(InvocationError, Explanation)>>,
>;
/// What a kind whose calls can run programs on this computer tells of them. All of
/// it comes together, so that no kind can plan a program and leave out that it
/// runs one.
#[derive(Clone)]
pub struct RunsPrograms {
    pub sources: RunsFor,
    /// What such a source calls its program, for a person. Where the kind cannot
    /// read that, the name of what it could not read, such as "Usage file".
    pub named: NameProgram,
    /// The program file that a call would start.
    pub outline: OutlineOf,
    pub plan: Plan,
    /// Only a pure check of already supplied values. No context, I/O, or expression evaluation.
    pub static_check: Option<StaticCheck>,
    /// Whether the plan depends on the input. If not, a preflight reads none for it, and
    /// so waits for none.
    pub plan_reads_input: bool,
}
/// The sources whose calls run a program.
#[derive(Clone, Copy)]
pub enum RunsFor {
    All,
    /// Those of which `which` says so. The calls of the others go to a server, and a
    /// kind that has such sources has to tell where to: for an interface from an
    /// address, ob judges that before the call begins.
    These {
        /// ob asks it often, so it reads nothing but the source's data. Where the data
        /// does not tell, the answer is yes.
        which: fn(Option<JsonRef<'_>>) -> bool,
        leads_to: LeadTo,
    },
}
impl RunsFor {
    fn has(self, source: Option<JsonRef<'_>>) -> bool {
        match self {
            Self::All => true,
            Self::These { which, .. } => which(source),
        }
    }
}
type NameProgram = Rc<dyn Fn(Option<JsonRef<'_>>) -> std::result::Result<String, &'static str>>;
type TargetInput = Rc<dyn Fn(Option<&JsonValue>, &JsonValue) -> Option<super::Takes>>;
type CarrierOf = Rc<dyn Fn(&InvocationError) -> Option<Carrier>>;
/// A sentence on a whole binding.
type BindingNote = fn(&Binding) -> Option<String>;
/// Binding data a kind can explain regardless of its verdict. Each note
/// identifies the value it describes within that data.
type BindingNotes = for<'a> fn(JsonRef<'a>) -> Vec<(JsonRef<'a>, String)>;
type BindingDiagnostic = fn(JsonRef<'_>) -> Option<serde_json::Map<String, serde_json::Value>>;
/// What a kind shows of its choices, for the source that they are stored for.
type PublicChoices = for<'a> fn(Option<JsonRef<'a>>) -> ShownChoice<'a>;
pub type ShownChoice<'a> = Box<dyn Fn(&str, JsonRef<'_>) -> Option<JsonValue> + 'a>;
type UnacceptedChoice = fn(&ContextChallenge, &JsonValue) -> Option<&'static str>;
type StoredChallenge = Rc<
    dyn Fn(
        &openbindings::Binding,
        &ContextChallenge,
        &Context,
        &CancellationToken,
    ) -> Option<(Option<ContextChallenge>, Context)>,
>;
type ProtectChoice =
    fn(&ContextChallenge, &JsonValue, Option<&Rejected>) -> Option<ProtectedChoice>;
type StoredEntries = fn(&ContextChallenge, &JsonValue) -> Vec<String>;
type ContextWarnings = fn(Option<JsonRef<'_>>, &JsonValue) -> Vec<SourceNote>;
type UnusedChoice = fn(&Binding, &JsonValue) -> Option<String>;
type LeftOut = fn(&JsonValue, &JsonValue) -> Option<String>;
type LeadTo = fn(&Binding, Option<&JsonValue>) -> Vec<LeadsTo>;
type ProtectInput = fn(&Binding, Option<&JsonValue>);
/// Why a delegate's operation cannot be called, None where it can.
type Unrouted = Rc<dyn Fn(&'static str) -> Job<Option<super::Cause>>>;
/// Given a document, a source key and bindings of that source, what the
/// description establishes for each binding's request body format when its
/// data names none. None when one of them may take such a format and the
/// kind cannot read the source in full, as past a size limit.
type ElectedFormats = fn(&ConformantDocument, &str, &[&str]) -> Option<Vec<Election>>;

/// What a description establishes for the request body format of one
/// binding whose data names none. It describes the description, and a call
/// may still be unable to send the format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Election {
    /// The one format the description establishes.
    Format(String),
    /// The description leaves the format of the body, required or
    /// optional, to the binding. A call that supplies the body is refused.
    Open,
    /// Nothing to compare. The binding names a format, its target takes no
    /// such body, or the kind's binding check judges it.
    NotCompared,
}

/// A binding whose request body format, elected without its own choice,
/// differs between two documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatChange {
    pub binding: String,
    pub was: String,
    /// None when the new description leaves the format open.
    pub now: Option<String>,
}

/// The format changes between two documents, and whether a binding went
/// uncompared because the kind could not read either source in full.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FormatChanges {
    pub changed: Vec<FormatChange>,
    pub uncompared: bool,
}

/// Where a call through a delegate failed before the delegate could answer
/// it: the delegate's own binding, which ob calls it through, and that
/// binding's kind, whose definition governs the failure's code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carrier {
    /// The binding and the delegate it belongs to, in ob's words, such as
    /// `binding invokeBinding.http of delegate d_0001 (Mini Invoker)`.
    pub subject: String,
    /// The kind of that binding's source; empty when no binding was chosen.
    pub kind: String,
    /// What is wrong with the delegate's answer, when that ended the call,
    /// or how the call ended without one, in ob's words, said after ob's
    /// sentence about the call.
    pub why: Option<String>,
    /// The lines below that sentence: each problem of the answer.
    pub details: Vec<String>,
    /// That the delegate could not be asked, and why, as ob's whole sentence
    /// about the call, when the kind carrying it asked for context, which ob
    /// never sends a delegate.
    pub unasked: Option<String>,
    /// What the built-in kind carrying the call told ob of its failure
    /// through its hooks, when it told anything.
    pub explanation: Option<Explanation>,
}

/// What the kind knows about the context the service asked for again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    pub said: String,
    /// Names of the rejected values, including any without a context pointer.
    pub carried: Vec<String>,
    /// JSON Pointers into the context carried by this attempt.
    pub held: Vec<String>,
}

/// The rejected choice still governs the call.
pub struct ProtectedChoice {
    /// A challenge that asks only for replacements within this choice, when available.
    pub reask: Option<ContextChallenge>,
    /// How a call carries the choice a context makes, such as `with key`.
    pub with: Box<dyn Fn(&JsonValue) -> String>,
}

/// How a call ended, in two parts: ob says between them whether the call may
/// have taken effect, before any words that it relays.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ending {
    pub how: String,
    /// The reason, with what separates it from `how`.
    pub why: String,
}

/// A kind's local explanation of one ended call. Only the provider interprets
/// its diagnostic and decides which observations matter to the caller.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Explanation {
    /// Extra words after ob's description of the outcome.
    pub words: Option<String>,
    /// A complete description when the kind knows how the call ended.
    pub outcome: Option<Ending>,
    pub details: Vec<String>,
    /// Details for the JSON report whose cause is already in the text message.
    pub json_details: Vec<String>,
    /// Detail lines for the text report. The kind supplies their machine form in `diagnostic`.
    pub text_details: Vec<String>,
    /// Text lines for an error that leaves a choice open. A terminal's menu
    /// already says what they say. With [Self::unoffered_choice], what a person can
    /// choose instead.
    pub open_choice: Vec<String>,
    /// A text line that names the one login a call can take, and what it lacks.
    /// A terminal's question already names it.
    pub missing_login: Option<String>,
    /// A text detail the host prints only once across context questions.
    pub context_note: Option<String>,
    pub hints: Vec<String>,
    pub unreached: bool,
    /// [Self::words] already say that the call was not sent, and where to.
    pub names_unsent: bool,
    /// The binding attempt reached its own time limit.
    pub attempt_timed_out: bool,
    /// The kind observed the connection close before a response arrived.
    pub connection_lost_before_response: bool,
    pub service_answered: bool,
    /// The kind established that the request was rejected before this challenge.
    pub request_rejected: bool,
    /// An anonymous request reached the service and received a challenge.
    pub anonymous_rejected: bool,
    pub rejected: Option<Rejected>,
    /// The kind asked for a replacement for a value the context supplied.
    pub context_refused: bool,
    /// A supplied choice this operation does not offer, and its public label.
    pub unoffered_choice: Option<(&'static str, String)>,
    /// What to say if this attempt dispatched a request after a rejection.
    pub retry_note: Option<String>,
    /// Lines the kind reports alongside a result. Each is escaped for display.
    pub notes: Vec<String>,
    /// A successful outcome worth reporting with the kind's facts.
    pub success_note: Option<serde_json::Map<String, serde_json::Value>>,
    /// Another value from context could let the call through. The host says how a person
    /// gives one, after [`Self::hints`].
    pub another_value: Option<AnotherValue>,
    /// The service can have begun with the call before it refused it. A person looks for that
    /// first.
    pub refused_late: bool,
    /// The error is what the operation itself answered, such as a tool's word that it failed.
    /// ob gives that as it came, and masks what context gave in the data of any other error.
    pub operations_own: bool,
    /// Kind-specific facts. The provider labels these with its kind.
    pub diagnostic: Option<serde_json::Map<String, serde_json::Value>>,
}

/// What a value from context needs before a call can use it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnotherValue {
    /// The source takes one already.
    Taken,
    /// The source has to say first that it takes one, so a person has to change the document.
    Undeclared,
}

impl Explanation {
    /// A successful call can have an effect and still give no output value.
    /// Each kind supplies what it observed and only the explanation it can
    /// support. Skip the notice where the document asks for no output.
    pub(super) fn left_out(
        &mut self,
        binding: &Binding,
        had: &str,
        detail: &str,
    ) -> Option<&mut serde_json::Map<String, serde_json::Value>> {
        let expression = binding.value().at("/data/output")?.as_str()?;
        let empty = matches!(expression.trim(), "()");
        let operation = binding.operation();
        match operation.value().get("output") {
            Some(output) if output.as_bool() == Some(false) => return None,
            None if empty => return None,
            _ => {}
        }
        let note = format!(
            "binding {} gave no output value, although {had}. {detail}",
            binding.key()
        );
        self.notes.push(note.clone());
        let fields = self.success_note.get_or_insert_with(Default::default);
        fields.insert("note".into(), note.into());
        Some(fields)
    }
}

/// A failed call's error and what the built-in kind that carried it told
/// ob of it, kept together inside an `io::Error`, as a delegate's call
/// carried by that kind reports them. [invocation_error] still finds the
/// error.
#[derive(Debug, Clone)]
pub struct Explained {
    pub error: InvocationError,
    pub explanation: Explanation,
}

impl std::fmt::Display for Explained {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for Explained {}

/// What the built-in kind that carried the call ending in `error` told ob
/// of its failure, when it told anything.
pub fn explanation(error: &io::Error) -> Option<&Explanation> {
    Some(&error.get_ref()?.downcast_ref::<Explained>()?.explanation)
}

/// Binding data that breaks a rule of its kind the descriptor's schema
/// cannot state, such as a target its source's document does not hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingProblem {
    /// The qualified kind code for the failed rule.
    pub code: String,
    /// A JSON Pointer into the binding's data, or none if the problem is not there
    /// or the kind does not say where.
    pub at: Option<Cow<'static, str>>,
    /// The check's summary for the host.
    pub message: String,
    pub hint: Option<String>,
    pub explanation: Option<BindingExplanation>,
}

impl BindingProblem {
    pub fn at(&self) -> &str {
        match &self.explanation {
            Some(detail) => &detail.at,
            None => self.at.as_deref().unwrap_or_default(),
        }
    }

    /// Where in the binding's data the problem is, if it is there.
    pub fn in_data(&self) -> Option<&str> {
        match &self.explanation {
            Some(detail) => (detail.remedy.kind == "bindingData").then_some(&*detail.at),
            None => self.at.as_deref(),
        }
    }

    pub fn message(&self) -> &str {
        self.explanation
            .as_ref()
            .map_or(&self.message, |detail| &detail.message)
    }

    pub fn remedy(&self) -> Option<&BindingRemedy> {
        self.explanation.as_ref().map(|detail| &detail.remedy)
    }

    pub fn source_remedy(&self) -> Option<&BindingRemedy> {
        self.remedy()
            .filter(|remedy| matches!(remedy.kind, "description" | "resource"))
    }
}

/// The kind's full finding for a caller diagnosing binding data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingExplanation {
    pub at: String,
    pub message: String,
    pub remedy: BindingRemedy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingRemedy {
    pub kind: &'static str,
    pub target: String,
}

/// A kind's answer for binding data against its rule beyond the
/// descriptor's schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingCheck {
    /// The data meets the rule, or the kind states no such rule.
    Met,
    /// The data breaks it.
    Problem(BindingProblem),
    /// The kind could not tell without reading what the check does not
    /// read, such as a document its source references rather than embeds.
    NotChecked(Unchecked),
    /// This ob cannot call a binding with the data, for example when the
    /// server uses an unsupported protocol. It is a warning about data that
    /// the kind's schema accepts, which never changes the result. The rule
    /// does not look at the schema: whoever asks it does that.
    Uncallable(Uncallable),
}

/// Why this ob cannot call a binding. It says nothing about the kind's schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uncallable {
    /// A JSON Pointer into the binding's data, at what this ob cannot use.
    pub at: &'static str,
    /// Why, as the kind gives it, such as a code it defines, said in a
    /// final parenthesis.
    pub reason: String,
    pub problem: Option<BindingProblem>,
}

impl Uncallable {
    /// The sentence about `subject`, such as `binding getNote.http's data`,
    /// once the kind's schema has accepted that data: lowercase, no final period.
    pub fn sentence(&self, subject: &str) -> String {
        if let Some(problem) = &self.problem {
            return format!(
                "{subject} satisfies its kind's schema, but this ob cannot call it: {}",
                problem.message()
            );
        }
        format!(
            "{subject} satisfies its kind's schema, but this ob cannot call it ({})",
            self.reason
        )
    }
}

/// What a binding check left unchecked, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unchecked {
    /// A JSON Pointer into the binding's data, at what was not checked.
    pub at: &'static str,
    /// What was not checked, in ob's words, such as `target`.
    pub what: &'static str,
    /// Why, in ob's words, said of the binding's source: lowercase, no
    /// final period, such as `references its OpenAPI document instead of
    /// embedding it`.
    pub why: String,
    /// Whether pull could check what validate left unchecked.
    pub pull_checks: bool,
    /// The code the kind gave for why, when it gave one, such as
    /// `openbindings.openapi.document-retrieval-unimplemented`.
    pub code: Option<String>,
}

impl Unchecked {
    /// The sentence about `subject`, such as `binding getNote.http's
    /// target`, with source `source`: lowercase, no final period.
    pub fn sentence(&self, subject: &str, source: &str) -> String {
        format!("{subject} was not checked: source {source} {}", self.why)
    }
}

// Presentation only. The SDK has already checked the provider's answer.
type PullNoticeReader = Rc<dyn Fn(&JsonValue, usize, &CancellationToken) -> Option<PullNotice>>;

#[derive(Clone)]
pub struct Provider {
    pull_notice: Option<PullNoticeReader>,
    kind: String,
    origin: String,
    advertised: Option<KindSummary>,
    list: Call<(), Result<Vec<KindSummary>>>,
    describe: Call<DescribeKindRequest, Result<KindDescription>>,
    check: Option<Call<CheckSourceRequest, Check>>,
    pull: Option<(Decimal, Call<PullRequest, Pull>)>,
    invoke: Option<(Decimal, InvokeCall)>,
    value_check: Option<ValueCheck>,
    preflight: Option<Call<BindingRequest, Invoke<Option<ContextChallenge>>>>,
    binding_check: Option<BindingRule>,
    used_input: Option<UsedInput>,
    unused_input: Option<UnusedInput>,
    declared: Rc<Declared>,
    invocation_binding_check: Option<InvocationBindingRule>,
    binding_notes: Option<BindingNotes>,
    media_note: Option<BindingNote>,
    preflight_note: Option<BindingNote>,
    binding_diagnostic: Option<BindingDiagnostic>,
    explain: Option<Explain>,
    preflight_detail: Option<fn(&InvocationError) -> Option<&'static str>>,
    programs: Option<RunsPrograms>,
    several_outputs: Option<SeveralOutputs>,
    reach: Option<ReachOf>,
    held: Option<HeldBy>,
    said: Option<SaidOf>,
    handed_over: Option<HandedOver>,
    recall: Option<Recall>,
    explain_finding: Option<super::ExplainFinding>,
    reader: Option<Rc<dyn super::DescriptionReader>>,
    target_input: Option<TargetInput>,
    carrier: Option<CarrierOf>,
    unrouted: Option<Unrouted>,
    destination: Option<(&'static str, &'static str)>,
    choices: &'static [&'static str],
    login_choice: Option<&'static str>,
    unaccepted_choice: Option<UnacceptedChoice>,
    show_choices: Option<PublicChoices>,
    stored_challenge: Option<StoredChallenge>,
    protect_choice: Option<ProtectChoice>,
    stored_entries: Option<StoredEntries>,
    context_warnings: Option<ContextWarnings>,
    unused_choice: Option<UnusedChoice>,
    left_out: Option<LeftOut>,
    leads_to: Option<LeadTo>,
    call_name: Option<(CallName, &'static [&'static str])>,
    context_summary_group: Option<(&'static str, usize, &'static str)>,
    protect_input: Option<ProtectInput>,
    elected_formats: Option<(ElectedFormats, &'static str)>,
    preview: bool,
    one_for_binding: Option<SingleInput>,
    complete_input: bool,
    carries_frames: bool,
    makes_calls: bool,
    credentials_bound: bool,
    credential_aliases: bool,
    local_preflight: bool,
    own_errors: bool,
    reports_sends: bool,
}

pub trait ProviderError {
    fn into_io(self) -> io::Error;
}
impl ProviderError for io::Error {
    fn into_io(self) -> io::Error {
        self
    }
}
/// A delegate's failure stays whole inside the `io::Error`, so a caller can
/// still say what the call reported: see [invocation_error].
impl ProviderError for InvocationError {
    fn into_io(self) -> io::Error {
        io::Error::other(self)
    }
}

/// The failure a provider's call through a delegate completed with, its
/// code and data as the binding carrying the call reported them, when the
/// error came from such a call.
pub fn invocation_error(error: &io::Error) -> Option<&InvocationError> {
    let inner = error.get_ref()?;
    (inner.downcast_ref()).or_else(|| Some(&inner.downcast_ref::<Explained>()?.error))
}

/// A built-in kind's unsuccessful completion: a message a person can read
/// and the code the kind defines for it (Kind Descriptor, checkSource).
/// The error's text is the message alone; ob relays the code after it, as
/// the final parenthesis of its error line (S4). The code is the kind's,
/// fixed or computed, such as its prefix before a code its implementation
/// reports.
#[derive(Debug)]
pub struct KindFailure {
    code: Cow<'static, str>,
    message: String,
    remedy: Option<JsonValue>,
}

impl KindFailure {
    pub fn new(code: impl Into<Cow<'static, str>>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            remedy: None,
        }
    }
    pub fn with_remedy(mut self, remedy: Option<JsonValue>) -> Self {
        self.remedy = remedy;
        self
    }
    pub fn code(&self) -> &str {
        &self.code
    }
}

impl std::fmt::Display for KindFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for KindFailure {}

/// The code a built-in kind gave the failure `error` carries, if any.
pub fn kind_code(error: &io::Error) -> Option<&str> {
    Some(error.get_ref()?.downcast_ref::<KindFailure>()?.code())
}
pub fn kind_remedy(error: &io::Error) -> Option<JsonRef<'_>> {
    error
        .get_ref()?
        .downcast_ref::<KindFailure>()?
        .remedy
        .as_ref()
        .map(JsonValue::view)
}
impl Provider {
    pub fn new<D>(kind: &str, origin: &str, descriptor: Rc<D>) -> Self
    where
        D: KindDescriptor + 'static,
        D::Error: ProviderError,
    {
        let list = descriptor.clone();
        let describe = descriptor;
        Self {
            kind: kind.into(),
            origin: origin.into(),
            advertised: None,
            list: Rc::new(move |(), control| {
                let d = list.clone();
                Box::pin(async move {
                    d.handle_list_kinds(control)
                        .await
                        .map_err(ProviderError::into_io)
                })
            }),
            describe: Rc::new(move |req, control| {
                let d = describe.clone();
                Box::pin(async move {
                    d.handle_describe_kind(req, control)
                        .await
                        .map_err(ProviderError::into_io)
                })
            }),
            check: None,
            pull_notice: None,
            pull: None,
            invoke: None,
            value_check: None,
            preflight: None,
            binding_check: None,
            used_input: None,
            unused_input: None,
            declared: Rc::default(),
            invocation_binding_check: None,
            binding_notes: None,
            media_note: None,
            preflight_note: None,
            binding_diagnostic: None,
            explain: None,
            preflight_detail: None,
            programs: None,
            several_outputs: None,
            reach: None,
            held: None,
            said: None,
            handed_over: None,
            recall: None,
            explain_finding: None,
            reader: None,
            target_input: None,
            carrier: None,
            unrouted: None,
            destination: None,
            choices: &[],
            unaccepted_choice: None,
            show_choices: None,
            stored_challenge: None,
            protect_choice: None,
            login_choice: None,
            stored_entries: None,
            context_warnings: None,
            unused_choice: None,
            leads_to: None,
            left_out: None,
            call_name: None,
            context_summary_group: None,
            protect_input: None,
            elected_formats: None,
            preview: false,
            one_for_binding: None,
            complete_input: false,
            carries_frames: false,
            makes_calls: false,
            credentials_bound: false,
            credential_aliases: false,
            local_preflight: false,
            own_errors: false,
            reports_sends: false,
        }
    }

    /// Mark built-in support whose design may still change. ob says so
    /// wherever it lists or describes the kind.
    #[must_use]
    pub fn marked_preview(mut self) -> Self {
        self.preview = true;
        self
    }

    /// Whether this is built-in support marked as a preview. A delegate's
    /// provider never is: no interface carries the mark.
    pub fn preview(&self) -> bool {
        self.preview
    }

    /// Values may contribute to one interaction. Its formation must finish
    /// before the provider dispatches it. This is not a bidirectional stream.
    #[must_use]
    pub(super) fn marked_complete_input(mut self) -> Self {
        self.complete_input = true;
        self
    }
    pub fn complete_input(&self) -> bool {
        self.complete_input
    }

    /// Record a proof for the selected binding.
    pub(super) fn with_single_input(mut self, one: SingleInput) -> Self {
        self.one_for_binding = Some(one);
        self
    }

    /// Whether ob knows a call under this kind takes at most one input value,
    /// whatever it answers with. Only built-in support can say so: no
    /// interface carries the mark, so for a delegate's kind ob cannot judge it.
    pub fn one_input_per_call(&self, binding: &Binding) -> bool {
        self.one_for_binding
            .as_ref()
            .is_some_and(|prove| prove(binding))
    }

    /// Mark built-in support whose calls carry a stream of frames both ways, as a call of
    /// invokeBinding needs. No kind built into this ob does.
    #[must_use]
    pub fn marked_carrying_frames(mut self) -> Self {
        self.carries_frames = true;
        self
    }

    pub fn carries_frames(&self) -> bool {
        self.carries_frames
    }

    /// Mark built-in support whose calls make other calls of the same document.
    /// Each of those has its own context and its own question to a person, so
    /// that ob has none for the call itself. The error's data is then a report,
    /// and the explanation says it in words.
    #[must_use]
    pub fn marked_making_calls(mut self) -> Self {
        self.makes_calls = true;
        self
    }

    pub fn makes_calls(&self) -> bool {
        self.makes_calls
    }

    /// Attach what tells of a binding whether a call can give several output values.
    #[must_use]
    pub fn with_several_outputs(mut self, several: SeveralOutputs) -> Self {
        self.several_outputs = Some(several);
        self
    }

    /// Whether a call can give several output values. None where the kind does
    /// not say.
    pub fn several_outputs(&self, binding: &Binding) -> Option<bool> {
        self.several_outputs.as_ref()?(binding)
    }

    /// Attach what the kind tells of the programs that its calls run. ob then asks
    /// about each itself, just before its start, and about each that a pull starts too,
    /// so it asks nothing before such a pull. Only built-in support has this: the
    /// interface's preflight takes no input value.
    #[must_use]
    pub fn with_programs(mut self, programs: RunsPrograms) -> Self {
        if let RunsFor::These { leads_to, .. } = programs.sources {
            self = self.with_leads_to(leads_to);
        }
        self.programs = Some(programs);
        self
    }

    /// Whether ob asks about this kind's programs itself, just before a start. For
    /// some sources a call may run none ([`Self::runs_program`]).
    pub fn runs_programs(&self) -> bool {
        self.programs.is_some()
    }

    /// Whether the calls of a source with this data run a program that ob asks about.
    pub fn runs_program(&self, source: Option<JsonRef<'_>>) -> bool {
        (self.programs.as_ref()).is_some_and(|programs| programs.sources.has(source))
    }

    /// What a source with this data calls the program that its calls run, or the name
    /// of what the kind could not read for that. None where they run none.
    pub fn program_name(
        &self,
        source: Option<JsonRef<'_>>,
    ) -> Option<std::result::Result<String, &'static str>> {
        let programs = self.programs.as_ref()?;
        (programs.sources)
            .has(source)
            .then(|| (programs.named)(source))
    }

    /// The program that a call with this context would start, and what is known of
    /// it whatever the input, if it starts one and the kind finds it.
    pub fn outline(&self, request: &BindingRequest) -> Option<super::Outlined> {
        (self.programs.as_ref()?.outline)(request)
    }

    #[must_use]
    pub fn with_finding_explanation(mut self, explain: super::ExplainFinding) -> Self {
        self.explain_finding = Some(explain);
        self
    }

    pub fn explain_finding(
        &self,
        finding: super::SourceFinding<'_>,
        data: Option<JsonRef<'_>>,
        hints: &dyn super::SourceHints,
    ) -> super::FindingExplanation {
        self.explain_finding
            .filter(|_| self.origin == "built-in")
            .map(|f| f(finding, data, hints))
            .unwrap_or_default()
    }

    #[must_use]
    pub fn with_description_reader(mut self, reader: Rc<dyn super::DescriptionReader>) -> Self {
        self.reader = Some(reader);
        self
    }

    pub fn description_reader(&self) -> Option<&Rc<dyn super::DescriptionReader>> {
        self.reader.as_ref().filter(|_| self.origin == "built-in")
    }

    /// Changing source data cannot redirect a credential from its bound destination.
    #[must_use]
    pub fn marked_bound_credentials(mut self) -> Self {
        self.credentials_bound = true;
        self
    }

    pub fn credentials_stay_bound(&self) -> bool {
        self.origin == "built-in" && self.credentials_bound
    }

    /// Mark built-in support whose challenge names one credential by several
    /// members of an object, requiring any one of them, and nothing else, in
    /// a part of the object's `allOf`, as scheme names that share one
    /// credential are. ob then asks for it once, under the first.
    #[must_use]
    pub(super) fn marked_credential_aliases(mut self) -> Self {
        self.credential_aliases = true;
        self
    }

    /// Whether this built-in kind says its challenges name one credential by
    /// several members of an object, as scheme names that share one
    /// credential are, so ob asks for it once. No interface carries the
    /// mark, so a delegate's provider never does.
    pub fn credential_aliases(&self) -> bool {
        self.origin == "built-in" && self.credential_aliases
    }

    /// A context object whose nested changes are counted at the given path depth.
    pub fn with_context_summary_group(
        mut self,
        member: &'static str,
        depth: usize,
        noun: &'static str,
    ) -> Self {
        self.context_summary_group = Some((member, depth, noun));
        self
    }

    pub fn context_summary_group(&self) -> Option<(&'static str, usize, &'static str)> {
        self.context_summary_group
    }

    pub(super) fn with_value_check(mut self, check: ValueCheck) -> Self {
        self.value_check = Some(check);
        self
    }

    /// Local graph planning hook for the ob binary. Only a built-in provider
    /// marked for effect-free preflight can supply this check.
    pub fn value_check(&self) -> Option<&ValueCheck> {
        self.value_check
            .as_ref()
            .filter(|_| self.preflight_sends_nothing())
    }

    /// The invoker can preflight a binding without sending anything.
    #[must_use]
    pub fn marked_local_preflight(mut self) -> Self {
        self.local_preflight = true;
        self
    }

    pub fn preflight_sends_nothing(&self) -> bool {
        self.origin == "built-in" && self.local_preflight
    }

    /// Mark a provider that reports each request before it is sent
    /// ([super::dispatch_started]) and each program before it starts
    /// ([super::program_starting]), or hands its calls to one that does. Where
    /// such a one reported nothing, ob says that the call was not sent. Of any
    /// other, ob says that the call may have taken effect. ob believes the mark,
    /// so a kind has it only with a test that stops a call after its request and
    /// expects those words.
    #[must_use]
    pub fn marked_reporting(mut self) -> Self {
        self.reports_sends = true;
        self
    }

    /// Mark built-in support whose calls end only in errors of the kind's
    /// own: it carries no error of the operation a call reaches, such as a
    /// delegate's own CONTEXT_REQUIRED.
    #[must_use]
    pub fn marked_own_errors(mut self) -> Self {
        self.own_errors = true;
        self
    }

    /// Whether ob knows that an error a call under this kind ends with is
    /// always the kind's own. Only built-in support can say so: no
    /// interface carries the mark, so for a delegate's kind ob cannot judge
    /// it.
    pub fn errors_are_its_own(&self) -> bool {
        self.own_errors
    }

    /// Attach what says, for a failed call, where a delegate's own binding
    /// failed to carry it (installation code, for a delegate's provider).
    #[must_use]
    pub fn with_carrier(mut self, carrier: CarrierOf) -> Self {
        self.carrier = Some(carrier);
        self
    }

    /// The delegate's own binding that failed to carry this call, when the
    /// failure arose there rather than in the delegate's answer.
    pub fn carrier(&self, error: &InvocationError) -> Option<Carrier> {
        self.carrier.as_ref().and_then(|c| c(error))
    }

    /// Attach what says why one of a delegate's operations cannot be called,
    /// calling nothing (installation code, for a delegate's provider).
    #[must_use]
    pub fn with_route(mut self, unrouted: Unrouted) -> Self {
        self.unrouted = Some(unrouted);
        self
    }

    /// Why a delegate's operation `op` cannot be called, found without calling
    /// it: a kind it lists for a job is no promise that its OBI carries every
    /// operation it advertises. None for built-in support.
    pub async fn unrouted(&self, op: &'static str) -> Option<super::Cause> {
        match &self.unrouted {
            Some(unrouted) => unrouted(op).await,
            None => None,
        }
    }

    /// Attach the check of a built-in kind's binding data against its
    /// source. No interface carries one, so installation code attaches none
    /// to a delegate's provider.
    #[must_use]
    pub fn with_binding_check(mut self, check: BindingRule) -> Self {
        self.binding_check = Some(check);
        self
    }

    /// Attach which input members a binding uses.
    #[must_use]
    pub(super) fn with_used_input(mut self, used: UsedInput) -> Self {
        self.used_input = Some(used);
        self
    }

    /// The input members that `binding` uses, or none where it uses all of
    /// them or ob cannot tell.
    pub fn used_input(&self, binding: &Binding) -> Option<BTreeSet<String>> {
        self.used_input.as_ref()?(binding)
    }

    /// Attach which bindings use nothing of their input, and what can come to one.
    #[must_use]
    pub fn with_unused_input(mut self, unused: UnusedInput) -> Self {
        self.unused_input = Some(unused);
        self
    }

    /// What can come to `binding`, if its kind says that it uses nothing of it.
    pub fn unused_input(&self, binding: &Binding) -> Option<Unused> {
        self.unused_input.as_ref()?(binding)
    }

    /// Whether the answer of a call through `binding` stands in the document: the call uses
    /// no input, and the kind says that it reaches no place outside.
    pub fn has_fixed_answer(&self, binding: &Binding) -> bool {
        if self.makes_calls() || self.unused_input(binding) != Some(Unused::Any) {
            return false;
        }
        let source = binding.source();
        let data = binding.value().get("data");
        let reach = self.reach(source.value().get("data"), Some(data.as_slice()));
        reach.is_whole() && reach.to.is_some_and(|to| to.is_empty())
    }

    /// What to tell whoever gave `given` in a call of the members that a
    /// binding which uses `used` ignores, if any. `meant` picks the name that
    /// one of them is close to.
    pub fn ignored_input(
        &self,
        binding: &Binding,
        used: &BTreeSet<String>,
        given: JsonRef<'_>,
        meant: impl for<'a> Fn(&str, &[&'a str]) -> Option<&'a str>,
    ) -> Option<String> {
        self.declared.ignored(binding, used, given, meant)
    }

    /// The kind's rule for binding data beyond its descriptor's schema, for
    /// the binding `binding` of the conformant `document`, which a call
    /// would be given too, so a kind can prepare what a call of it would to
    /// judge it: met, a problem, data this ob cannot call, or not checked
    /// and why. A provider with no such rule, as a delegate's is, answers
    /// met: its interface carries no further check.
    pub fn check_binding(&self, document: &ConformantDocument, binding: &str) -> BindingCheck {
        self.binding_check
            .as_ref()
            .map_or(BindingCheck::Met, |check| check(document, binding))
    }

    #[must_use]
    pub fn with_invocation_binding_check(mut self, check: InvocationBindingRule) -> Self {
        self.invocation_binding_check = Some(check);
        self
    }

    /// Check a single selected binding, able to reuse preparation for the call.
    pub fn check_invocation_binding(
        &self,
        document: &ConformantDocument,
        binding: &str,
        context: Option<&Context>,
    ) -> InvocationBindingCheck {
        match &self.invocation_binding_check {
            Some(check) => check(document, binding, context),
            None => InvocationBindingCheck::Checked(self.check_binding(document, binding)),
        }
    }

    #[must_use]
    pub fn with_binding_notes(mut self, notes: BindingNotes) -> Self {
        self.binding_notes = Some(notes);
        self
    }

    #[must_use]
    pub(super) fn with_media_note(mut self, note: BindingNote) -> Self {
        self.media_note = Some(note);
        self
    }

    /// What the media type `binding` names does to a value it sends, where the
    /// author may expect something else.
    pub fn media_note(&self, binding: &Binding) -> Option<String> {
        self.media_note?(binding)
    }

    #[must_use]
    pub(super) fn with_preflight_note(mut self, note: BindingNote) -> Self {
        self.preflight_note = Some(note);
        self
    }

    /// What a call of `binding` would say before it sends, whatever its input.
    pub fn preflight_note(&self, binding: &Binding) -> Option<String> {
        self.preflight_note?(binding)
    }

    /// What an author may want to know of `binding`, whose data is `data`.
    /// It changes no result and makes no binding unusable.
    pub fn binding_notes<'a>(
        &self,
        binding: &Binding,
        data: JsonRef<'a>,
    ) -> Vec<(JsonRef<'a>, String)> {
        let mut notes = self
            .binding_notes
            .map_or_else(Vec::new, |notes| notes(data));
        if let Some(note) = self.media_note(binding) {
            notes.push((data.get("media").unwrap_or(data), note));
        }
        if let Some(used) = self.used_input(binding)
            && let Some(unused) = self.declared.unused(binding, &used)
        {
            // A member `input` of an answer is its author's.
            let map = (data.get("input")).filter(|_| !self.has_fixed_answer(binding));
            notes.push((map.unwrap_or(data), unused));
        }
        notes
    }

    #[must_use]
    pub fn with_binding_diagnostic(mut self, diagnostic: BindingDiagnostic) -> Self {
        self.binding_diagnostic = Some(diagnostic);
        self
    }

    /// Facts known from the binding even when a call fails before invocation.
    pub fn binding_diagnostic(
        &self,
        binding: &openbindings::Binding,
    ) -> Option<serde_json::Map<String, serde_json::Value>> {
        let mut fields = self.binding_diagnostic?(binding.value().get("data")?)?;
        fields.insert("kind".into(), self.kind().into());
        Some(fields)
    }

    /// A fixed diagnostic from a built-in checker. Do not relay arbitrary
    /// error data through a graph's prediction of a call that never began.
    #[must_use]
    pub(super) fn with_preflight_detail(
        mut self,
        detail: fn(&InvocationError) -> Option<&'static str>,
    ) -> Self {
        self.preflight_detail = Some(detail);
        self
    }

    /// A fixed explanation of this built-in provider's preflight refusal.
    /// Only for local predictions. A delegated error has no such explanation.
    pub fn preflight_detail(&self, error: &InvocationError) -> Option<&'static str> {
        if self.origin() != "built-in" || error.code() != "ERR_REFUSED" {
            return None;
        }
        self.preflight_detail?(error)
    }

    #[must_use]
    pub fn with_explanation(mut self, explain: Explain) -> Self {
        self.explain = Some(explain);
        self
    }

    /// What a call would run on this computer, for a kind whose calls run
    /// something and that can tell.
    pub fn plan(
        &self,
        request: &BindingRequest,
        input: &[JsonValue],
    ) -> Option<std::result::Result<super::Planned, Box<(InvocationError, Explanation)>>> {
        let programs = self.programs.as_ref()?;
        Some((programs.plan)(request, input))
    }

    /// A check that runs no programs and needs no context.
    pub fn static_check(&self, binding: &Binding) -> Option<InputCheck> {
        (self.programs.as_ref()?.static_check.as_ref()?)(binding)
    }

    /// Whether [`Self::plan`] depends on the input.
    pub fn plan_reads_input(&self) -> bool {
        (self.programs.as_ref()).is_some_and(|programs| programs.plan_reads_input)
    }

    /// Attach what the kind can tell of what a source says of one call.
    #[must_use]
    pub(super) fn with_said(mut self, said: SaidOf) -> Self {
        self.said = Some(said);
        self
    }
    /// All that a source with this data says of the call of a binding that can
    /// decide what the call sends. None where the kind cannot tell which part that
    /// is, so that it can be any.
    pub fn said(&self, source: JsonRef<'_>, binding: JsonRef<'_>) -> Option<JsonValue> {
        (self.said.filter(|_| self.origin == "built-in")?)(source, binding)
    }

    /// Attach what the kind can tell of where a source's calls go.
    #[must_use]
    pub fn with_reach(mut self, reach: ReachOf) -> Self {
        self.reach = Some(reach);
        self
    }

    /// Attach what the kind can tell of the credentials its context holds.
    #[must_use]
    pub fn with_held(mut self, held: HeldBy) -> Self {
        self.held = Some(held);
        self
    }

    /// The credentials that context stored for a source of this kind, which has
    /// `data`, holds, never their values. None where the kind cannot tell.
    pub fn held(&self, context: JsonRef<'_>, data: Option<JsonRef<'_>>) -> Option<super::Held> {
        self.held.filter(|_| self.origin == "built-in")?(context, data)
    }

    /// Attach what tells of a call whether it was giving the caller a task that goes on
    /// at the server.
    #[must_use]
    pub fn with_handed_over(mut self, handed_over: HandedOver) -> Self {
        self.handed_over = Some(handed_over);
        self
    }

    /// The task that a call was giving to the caller. Whether the caller has it, only the
    /// one who writes the output knows.
    pub fn handed_over(
        &self,
        control: &openbindings_invocation::InvocationControl,
    ) -> Option<LeftTask> {
        self.handed_over?(control)
    }

    /// Attach the kind's words for a call that is another one now.
    #[must_use]
    pub fn with_recall(mut self, recall: Recall) -> Self {
        self.recall = Some(recall);
        self
    }

    /// Attach the kind's name for the call that a binding makes, and the members
    /// of the binding's data that it holds.
    #[must_use]
    pub(super) fn with_call_name(
        mut self,
        name: CallName,
        members: &'static [&'static str],
    ) -> Self {
        self.call_name = Some((name, members));
        self
    }

    /// The call that a binding with this data makes, in the kind's words, such
    /// as `GET /orders`. What the document's author wrote is escaped and cut,
    /// so two calls can have one name. None where the kind has none for it.
    pub fn call_name(&self, data: JsonRef<'_>) -> Option<String> {
        (self.call_name.filter(|_| self.origin == "built-in")?.0)(data)
    }
    /// The members of a binding's data that [`Self::call_name`] tells.
    pub fn named_members(&self) -> &'static [&'static str] {
        self.call_name.map_or(&[], |(_, members)| members)
    }

    /// What became of a call when its source or binding changed. It calls
    /// nothing and reads no input or context. None where the kind has no words
    /// for it, which is not the same as one that cannot tell.
    pub fn recalled(
        &self,
        was: super::CallData<'_>,
        is: super::CallData<'_>,
    ) -> Option<super::Recalled> {
        let recall = self.recall.as_ref().filter(|_| self.origin == "built-in")?;
        Some(recall(was, is))
    }

    /// Where the calls of these bindings of a source go, or of all that it
    /// describes, as far as the kind can tell. It calls nothing and reads no
    /// context.
    pub fn reach(
        &self,
        source: Option<JsonRef<'_>>,
        bindings: Option<&[JsonRef<'_>]>,
    ) -> super::Reach {
        let reach = self.reach.as_ref().filter(|_| self.origin == "built-in");
        super::Reach {
            bound: self.credentials_stay_bound(),
            ..reach.map_or_else(Default::default, |reach| reach(source, bindings))
        }
    }

    pub fn explain(&self, end: CallEnd<'_>, hints: Option<&dyn CallHints>) -> Explanation {
        // The delegate interface carries only frames.
        if self.origin() != "built-in" {
            return Explanation::default();
        }
        let mut explanation = self
            .explain
            .as_ref()
            .map(|f| f(end, hints))
            .unwrap_or_default();
        if let CallEnd::Invocation { control, .. } = end
            && let Some(diagnostic) = control.diagnostic()
        {
            explanation
                .words
                .get_or_insert_with(|| diagnostic.to_string());
            explanation.diagnostic.get_or_insert_with(Default::default);
        }
        for block in [&mut explanation.diagnostic, &mut explanation.success_note]
            .into_iter()
            .flatten()
        {
            block.insert("kind".into(), self.kind().into());
        }
        explanation
    }

    /// Attach the kind's words and JSON Pointer for the context member
    /// that chooses a destination. ob can then tell whether the caller
    /// already supplied the choice a hint would suggest.
    #[must_use]
    pub fn with_destination(mut self, words: &'static str, at: &'static str) -> Self {
        self.destination = Some((words, at));
        self
    }

    /// The kind's words for the context that sends a call elsewhere, when
    /// it gave any ([Provider::with_destination]).
    pub fn destination(&self) -> Option<&'static str> {
        self.destination.map(|(words, _)| words)
    }

    /// Whether `context` already holds the member that sends a call
    /// elsewhere ([Provider::with_destination]).
    pub fn destination_given(&self, context: Option<&openbindings_context::Context>) -> bool {
        self.destination_value(context).is_some()
    }

    pub fn destination_value<'a>(
        &self,
        context: Option<&'a openbindings_context::Context>,
    ) -> Option<JsonRef<'a>> {
        let (_, at) = self.destination?;
        context?.value().value().at_pointer(&at.parse().ok()?)
    }

    pub fn destination_pointer(&self) -> Option<&'static str> {
        self.destination.map(|(_, at)| at)
    }

    /// Attach the context members through which a built-in kind elects,
    /// for each call, among the alternatives an operation offers, such as
    /// the OpenAPI kinds' security alternative and server (OA31-100,
    /// OA31-089): a choice a person makes there is one operation's, so ob
    /// stores it for the operation, beside the context stored for the
    /// source. No interface carries them either.
    #[must_use]
    pub fn with_choices(mut self, members: &'static [&'static str]) -> Self {
        self.choices = members;
        self
    }

    /// The members [Provider::with_choices] attached; none for a kind that
    /// elects nothing per call.
    pub fn choices(&self) -> &'static [&'static str] {
        self.choices
    }

    /// Attach the one of [Provider::with_choices] that says which login a
    /// call uses. Only a person, the call or a stored choice makes it, even
    /// where the kind offers one login: it may know of another that it
    /// cannot offer.
    #[must_use]
    pub fn with_login_choice(mut self, member: &'static str) -> Self {
        self.login_choice = Some(member);
        self
    }

    /// The member [Provider::with_login_choice] attached.
    pub fn login_choice(&self) -> Option<&'static str> {
        self.login_choice
    }

    /// Attach the kind's safe display form for its declared choices.
    #[must_use]
    pub fn with_choice_display(mut self, show: PublicChoices) -> Self {
        self.show_choices = Some(show);
        self
    }

    /// The values this kind shows in a listing. All other values stay masked. A
    /// person's own value comes with the source it is stored for, and one that the
    /// kind offers comes without. One of these serves all that is stored for a
    /// source, so that its description is read once.
    pub fn public_choices<'a>(&'a self, stored_for: Option<JsonRef<'a>>) -> ShownChoice<'a> {
        let show = self.show_choices.map(|show| show(stored_for));
        Box::new(move |name, value| {
            let is_choice = self.choices().contains(&name);
            show.as_ref().filter(|_| is_choice)?(name, value)
        })
    }

    /// Attach what a built-in kind's binding target takes as input, given
    /// the data of the binding's source. No interface carries it either.
    #[must_use]
    pub(super) fn with_target_input(mut self, takes: TargetInput) -> Self {
        self.target_input = Some(takes);
        self
    }

    /// The operation's declared input against what the binding's target
    /// takes, when the provider can say what that is without reading
    /// anything: a mismatch means no call can succeed, since no input
    /// satisfies both. None when they share a type or either does not say.
    pub fn input_mismatch(
        &self,
        source_data: Option<&JsonValue>,
        data: &JsonValue,
        document: openbindings::JsonRef<'_>,
        operation: &str,
    ) -> Option<super::InputMismatch> {
        let takes = self.target_input.as_ref()?(source_data, data)?;
        super::input::mismatch(takes, document, operation)
    }

    #[must_use]
    pub fn with_checker<C: SourceChecker + 'static>(mut self, checker: Rc<C>) -> Self
    where
        C::Error: ProviderError,
    {
        self.check = Some(Rc::new(move |request, control| {
            let checker = checker.clone();
            Box::pin(async move {
                checker
                    .handle_check_source(request, control)
                    .await
                    .map_err(|e| e.map_error(ProviderError::into_io))
            })
        }));
        self
    }

    #[must_use]
    pub fn with_puller<P: SourcePuller + 'static>(self, p: Rc<P>, preference: i64) -> Self
    where
        P::Error: ProviderError,
    {
        self.with_pull_rank(p, Decimal::parse(&preference.to_string()))
    }
    pub fn with_pull_rank<P: SourcePuller + 'static>(
        mut self,
        p: Rc<P>,
        preference: Decimal,
    ) -> Self
    where
        P::Error: ProviderError,
    {
        self.pull_notice = None;
        self.pull = Some((
            preference,
            Rc::new(move |req, control| {
                let p = p.clone();
                Box::pin(async move {
                    p.handle_pull_source(req, control)
                        .await
                        .map_err(|e| e.map_error(ProviderError::into_io))
                })
            }),
        ));
        self
    }

    #[must_use]
    pub fn with_invoker<I: BindingInvoker + 'static>(self, i: Rc<I>, preference: i64) -> Self {
        self.with_invoke_rank(i, Decimal::parse(&preference.to_string()))
    }
    pub fn with_invoke_rank<I: BindingInvoker + 'static>(
        mut self,
        i: Rc<I>,
        preference: Decimal,
    ) -> Self {
        let advisory = i.clone();
        self.preflight = Some(Rc::new(move |req, control| {
            let i = advisory.clone();
            Box::pin(async move { i.handle_preflight(req, control).await })
        }));
        self.invoke = Some((
            preference,
            Rc::new(move |(req, io), control| {
                let i = i.clone();
                Box::pin(async move { i.handle_invoke(req, io, control).await })
            }),
        ));
        self
    }

    pub fn advertised(mut self, summary: KindSummary) -> Self {
        self.advertised = Some(summary);
        self
    }
    pub fn summary(&self) -> Option<&KindSummary> {
        self.advertised.as_ref()
    }
    pub fn kind(&self) -> &str {
        &self.kind
    }
    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub(super) fn with_unaccepted_choice(mut self, check: UnacceptedChoice) -> Self {
        self.unaccepted_choice = Some(check);
        self
    }

    pub fn unaccepted_choice(
        &self,
        challenge: &ContextChallenge,
        context: &JsonValue,
    ) -> Option<&'static str> {
        (self.unaccepted_choice?)(challenge, context)
    }

    pub(super) fn with_stored_challenge(
        mut self,
        check: StoredChallenge,
        entries: StoredEntries,
    ) -> Self {
        self.stored_challenge = Some(check);
        self.stored_entries = Some(entries);
        self
    }

    /// The context without a stored choice the operation does not offer, and
    /// what the binding then still asks for, if anything, when the kind can
    /// set such a choice aside.
    pub fn stored_challenge(
        &self,
        binding: &openbindings::Binding,
        challenge: &ContextChallenge,
        stored: &Context,
        control: &CancellationToken,
    ) -> Option<(Option<ContextChallenge>, Context)> {
        self.stored_challenge.as_ref()?(binding, challenge, stored, control)
    }

    pub fn with_protected_choice(mut self, protect: ProtectChoice) -> Self {
        self.protect_choice = Some(protect);
        self
    }

    /// Decide whether the rejected choice, stored for the operation or made in
    /// this call, still governs it. `rejected` is none when the request
    /// carried no credentials.
    pub fn protected_choice(
        &self,
        challenge: &ContextChallenge,
        choice: &JsonValue,
        rejected: Option<&Rejected>,
    ) -> Option<ProtectedChoice> {
        (self.protect_choice?)(challenge, choice, rejected)
    }

    pub fn stored_entries(&self, challenge: &ContextChallenge, stored: &JsonValue) -> Vec<String> {
        self.stored_entries
            .map_or_else(Vec::new, |entries| entries(challenge, stored))
    }

    pub(super) fn with_context_warnings(mut self, warnings: ContextWarnings) -> Self {
        self.context_warnings = Some(warnings);
        self
    }

    pub fn context_warnings(
        &self,
        source: Option<JsonRef<'_>>,
        value: &JsonValue,
    ) -> Vec<SourceNote> {
        self.context_warnings
            .map_or_else(Vec::new, |warnings| warnings(source, value))
    }

    pub(super) fn with_unused_choice(mut self, unused: UnusedChoice, left: LeftOut) -> Self {
        (self.unused_choice, self.left_out) = (Some(unused), Some(left));
        self
    }

    /// The choice in this context, in words, that changes nothing of the
    /// binding's call, though a person made it.
    pub fn unused_choice(&self, binding: &Binding, context: &JsonValue) -> Option<String> {
        self.unused_choice?(binding, context)
    }
    /// The choice in this context, in words, that `answer` leaves out, though it
    /// settles the same: ob makes no such answer for a person.
    pub fn left_out(&self, context: &JsonValue, answer: &JsonValue) -> Option<String> {
        self.left_out?(context, answer)
    }

    /// Attach what tells where the kind's calls go. [`RunsFor::These`] has it in it, so a
    /// kind gives one of the two. A second one would replace the first without a word.
    #[must_use]
    pub fn with_leads_to(mut self, leads_to: LeadTo) -> Self {
        assert!(
            self.leads_to.is_none(),
            "{} tells twice where its calls go",
            self.kind()
        );
        self.leads_to = Some(leads_to);
        self
    }
    /// Where the binding's call can go with this context, as far as the kind can tell
    /// without the network: any of these, and an empty list where it cannot tell for
    /// this one, or where it goes nowhere. None is for a kind that never tells.
    pub fn leads_to(&self, binding: &Binding, context: Option<&JsonValue>) -> Option<Vec<LeadsTo>> {
        Some(self.leads_to?(binding, context))
    }

    pub fn input_credentials(&self) -> Option<ProtectInput> {
        self.protect_input
    }

    pub(super) fn with_input_credentials(mut self, protect: ProtectInput) -> Self {
        self.protect_input = Some(protect);
        self
    }

    /// Attach the format a built-in kind elects for a binding's request body
    /// when the binding names none, with the binding data member that names
    /// one, such as `media`. No interface carries either.
    #[must_use]
    pub(super) fn with_elected_formats(
        mut self,
        elected: ElectedFormats,
        member: &'static str,
    ) -> Self {
        self.elected_formats = Some((elected, member));
        self
    }

    fn format_election(&self) -> Option<(ElectedFormats, &'static str)> {
        self.elected_formats.filter(|_| self.origin == "built-in")
    }

    /// The binding data member that names a request body format, for a kind
    /// that elects one without it.
    pub fn format_member(&self) -> Option<&'static str> {
        self.format_election().map(|(_, member)| member)
    }

    /// The bindings of source `source` in `new` whose elected request body
    /// format differs from the one `old` elects for the same binding, or
    /// that `new` leaves open, in `new`'s order. Only a binding with a format
    /// elected in `old` is compared. Where either document cannot be read in
    /// full, nothing is compared and the result says so. `old` is read only
    /// when `new` elects or leaves open a format for some binding.
    pub fn format_changes(
        &self,
        old: &ConformantDocument,
        new: &ConformantDocument,
        source: &str,
    ) -> FormatChanges {
        let mut changes = FormatChanges::default();
        let Some((elected, _)) = self.format_election() else {
            return changes;
        };
        let keys: Vec<String> = new
            .document()
            .value()
            .get("bindings")
            .and_then(|bindings| bindings.members())
            .into_iter()
            .flatten()
            .filter_map(|member| member.name.as_str().map(Cow::into_owned))
            .filter(|key| new.binding(key).is_some_and(|b| b.source_key() == source))
            .collect();
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        let Some(now) = elected(new, source, &keys) else {
            changes.uncompared = true;
            return changes;
        };
        let now: Vec<(&str, Election)> = keys
            .iter()
            .copied()
            .zip(now)
            .filter(|(_, now)| *now != Election::NotCompared)
            .collect();
        if now.is_empty() {
            return changes;
        }
        let named: Vec<&str> = now.iter().map(|(key, _)| *key).collect();
        let Some(was) = elected(old, source, &named) else {
            changes.uncompared = true;
            return changes;
        };
        changes.changed = now
            .into_iter()
            .zip(was)
            .filter_map(|((binding, now), was)| {
                let Election::Format(was) = was else {
                    return None;
                };
                let now = match now {
                    Election::Format(now) if now != was => Some(now),
                    Election::Open => None,
                    _ => return None,
                };
                Some(FormatChange {
                    binding: binding.to_owned(),
                    was,
                    now,
                })
            })
            .collect();
        changes
    }

    pub fn descriptor(
        &self,
    ) -> &(impl KindDescriptor<Error = io::Error> + SourceChecker<Error = io::Error>) {
        self
    }
    pub(super) fn with_pull_notice(mut self, read: PullNoticeReader) -> Self {
        self.pull_notice = Some(read);
        self
    }
    pub fn pull_notice(
        &self,
        data: &JsonValue,
        bytes: usize,
        control: &CancellationToken,
    ) -> Option<PullNotice> {
        if self.origin != "built-in" || self.pull.is_none() || bytes == 0 {
            return None;
        }
        self.pull_notice.as_ref()?(data, bytes, control)
    }
    pub fn puller(&self) -> Option<&impl SourcePuller<Error = io::Error>> {
        self.pull.as_ref().map(|_| self)
    }
    pub fn invoker(&self) -> Option<&(impl BindingInvoker + CanActOnKind)> {
        self.invoke.as_ref().map(|_| self)
    }
    /// Its preference for `role`, when it has the role. No preference ranks
    /// the providers that only describe a kind.
    pub(super) fn preference(&self, role: super::Role) -> Option<Option<&Decimal>> {
        match role {
            super::Role::Pull => self.pull.as_ref().map(|p| Some(&p.0)),
            super::Role::Invoke => self.invoke.as_ref().map(|i| Some(&i.0)),
            super::Role::Describe => Some(None),
        }
    }
    pub(super) fn drop_role(&mut self, role: super::Role) {
        match role {
            super::Role::Pull => self.pull = None,
            super::Role::Invoke => {
                self.invoke = None;
                self.preflight = None;
            }
            super::Role::Describe => {}
        }
    }
}

impl KindDescriptor for Provider {
    type Error = io::Error;
    type List<'a> = Job<Result<Vec<KindSummary>>>;
    type Describe<'a> = Job<Result<KindDescription>>;
    fn handle_list_kinds(&self, c: CancellationToken) -> Self::List<'_> {
        (self.list)((), c)
    }
    fn handle_describe_kind(
        &self,
        r: DescribeKindRequest,
        c: CancellationToken,
    ) -> Self::Describe<'_> {
        (self.describe)(r, c)
    }
}
impl SourceChecker for Provider {
    type Error = io::Error;
    type Check<'a> = Job<Check>;
    fn handle_check_source(&self, r: CheckSourceRequest, c: CancellationToken) -> Self::Check<'_> {
        match &self.check {
            Some(check) => check(r, c),
            None => {
                let kind = crate::text::visible(self.kind());
                let reason = format!(
                    "kind {kind} has no source check implementation\nhint: ob kind {kind} shows its supported operations"
                );
                Box::pin(std::future::ready(Err(CheckFailure::Operational(
                    io::Error::other(reason),
                ))))
            }
        }
    }
}
impl SourcePuller for Provider {
    type Error = io::Error;
    type Pull<'a> = Job<Pull>;
    fn handle_pull_source(&self, r: PullRequest, c: CancellationToken) -> Self::Pull<'_> {
        match &self.pull {
            Some((_, pull)) => pull(r, c),
            None => {
                let kind = crate::text::visible(self.kind());
                let reason = format!(
                    "kind {kind} has no source pull implementation\nhint: ob kind {kind} shows its supported operations"
                );
                Box::pin(std::future::ready(Err(PullFailure::Operational(
                    io::Error::other(reason),
                ))))
            }
        }
    }
}
impl BindingInvoker for Provider {
    type Invoke<'a> = Job<Invoke<()>>;
    type Preflight<'a> = Job<Invoke<Option<ContextChallenge>>>;
    fn handle_invoke(
        &self,
        r: BindingRequest,
        io: ProviderIo,
        c: CancellationToken,
    ) -> Self::Invoke<'_> {
        match &self.invoke {
            Some((_, invoke)) if self.reports_sends => invoke((r, io), c),
            Some((_, invoke)) => {
                let call = invoke((r, io), c);
                Box::pin(async move {
                    super::exchange::unreported_attempt();
                    call.await
                })
            }
            None => Box::pin(async { Err(InvocationError::refused()) }),
        }
    }
    fn handle_preflight(&self, r: BindingRequest, c: CancellationToken) -> Self::Preflight<'_> {
        match &self.preflight {
            Some(preflight) => preflight(r, c),
            None => Box::pin(async { Err(InvocationError::refused()) }),
        }
    }
}
impl CanActOnKind for Provider {
    fn can_act_on(&self, kind: &str) -> bool {
        self.kind == kind && self.invoke.is_some()
    }
}
