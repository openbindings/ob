//! Invoke a delegate's own operations through bindings in the retained OBI.
//! Only built-ins bootstrap these calls. A registration never selects its own
//! transport, and caller/stored context is never copied into a delegate request.
use crate::kinds::{Carrier, Cause, Explained, Explanation, Provider, ProviderError, Registry};
use crate::service::{self, OwnRequest};
use openbindings::{ConformantDocument, JsonValue};
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CanActOnKind, CancellationToken, ContextChallenge,
    DefaultOperationInvoker, INVOKE_BINDING, InvocationError, OperationRequest, OutputEvent,
    PREFLIGHT_BINDING, ProviderIo,
};
use openbindings_kind_description::{
    CHECK_SOURCE, CheckFailure, CheckResult, CheckSourceRequest, DESCRIBE_KIND,
    DescribeKindRequest, KindDescription, KindDescriptor, KindDescriptorExt, KindError,
    KindSummary, LIST_KINDS, SourceChecker,
};
use openbindings_source_pull::{PULL_SOURCE, PullFailure, PullOutcome, PullRequest, SourcePuller};
use std::{borrow::Cow, future::Future, pin::Pin, rc::Rc, time::Duration};

/// How long ob waits for a delegate to answer one descriptor query
/// (listKinds, describeKind). A delegate that has not answered by then
/// could not be asked: ob never waits on it indefinitely.
pub(crate) const DEADLINE: Duration = Duration::from_secs(5);

pub(crate) type Task<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;
type Described = Result<KindDescription, Fault>;
type Call<T> = Result<T, InvocationError>;
type Invoker = DefaultOperationInvoker<Host>;

#[derive(Clone)]
pub(crate) struct Delegate {
    id: Rc<str>,
    /// The retained OBI's name and version label, as ob provider list shows it.
    label: Rc<str>,
    /// The last call this delegate's own binding failed to carry, until
    /// the caller asks where it failed.
    failed: Rc<std::cell::Cell<Option<Carried>>>,
    /// Its answer for each kind it was asked to describe, so a command asks
    /// once and every choice it makes rests on one answer.
    described: Rc<std::cell::RefCell<std::collections::BTreeMap<String, Described>>>,
    /// An answer entered for one challenge on this pinned registration.
    /// Registry providers always start without one.
    prompted: Option<Rc<Prompted>>,
    interface: ConformantDocument,
    host: Host,
    invoker: Rc<Invoker>,
}

/// What the delegate pages say of registering and of how ob reaches a
/// delegate (ob provider add --help, ob provider --help).
const UNREACHABLE: &str = "registering invokes no job; ob reaches a provider only through \
bindings of a kind it invokes built in, which ob kind lists";

/// Why ob could not ask a delegate, said in a warning after "could not be
/// asked" or "ob cannot ask this delegate ...".
pub(crate) enum Unasked {
    /// No operation of the OBI is this one, by its key or an alias.
    NoOperation(&'static str),
    IncompatibleCheck,
    /// No binding of the operation uses a kind this ob invokes built in.
    NoBinding(&'static str),
    /// More than one does, and the OBI does not choose between them.
    Ambiguous(&'static str),
    /// The selected binding's kind executes what its data names.
    Executes(&'static str, String),
    /// No answer within the deadline.
    Late,
    /// The call to the operation failed with this code, from the kind
    /// carrying it or from the delegate. The kind's own words say how: a
    /// connection never made, or an exchange that ended before an answer,
    /// as when the delegate's process exits mid-call. ob reaches a
    /// delegate only through built-in kinds whose calls execute nothing,
    /// so it never runs the delegate's process, and no exit status or
    /// signal is known to add.
    Failed(&'static str, Failure),
    /// The kind carrying the call asked for context.
    Unsupplied(Unsupplied),
    /// The answer is not what the operation returns, or ob cannot use it.
    Malformed(Unfit),
}

/// The CONTEXT_REQUIRED with which the kind carrying a call to a delegate
/// asked for context of its own, so the call never reached the delegate.
/// Stored context and --context never go to a delegate, and what a person
/// answers is input to the delegate's operation, so ob has nothing to give
/// the kind: the delegate could not be asked. A delegate's own challenge is
/// its operation's outcome instead. The two are told apart by where the
/// error arose: for invokeBinding, the error that ended the wire call is
/// the kind's, and an error frame the delegate's; for an operation with one
/// answer, the error is the kind's when the kind carries none of its
/// operations' errors ([Provider::errors_are_its_own]).
#[derive(Debug, Clone)]
pub(crate) struct Unsupplied(pub(super) InvocationError);
impl Unsupplied {
    fn code(&self) -> &str {
        self.0.code()
    }
}
impl std::fmt::Display for Unsupplied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "the API it is reached through needs context, which ob never sends a registered provider",
        )?;
        let challenge = self.0.context_required();
        match challenge.as_ref().map(|c| c.message().as_str()) {
            // The kind's words, after a colon (S4).
            Some(Some(message)) => write!(f, ": {}", crate::text::visible(&message)),
            _ => Ok(()),
        }
    }
}
impl std::error::Error for Unsupplied {}

/// Why a delegate's answer to one of its operations is not what the
/// operation returns: where it fails the output schema ob holds for the
/// operation, in the words ob validate gives a failing value, or, for an
/// answer that satisfies it, what ob still cannot use.
#[derive(Debug, Clone)]
pub(crate) struct Unfit {
    op: &'static str,
    /// What is wrong, said after "its <op> answer ".
    why: String,
    /// The lines below the sentence: each problem at its pointer within the
    /// answer, as ob validate lists a failing value's.
    details: Vec<String>,
}
impl Unfit {
    /// An answer that fails the operation's output schema, with each of its
    /// problems (choice 79).
    fn fails(op: &'static str, problems: &[crate::values::Problem]) -> Self {
        let mut unfit = Self::unusable(op, "fails the operation's output schema");
        unfit.details = problems.iter().map(|p| p.line(None)).collect();
        unfit
    }
    /// An answer ob cannot use, `why` said after "its <op> answer ".
    fn unusable(op: &'static str, why: impl Into<String>) -> Self {
        Self {
            op,
            why: why.into(),
            details: Vec::new(),
        }
    }
    /// The lines below the sentence that names the answer.
    pub(crate) fn details(&self) -> &[String] {
        &self.details
    }
    /// A limit of ob's reached reading the answer, by the SDK's name for it.
    fn over(op: &'static str, resource: &str) -> Self {
        Self::unusable(
            op,
            description_bound(
                resource,
                openbindings_kind_description::DescriptionLimits::default(),
            ),
        )
    }
}
pub(crate) fn description_bound(
    resource: &str,
    limits: openbindings_kind_description::DescriptionLimits,
) -> String {
    let bound = match resource {
        "listed-kinds" => format!(
            "{} kinds",
            crate::findings::grouped(limits.max_listed_kinds)
        ),
        "response-bytes" => format!("{} bytes", limits.max_response_bytes),
        "request-bytes" => format!("{} bytes", limits.max_request_bytes),
        _ => return format!("exceeds ob's {resource} limit"),
    };
    format!("exceeds ob's {resource} limit of {bound}")
}
pub(crate) fn description_bound_step(resource: &str, id: &str) -> String {
    match resource {
        "request-bytes" => "reduce the source data ob sends to the provider".into(),
        "listed-kinds" => owner_step(id, "reduce its list of kinds"),
        _ => owner_step(id, "reduce the answer"),
    }
}
impl std::fmt::Display for Unfit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "its {} answer {}",
            self.op,
            self.why.trim_end_matches('.')
        )
    }
}
impl std::error::Error for Unfit {}

/// The problems of `answer` against the output schema ob holds for `op`,
/// none when it does not establish that the answer fails it.
fn misfit(op: &str, answer: &JsonValue) -> Vec<crate::values::Problem> {
    use crate::values::{Outcome, Side};
    let held = super::contracts().find_map(|text| {
        let document = openbindings::validate_document(text.as_bytes())
            .ok()?
            .conformant()?;
        let operation = document.operation_identified_by(op)?;
        Some(Side::output(&operation, 1).check(answer, &document))
    });
    match held {
        Some(Outcome::Fails { problems, .. }) => problems,
        _ => Vec::new(),
    }
}

/// Why ob cannot read `answer` as what `op` returns, after reading it
/// failed with `error`: where it fails the output schema ob holds, or,
/// when it satisfies that schema, what reading it found.
pub(super) fn unread(op: &'static str, answer: &JsonValue, error: impl std::fmt::Display) -> Fault {
    let problems = misfit(op, answer);
    Fault::Answer(if problems.is_empty() {
        Unfit::unusable(op, format!("is not what the operation returns: {error}"))
    } else {
        Unfit::fails(op, &problems)
    })
}

/// How a call to a delegate's own operation failed: as the binding
/// carrying it reported, with what the built-in kind carrying it told ob of
/// it through its hooks where it told anything, or in an answer that is not
/// what the operation returns.
#[derive(Clone)]
pub(crate) enum Fault {
    Call(InvocationError),
    Explained(Box<Explained>),
    Unsupplied(Unsupplied),
    Answer(Unfit),
}
impl From<InvocationError> for Fault {
    fn from(error: InvocationError) -> Self {
        Self::Call(error)
    }
}
impl Fault {
    /// `error` as the binding carrying the call reported it, not the
    /// delegate: a challenge is then context the kind itself lacks.
    fn carrying(error: InvocationError) -> Self {
        if error.context_required().is_some() {
            Self::Unsupplied(Unsupplied(error))
        } else {
            Self::Call(error)
        }
    }
}
/// Each stays whole inside the `io::Error`, so a caller can still say what
/// the call reported ([crate::kinds::invocation_error]) and what the kind
/// carrying it told of it ([crate::kinds::explanation]), why the delegate
/// could not be asked ([unsupplied]) or what is wrong with the answer
/// ([unfit]).
impl ProviderError for Fault {
    fn into_io(self) -> std::io::Error {
        match self {
            Self::Call(error) => std::io::Error::other(error),
            Self::Explained(explained) => std::io::Error::other(*explained),
            Self::Unsupplied(unsupplied) => std::io::Error::other(unsupplied),
            Self::Answer(unfit) => std::io::Error::other(unfit),
        }
    }
}
/// What the kind carrying the call asked for, when that is why `error`
/// arose: context ob never sends a delegate.
fn unsupplied(error: &std::io::Error) -> Option<&Unsupplied> {
    error.get_ref()?.downcast_ref()
}
/// What is wrong with a delegate's answer, when that is why `error` arose.
pub(crate) fn unfit(error: &std::io::Error) -> Option<&Unfit> {
    error.get_ref()?.downcast_ref()
}
/// The lines below ob's sentence about `error`: where a delegate's answer
/// fails its operation's output schema, each problem; none otherwise.
pub(crate) fn answer_details(error: &std::io::Error) -> Vec<String> {
    unfit(error).map_or_else(Vec::new, |unfit| unfit.details().to_vec())
}
/// A failed listKinds call: its code and, when it gave one, its message.
pub(crate) struct Failure {
    code: String,
    message: Option<String>,
}
impl Failure {
    /// Its message is the one the error carries, or, where it carries
    /// nothing, what the kind carrying the call told ob of it.
    fn new(error: &InvocationError, explanation: Option<&Explanation>) -> Self {
        Self {
            code: error.code().to_owned(),
            message: (error.data())
                .and_then(|data| data.view().as_str().map(Cow::into_owned))
                .or_else(|| {
                    explanation?
                        .words
                        .clone()
                        .filter(|_| error.data().is_none())
                }),
        }
    }
    /// The kind's words, kept after a colon where it gave any (S4),
    /// controls escaped.
    fn words(&self) -> String {
        match &self.message {
            Some(message) => format!(": {}", crate::text::visible(message)),
            None => String::new(),
        }
    }
}
impl Unasked {
    fn failed(
        op: &'static str,
        error: &InvocationError,
        explanation: Option<&Explanation>,
    ) -> Self {
        Self::Failed(op, Failure::new(error, explanation))
    }
    /// Why, as ob's sentence without the code of a call that failed,
    /// `subject` naming the operation ob could not call: `its <op>` in
    /// a warning about the delegate, or the operation as delegate add's
    /// refusal names it. The causes found without calling the delegate
    /// read with either; the others name their operation themselves.
    pub(crate) fn why(&self, subject: &str) -> String {
        use crate::text::visible;
        match self {
            Self::IncompatibleCheck => {
                "its checkSource declaration conflicts with the Kind Descriptor contract".to_owned()
            }
            Self::NoOperation(op) => format!("no operation of its OBI is {op}"),
            Self::NoBinding(_) => {
                format!("no binding of {subject} uses a kind this ob invokes built in")
            }
            Self::Ambiguous(_) => format!(
                "more than one binding of {subject} uses a kind this ob invokes built in, \
                 and nothing chooses between them"
            ),
            Self::Executes(_, kind) => format!(
                "{subject} is bound through {}, whose calls execute, and ob runs nothing \
                 to ask a provider",
                visible(kind)
            ),
            Self::Late => format!("it did not answer within {} seconds", DEADLINE.as_secs()),
            Self::Failed(op, failure) => format!(
                "its {op} call failed{}",
                failure.words().trim_end_matches('.')
            ),
            Self::Unsupplied(unsupplied) => unsupplied.to_string().trim_end_matches('.').to_owned(),
            Self::Malformed(unfit) => unfit.to_string(),
        }
    }
    /// The next step for an operation ob found no way to call, by its key
    /// in the delegate's OBI, `operation`: for two bindings that nothing
    /// chooses between, which are already of a kind ob invokes, to keep one;
    /// otherwise how ob reaches a delegate, which names the bindings to
    /// write.
    pub(super) fn remedy(&self, operation: &str) -> String {
        match self {
            Self::Ambiguous(_) => format!(
                "keep one binding of {} in the provider's OBI",
                crate::text::visible(operation)
            ),
            _ => UNREACHABLE.to_owned(),
        }
    }
    /// Why, as a line about the delegate and ob kind's report give it: the
    /// sentence, and the code of a call that failed.
    pub(crate) fn cause(&self) -> Cause {
        let subject = match self {
            Self::NoBinding(op) | Self::Ambiguous(op) | Self::Executes(op, _) => {
                format!("its {op}")
            }
            _ => String::new(),
        };
        let code = match self {
            Self::Failed(_, failure) => Some(failure.code.clone()),
            Self::Unsupplied(unsupplied) => Some(unsupplied.code().to_owned()),
            _ => None,
        };
        let cause = Cause::new(self.why(&subject), code);
        match self {
            Self::Malformed(unfit) => cause
                .with_details(unfit.details().to_vec())
                .with_next_step("correct the operation's answer"),
            Self::Failed(..) => {
                cause.with_next_step("check the service before you retry the command")
            }
            Self::Unsupplied(_) => {
                cause.with_next_step("provide a binding ob can call without context")
            }
            Self::IncompatibleCheck => cause.with_next_step(
                "correct the provider's checkSource contract before sending source data",
            ),
            Self::Late => cause
                .with_next_step("check the provider's availability before you retry the command"),
            _ => cause,
        }
    }
}
impl std::fmt::Display for Unasked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&said(&self.cause()))
    }
}
/// A cause as a line gives it, its code in a final parenthesis (S4).
pub(crate) fn said(cause: &Cause) -> String {
    crate::output::error_line(cause.message(), cause.code().unwrap_or_default())
}
/// The warning about registration `id`: it could not be asked, and why,
/// `instead` ending its sentence, with the lines below the cause.
pub(crate) fn warning(id: &str, cause: &Cause, instead: &str) -> crate::output::Warning {
    let mut warning = crate::output::Warning::new(unasked(id, &said(cause)) + instead);
    for line in cause.details() {
        warning.detail(line.clone());
    }
    match cause.next_step() {
        Some(step) => warning.hints(vec![owner_step(id, step)]),
        None => warning,
    }
}

pub(crate) fn owner_step(id: &str, step: &str) -> String {
    format!("ask the owner of {} to {step}", crate::text::visible(id))
}

fn unasked(id: &str, why: &str) -> String {
    format!(
        "provider {} could not be asked: {why}",
        crate::text::visible(id)
    )
}

/// Why a delegate's answer to its `op` query did not reach ob: the call's
/// failure as the binding carrying it reported it (S4), its deadline, or an
/// answer that is not what `op` returns. ob cancels the query only at that
/// deadline, so a cancelled call is a late one.
pub(crate) fn unanswered(op: &'static str, error: &KindError<std::io::Error>) -> Unasked {
    match error {
        KindError::Provider(e) if let Some(unsupplied) = unsupplied(e) => {
            Unasked::Unsupplied(unsupplied.clone())
        }
        KindError::Provider(e) => match (unfit(e), crate::kinds::invocation_error(e)) {
            (Some(unfit), _) => Unasked::Malformed(unfit.clone()),
            (None, Some(call)) if call.code() == InvocationError::cancelled().code() => {
                Unasked::Late
            }
            (None, Some(call)) => Unasked::failed(op, call, crate::kinds::explanation(e)),
            (None, None) => Unasked::Malformed(Unfit::unusable(
                op,
                format!(
                    "is not what the operation returns: {}",
                    crate::text::visible(&e.to_string())
                ),
            )),
        },
        KindError::KindMismatch => {
            Unasked::Malformed(Unfit::unusable(op, "describes another kind"))
        }
        KindError::LimitExceeded(resource) => Unasked::Malformed(Unfit::over(op, resource)),
        _ => Unasked::Late,
    }
}

/// ob's error for `kind`, which delegate `id` could not describe, and the
/// hint that shows the registration.
pub(crate) fn undescribed(
    id: &str,
    kind: &str,
    error: &KindError<std::io::Error>,
) -> (String, String) {
    use crate::text::visible;
    let failure = unanswered(DESCRIBE_KIND, error);
    let hint = failure
        .cause()
        .next_step()
        .map_or_else(|| registration_hint(id), |step| owner_step(id, step));
    (
        format!(
            "could not describe {} through provider {}: {failure}",
            visible(kind),
            visible(id)
        ),
        hint,
    )
}

/// The lines below [undescribed]'s sentence: each problem of an answer
/// that fails describeKind's output schema.
pub(crate) fn undescribed_details(error: &KindError<std::io::Error>) -> Vec<String> {
    match error {
        KindError::Provider(e) => answer_details(e),
        _ => Vec::new(),
    }
}

/// The hint after the failure of a delegate that could not be asked, or
/// whose answer was not what its operation returns: the command that shows
/// its registration, which names the OBI ob calls it through.
pub(crate) fn registration_hint(id: &str) -> String {
    format!(
        "ob provider list shows registration {}",
        crate::text::visible(id)
    )
}

/// The warning of a command given `--context` for what delegate `id` does:
/// context is for ob's own calls, and a delegate's is its own (choice 16).
pub(crate) fn context_unsent(id: &str) -> crate::output::Warning {
    crate::output::Warning::new(format!(
        "--context is not sent to provider {}, which acquires its own context",
        crate::text::visible(id)
    ))
    .hints(vec![format!(
        "configure context on provider {}",
        crate::text::visible(id)
    )])
}

/// That delegate `id` could not be asked, and why, when the kind carrying
/// ob's call to it asked for context: the sentence and its code; None when
/// `error` arose another way.
pub(crate) fn never_asked(id: &str, error: &std::io::Error) -> Option<Cause> {
    let cause = Unasked::Unsupplied(unsupplied(error)?.clone()).cause();
    Some(
        Cause::new(
            unasked(id, cause.message()),
            cause.code().map(str::to_owned),
        )
        .with_next_step("provide a binding ob can call without context"),
    )
}
/// Why a delegate's `op` call failed, for ob's error after "through
/// delegate <id>: ": the failure as the binding carrying the call reported
/// it (S4), or an answer that is not what `op` returns, in the words a
/// describe failure uses; None when `error` is not a delegate's.
pub(crate) fn call_failed(op: &'static str, error: &std::io::Error) -> Option<String> {
    match (unfit(error), crate::kinds::invocation_error(error)) {
        (Some(unfit), _) => Some(unfit.to_string()),
        (None, Some(call)) => {
            Some(Unasked::failed(op, call, crate::kinds::explanation(error)).to_string())
        }
        (None, None) => None,
    }
}

#[cfg(test)]
pub(crate) fn answered_with_error(error: &std::io::Error) -> bool {
    crate::kinds::explanation(error).is_some_and(|e| e.service_answered)
}

#[derive(Clone)]
struct Host(Rc<Registry>);
impl Host {
    fn builtin(&self, kind: &str) -> Option<&Provider> {
        self.0.for_invoke(kind).filter(|p| p.origin() == "built-in")
    }
    /// No --yes or approval accompanies a background descriptor query, so
    /// only a built-in kind whose calls do not execute may carry one.
    async fn executes(provider: &Provider, kind: &str, control: CancellationToken) -> bool {
        let Ok(probe) = DescribeKindRequest::new(kind) else {
            return true;
        };
        provider
            .descriptor()
            .describe_kind(probe, control)
            .await
            .map_or(true, |d| d.invoke().is_none_or(|call| call.executes()))
    }
}
impl CanActOnKind for Host {
    /// ob never asks a delegate by running a program, so a binding that could
    /// run one is no choice beside another.
    fn can_act_on(&self, kind: &str) -> bool {
        self.builtin(kind).is_some_and(|p| !can_run_programs(p))
    }
}
/// The steps of a graph can be programs too.
fn can_run_programs(provider: &Provider) -> bool {
    provider.runs_programs() || provider.makes_calls()
}
impl BindingInvoker for Host {
    type Invoke<'a> = Task<'a, Call<()>>;
    type Preflight<'a> = Task<'a, Call<Option<ContextChallenge>>>;
    fn handle_invoke<'a>(
        &'a self,
        request: BindingRequest,
        io: ProviderIo,
        control: CancellationToken,
    ) -> Self::Invoke<'a> {
        Box::pin(async move {
            let binding = request
                .interface
                .binding(&request.binding)
                .ok_or_else(InvocationError::binding_not_found)?;
            let source = binding.source();
            let kind = source.kind();
            let provider = self
                .builtin(&kind)
                .ok_or_else(InvocationError::binding_not_found)?;
            if Self::executes(provider, &kind, control.clone()).await {
                let reason = format!(
                    "the built-in kind {kind} did not disclose a non-executing carrier. Give the provider a binding through a built-in kind that does not execute"
                );
                return Err(
                    InvocationError::new("ERR_REFUSED", JsonValue::string(&reason).ok())
                        .unwrap_or_else(|_| InvocationError::refused()),
                );
            }
            let invoker = provider
                .invoker()
                .ok_or_else(InvocationError::binding_not_found)?;
            // Within a call, the rule for the addresses of that call holds here too.
            let ask = invoker.handle_invoke(request, io, control);
            service::without_a_call(OwnRequest::AsksDelegate, ask).await
        })
    }
    fn handle_preflight<'a>(
        &'a self,
        _: BindingRequest,
        _: CancellationToken,
    ) -> Self::Preflight<'a> {
        Box::pin(async { Ok(None) })
    }
}
impl Delegate {
    pub(crate) fn new(id: String, interface: ConformantDocument, builtins: Rc<Registry>) -> Self {
        let host = Host(builtins);
        let invoker = DefaultOperationInvoker::new(host.clone());
        Self {
            id: id.into(),
            label: super::store::label(&interface).into(),
            failed: Rc::default(),
            described: Rc::default(),
            prompted: None,
            interface,
            host,
            invoker: Rc::new(invoker),
        }
    }
    /// The binding ob would call this delegate's operation `op` through, as
    /// every call to it selects one, found without calling the delegate:
    /// the binding the SDK selects among those of a kind ob invokes built
    /// in, provided the built-in kind carrying it executes nothing; or why
    /// there is none.
    pub(crate) async fn route(&self, op: &'static str) -> Result<openbindings::Binding, Unasked> {
        if op == CHECK_SOURCE && super::jobs::conflicting_check(&self.interface) {
            return Err(Unasked::IncompatibleCheck);
        }
        let binding = match self
            .invoker
            .select(&self.interface, &self.request(op).address)
        {
            Ok(binding) => binding,
            Err(e) if e.code() == "ERR_BINDING_SELECTION_REQUIRED" => {
                return Err(Unasked::Ambiguous(op));
            }
            Err(e) if e.code() == "ERR_OPERATION_NOT_FOUND" => {
                return Err(Unasked::NoOperation(op));
            }
            Err(_) => return Err(self.only_runs(op).unwrap_or(Unasked::NoBinding(op))),
        };
        let kind = binding.source().kind().into_owned();
        let Some(provider) = self.host.builtin(&kind) else {
            return Err(Unasked::NoBinding(op));
        };
        if Host::executes(provider, &kind, CancellationToken::new()).await {
            return Err(Unasked::Executes(op, kind));
        }
        Ok(binding)
    }
    /// Why no binding of `op` can be called, if one would run a program.
    fn only_runs(&self, op: &'static str) -> Option<Unasked> {
        let operation = self.interface.operation_identified_by(op)?;
        let mut kinds = (operation.bindings().into_iter())
            .map(|binding| binding.source().kind().into_owned())
            .filter(|kind| self.host.builtin(kind).is_some_and(can_run_programs));
        kinds.next().map(|kind| Unasked::Executes(op, kind))
    }
    /// Why ob cannot call this delegate's operation `op`, found without
    /// calling the delegate ([Delegate::route]).
    pub(crate) async fn unreachable(&self, op: &'static str) -> Option<Unasked> {
        self.route(op).await.err()
    }
    /// Ask which kinds this delegate supports, within the deadline.
    pub(crate) async fn ask(&self) -> Result<Vec<KindSummary>, Unasked> {
        if let Some(cause) = self.unreachable(LIST_KINDS).await {
            return Err(cause);
        }
        let query = self.list_kinds(CancellationToken::new());
        let items = match tokio::time::timeout(DEADLINE, query).await {
            Err(_) => return Err(Unasked::Late),
            Ok(Ok(items)) => items,
            Ok(Err(KindError::Provider(Fault::Call(e)))) => {
                return Err(Unasked::failed(LIST_KINDS, &e, None));
            }
            Ok(Err(KindError::Provider(Fault::Explained(e)))) => {
                return Err(Unasked::failed(LIST_KINDS, &e.error, Some(&e.explanation)));
            }
            Ok(Err(KindError::Provider(Fault::Unsupplied(unsupplied)))) => {
                return Err(Unasked::Unsupplied(unsupplied));
            }
            Ok(Err(KindError::Provider(Fault::Answer(unfit)))) => {
                return Err(Unasked::Malformed(unfit));
            }
            Ok(Err(KindError::LimitExceeded(resource))) => {
                return Err(Unasked::Malformed(Unfit::over(LIST_KINDS, resource)));
            }
            Ok(Err(_)) => return Err(Unasked::Late),
        };
        // A routing key has to be a unique scalar string.
        let mut seen = std::collections::BTreeSet::new();
        for (i, item) in items.iter().enumerate() {
            let kind = item.kind();
            let why = match kind.as_str() {
                None => format!("names a kind that is not Unicode text (at /{i}/kind)"),
                Some(name) if seen.contains(&name) => {
                    format!("names {} twice (at /{i}/kind)", crate::text::visible(&name))
                }
                Some(name) => {
                    seen.insert(name);
                    continue;
                }
            };
            return Err(Unasked::Malformed(Unfit::unusable(LIST_KINDS, why)));
        }
        Ok(items)
    }
    fn request(&self, key: &'static str) -> OperationRequest {
        OperationRequest::operation(self.interface.clone(), key)
    }
    /// The delegate's own binding for `op`, as the SDK selects it, named
    /// with the delegate's ID and label for a call it failed to carry.
    fn carrier(&self, op: &'static str) -> Carrier {
        use crate::text::visible;
        let delegate = format!("provider {} ({})", visible(&self.id), self.label);
        match self
            .invoker
            .select(&self.interface, &self.request(op).address)
        {
            Ok(binding) => Carrier {
                subject: format!("binding {} of {delegate}", visible(binding.key())),
                kind: binding.source().kind().into_owned(),
                why: None,
                details: Vec::new(),
                unasked: None,
                explanation: None,
            },
            Err(_) => Carrier {
                subject: delegate,
                kind: String::new(),
                why: None,
                details: Vec::new(),
                unasked: None,
                explanation: None,
            },
        }
    }
    /// Whether an error that ends a call to this delegate's operation `op`
    /// is always that of the kind carrying it, which carries none of the
    /// operation's own.
    fn own_errors(&self, op: &'static str) -> bool {
        self.host
            .builtin(&self.carrier(op).kind)
            .is_some_and(Provider::errors_are_its_own)
    }
    /// Record that carrying a call through the binding for `op` failed, as
    /// that binding reported, or in an answer that is not what `op`
    /// returns. Such an answer ends a frame exchange with
    /// ERR_FRAME_PROTOCOL, as the Binding Invoker names a malformed frame,
    /// and a preflight with ERR_EXECUTION_FAILED, which claims no cause; so
    /// does context the kind carrying a preflight asked for, since a
    /// preflight reports a requirement only as its result.
    fn carrying(&self, op: &'static str, fault: impl Into<Fault>) -> InvocationError {
        let mut carrier = self.carrier(op);
        let fault = match fault.into() {
            Fault::Call(error) => Fault::carrying(error),
            fault => fault,
        };
        let error = match fault {
            Fault::Call(error) => error,
            Fault::Explained(explained) => {
                carrier.explanation = Some(explained.explanation);
                explained.error
            }
            Fault::Unsupplied(unsupplied) => {
                carrier.unasked = Some(unasked(&self.id, &unsupplied.to_string()));
                if op == PREFLIGHT_BINDING {
                    InvocationError::execution_failed()
                } else {
                    unsupplied.0
                }
            }
            Fault::Answer(unfit) => {
                carrier.why = Some(unfit.to_string());
                carrier.details = unfit.details().to_vec();
                if op == INVOKE_BINDING {
                    InvocationError::frame_protocol()
                } else {
                    InvocationError::execution_failed()
                }
            }
        };
        self.record(error, carrier)
    }
    /// Record that the call carrying invokeBinding ended before a terminal
    /// frame. The outcome is unknown, which the Binding Invoker reports as
    /// ERR_TRANSPORT_CLOSED however the call ended. What the delegate's own
    /// binding reported stays in the carrier's words.
    fn ended(&self, error: Option<InvocationError>) -> InvocationError {
        let mut carrier = self.carrier(INVOKE_BINDING);
        carrier.why = Some(match error {
            Some(error) => {
                let error = crate::kinds::Exchange::credential_mask().error(error);
                Unasked::failed(INVOKE_BINDING, &error, None).to_string()
            }
            None => format!("its {INVOKE_BINDING} call ended without a terminal frame"),
        });
        self.record(InvocationError::transport_closed(), carrier)
    }
    fn record(&self, error: InvocationError, carrier: Carrier) -> InvocationError {
        self.failed.set(Some(Carried {
            code: error.code().to_owned(),
            data: error.data().map(|d| d.bytes().to_vec()),
            carrier,
        }));
        error
    }
    /// Where this delegate's own binding failed to carry the call that
    /// ended with `error`: None when the delegate answered with it.
    pub(crate) fn carried(&self, error: &InvocationError) -> Option<Carrier> {
        let failed = self.failed.take()?;
        (failed.code == error.code()
            && failed.data.as_deref() == error.data().map(|d| d.bytes()).as_deref())
        .then_some(failed.carrier)
    }
    fn payload(&self, op: &'static str, clean: JsonValue) -> Call<JsonValue> {
        let answer = self
            .prompted
            .as_ref()
            .filter(|grant| op == grant.operation && clean.bytes() == grant.request.bytes())
            .and_then(|grant| grant.answer.take())
            .or_else(|| super::answer::take(&self.id, op, &clean));
        let Some(answer) = answer else {
            return Ok(clean);
        };
        let fields = clean
            .view()
            .members()
            .ok_or_else(InvocationError::frame_protocol)?;
        let mut fields = fields
            .map(|m| {
                Ok((
                    m.name
                        .as_str()
                        .ok_or_else(InvocationError::frame_protocol)?,
                    m.value.to_owned(),
                ))
            })
            .collect::<Call<std::collections::BTreeMap<_, _>>>()?;
        fields.insert(Cow::Borrowed("context"), answer.value().value().clone());
        JsonValue::from_serializable_with_limits(&fields, crate::document_limits::json())
            .map_err(|_| InvocationError::frame_protocol())
    }
    /// Call the delegate's operation `key` with one value, or none, and
    /// take its one answer.
    async fn one(
        &self,
        key: &'static str,
        value: Option<JsonValue>,
        control: CancellationToken,
    ) -> Result<JsonValue, Fault> {
        let may_ask = crate::kinds::may_ask();
        crate::kinds::observe_call(may_ask, None, self.one_observed(key, value, control)).await
    }

    async fn one_observed(
        &self,
        key: &'static str,
        value: Option<JsonValue>,
        control: CancellationToken,
    ) -> Result<JsonValue, Fault> {
        let invocation = self
            .invoker
            .invoke(self.request(key), control)
            .map_err(|_| InvocationError::execution_failed())?;
        let checks = invocation.control();
        let (mut input, mut output) = invocation.split();
        if let Some(value) = value {
            input
                .send(value)
                .await
                .map_err(|_| InvocationError::transport_closed())?;
        }
        input.close();
        let mut result = None;
        while let Some(event) = output.next().await {
            match event {
                OutputEvent::Output(value) if result.is_none() => result = Some(value),
                OutputEvent::Output(_) => {
                    return Err(Fault::Answer(Unfit::unusable(
                        key,
                        "is more than one value",
                    )));
                }
                OutputEvent::InputClosed => (),
                OutputEvent::Complete => {
                    return result.ok_or_else(|| {
                        Fault::Answer(Unfit::unusable(
                            key,
                            "is missing: the call completed without a value",
                        ))
                    });
                }
                OutputEvent::Error(error) => {
                    let fault = if self.own_errors(key) {
                        Fault::carrying(error)
                    } else {
                        error.into()
                    };
                    return Err(self.explained(key, fault, &checks));
                }
                _ => return Err(InvocationError::frame_protocol().into()),
            }
        }
        Err(InvocationError::transport_closed().into())
    }
    /// Keep the carrying provider's explanation with this attempt's error.
    fn explained(
        &self,
        op: &'static str,
        fault: Fault,
        checks: &openbindings_invocation::InvocationControl,
    ) -> Fault {
        let Fault::Call(error) = fault else {
            return fault;
        };
        // A challenge is answered, not explained.
        if error.context_required().is_some() {
            return Fault::Call(error);
        }
        let carrying = (self.invoker)
            .select(&self.interface, &self.request(op).address)
            .ok()
            .and_then(|binding| self.host.builtin(&binding.source().kind()));
        let Some(provider) = carrying else {
            return Fault::Call(error);
        };
        let explanation = provider.explain(
            crate::kinds::CallEnd::Invocation {
                completed_without_output: false,
                error: Some(&error),
                control: checks,
            },
            None,
        );
        if explanation != Explanation::default() {
            Fault::Explained(Box::new(Explained { error, explanation }))
        } else {
            Fault::Call(error)
        }
    }
}

impl KindDescriptor for Delegate {
    type Error = Fault;
    type List<'a> = Task<'a, Result<Vec<KindSummary>, Fault>>;
    type Describe<'a> = Task<'a, Result<KindDescription, Fault>>;
    fn handle_list_kinds(&self, control: CancellationToken) -> Self::List<'_> {
        Box::pin(async move {
            let value = self.one(LIST_KINDS, None, control).await?;
            let limit =
                openbindings_kind_description::DescriptionLimits::default().max_listed_kinds;
            match value.view().elements() {
                Some(items) if items.len() > limit => {
                    Err(Fault::Answer(Unfit::over(LIST_KINDS, "listed-kinds")))
                }
                Some(items) => items
                    .map(|i| KindSummary::from_json(i.to_owned()))
                    .collect::<Result<_, _>>()
                    .map_err(|e| unread(LIST_KINDS, &value, e)),
                None => Err(unread(LIST_KINDS, &value, "it is not an array")),
            }
        })
    }
    fn handle_describe_kind(
        &self,
        request: DescribeKindRequest,
        control: CancellationToken,
    ) -> Self::Describe<'_> {
        Box::pin(async move {
            let kind = request.kind().as_str().map(Cow::into_owned);
            if let Some(kind) = &kind
                && let Some(described) = self.described.borrow().get(kind)
            {
                return described.clone();
            }
            let query = self.one(
                DESCRIBE_KIND,
                Some(request.value().value().clone()),
                control,
            );
            // ob cancels a query its delegate has not answered by the deadline.
            let described = match tokio::time::timeout(DEADLINE, query).await {
                Err(_) => Err(InvocationError::cancelled().into()),
                Ok(Err(fault)) => Err(fault),
                Ok(Ok(value)) => KindDescription::from_json(value.clone())
                    .map_err(|e| unread(DESCRIBE_KIND, &value, e)),
            };
            if let Some(kind) = kind {
                self.described.borrow_mut().insert(kind, described.clone());
            }
            described
        })
    }
}
#[derive(Debug)]
pub(crate) struct ExcludedCheck;
impl std::fmt::Display for ExcludedCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "the provider's checkSource declaration excludes this request. ob did not send it",
        )
    }
}
impl std::error::Error for ExcludedCheck {}

impl SourceChecker for Delegate {
    type Error = std::io::Error;
    type Check<'a> = Task<'a, Result<CheckResult, CheckFailure<std::io::Error>>>;
    fn handle_check_source(
        &self,
        request: CheckSourceRequest,
        control: CancellationToken,
    ) -> Self::Check<'_> {
        Box::pin(async move {
            let operational = |e: InvocationError| CheckFailure::Operational(e.into_io());
            if super::jobs::conflicting_check(&self.interface) {
                // The normal route reports the conflict before requesting any data.
                return Err(CheckFailure::Operational(std::io::Error::other(
                    ExcludedCheck,
                )));
            }
            let clean = check_payload(&request).map_err(operational)?;
            let payload = self.payload(CHECK_SOURCE, clean).map_err(operational)?;
            // Include any response to a context challenge. A valid first
            // request does not imply the same for the answered check.
            if super::jobs::excludes_check(&self.interface, &payload) {
                return Err(CheckFailure::Operational(std::io::Error::other(
                    ExcludedCheck,
                )));
            }
            let result = self
                .one(CHECK_SOURCE, Some(payload), control)
                .await
                .map_err(|e| CheckFailure::Operational(e.into_io()))?;
            CheckResult::from_json(result.clone())
                .map_err(|e| CheckFailure::Operational(unread(CHECK_SOURCE, &result, e).into_io()))
        })
    }
}
impl SourcePuller for Delegate {
    type Error = Fault;
    type Pull<'a> = Task<'a, Result<PullOutcome, PullFailure<Fault>>>;
    fn handle_pull_source(
        &self,
        request: PullRequest,
        control: CancellationToken,
    ) -> Self::Pull<'_> {
        Box::pin(async move {
            let operational = |e: InvocationError| PullFailure::Operational(e.into());
            let payload = pull_payload(&request).map_err(operational)?;
            let payload = self.payload(PULL_SOURCE, payload).map_err(operational)?;
            let value = self
                .one(PULL_SOURCE, Some(payload), control)
                .await
                .map_err(PullFailure::Operational)?;
            PullOutcome::from_json(value.clone())
                .map_err(|e| PullFailure::Operational(unread(PULL_SOURCE, &value, e)))
        })
    }
}
impl BindingInvoker for Delegate {
    type Invoke<'a> = Task<'a, Call<()>>;
    type Preflight<'a> = Task<'a, Call<Option<ContextChallenge>>>;
    fn handle_preflight<'a>(
        &'a self,
        mut request: BindingRequest,
        control: CancellationToken,
    ) -> Self::Preflight<'a> {
        Box::pin(async move {
            request.context = None;
            let payload = request
                .to_json_with_limits(crate::document_limits::json())
                .map_err(|_| InvocationError::frame_protocol())?;
            let payload = self.payload(PREFLIGHT_BINDING, payload)?;
            // The delegate's preflight is one value each way, so any failure
            // is in calling it through its own binding, or in its answer.
            // An answer that is not what preflightBinding returns ends it
            // with no claim about its cause, and ob names what is wrong.
            let response = self
                .one(PREFLIGHT_BINDING, Some(payload), control)
                .await
                .map_err(|fault| self.carrying(PREFLIGHT_BINDING, fault))?;
            if response.view().kind() == openbindings::JsonKind::Null {
                Ok(None)
            } else {
                ContextChallenge::try_from(response.clone())
                    .map(Some)
                    .map_err(|e| {
                        self.carrying(PREFLIGHT_BINDING, unread(PREFLIGHT_BINDING, &response, e))
                    })
            }
        })
    }
    fn handle_invoke<'a>(
        &'a self,
        mut request: BindingRequest,
        io: ProviderIo,
        control: CancellationToken,
    ) -> Self::Invoke<'a> {
        Box::pin(async move {
            request.context = None;
            let opening = request
                .to_json_with_limits(crate::document_limits::json())
                .map_err(|_| InvocationError::frame_protocol())?;
            let opening = self.payload(INVOKE_BINDING, opening)?;
            let wire = self
                .invoker
                .invoke(self.request(INVOKE_BINDING), control)
                .map_err(|_| self.carrying(INVOKE_BINDING, InvocationError::refused()))?;
            match super::frames::relay(opening, io, wire).await {
                Ok(()) => Ok(()),
                Err(super::frames::Failure::Answered(error)) => Err(error),
                Err(super::frames::Failure::Carrying(fault)) => {
                    Err(self.carrying(INVOKE_BINDING, fault))
                }
                Err(super::frames::Failure::Ended(error)) => Err(self.ended(error)),
            }
        })
    }
}

/// A failure in carrying a call, kept to match the error the caller gets.
struct Carried {
    code: String,
    data: Option<Vec<u8>>,
    carrier: Carrier,
}

struct Prompted {
    operation: &'static str,
    request: JsonValue,
    answer: std::cell::Cell<Option<openbindings_context::Context>>,
}

// Called by the service/source seats' terminal challenge collector. The
// collector gets the selected registration ID and the source being requested.
// Returning None declines disclosure. The original registry entry is immutable.
#[allow(dead_code)]
impl Delegate {
    pub(crate) fn prompted_binding(
        &self,
        request: &BindingRequest,
        challenge: &ContextChallenge,
        ask: impl FnOnce(&str, &str, &ContextChallenge) -> Option<openbindings_context::Context>,
    ) -> Call<Option<Self>> {
        let binding = request
            .interface
            .binding(&request.binding)
            .ok_or_else(InvocationError::binding_not_found)?;
        let clean = BindingRequest::new(request.interface.clone(), request.binding.clone())
            .to_json_with_limits(crate::document_limits::json())
            .map_err(|_| InvocationError::frame_protocol())?;
        Ok(self.prompted(
            INVOKE_BINDING,
            clean,
            ask(&self.id, &binding.source_key(), challenge),
        ))
    }

    pub(crate) fn prompted_pull(
        &self,
        request: &PullRequest,
        challenge: &ContextChallenge,
        ask: impl FnOnce(&str, &str, &ContextChallenge) -> Option<openbindings_context::Context>,
    ) -> Call<Option<Self>> {
        let clean = pull_payload(request)?;
        Ok(self.prompted(
            PULL_SOURCE,
            clean,
            ask(&self.id, request.source(), challenge),
        ))
    }

    /// The SDK check carrier has no source key. Keep its answered check inside
    /// this call so an identical kind/data pair at another source cannot use it.
    pub(crate) async fn prompted_check(
        &self,
        source_key: &str,
        request: CheckSourceRequest,
        challenge: &ContextChallenge,
        control: CancellationToken,
        ask: impl FnOnce(&str, &str, &ContextChallenge) -> Option<openbindings_context::Context>,
    ) -> Result<
        Option<CheckResult>,
        openbindings_kind_description::KindError<CheckFailure<std::io::Error>>,
    > {
        use openbindings_kind_description::{KindError, SourceCheckerExt};
        if control.is_cancelled() {
            return Err(KindError::Cancelled);
        }
        let clean = check_payload(&request)
            .map_err(|error| KindError::Provider(CheckFailure::Operational(error.into_io())))?;
        let Some(attempt) =
            self.prompted(CHECK_SOURCE, clean, ask(&self.id, source_key, challenge))
        else {
            return Ok(None);
        };
        attempt.check_source(request, control).await.map(Some)
    }

    fn prompted(
        &self,
        operation: &'static str,
        request: JsonValue,
        answer: Option<openbindings_context::Context>,
    ) -> Option<Self> {
        Some(Self {
            prompted: Some(Rc::new(Prompted {
                operation,
                request,
                answer: std::cell::Cell::new(Some(answer?)),
            })),
            ..self.clone()
        })
    }
}

pub(super) fn pull_payload(request: &PullRequest) -> Call<JsonValue> {
    let mut fields = std::collections::BTreeMap::from([
        ("interface", request.interface().value().to_owned()),
        (
            "source",
            JsonValue::string(request.source()).map_err(|_| InvocationError::frame_protocol())?,
        ),
    ]);
    if let Some(prefix) = request.key_prefix() {
        fields.insert("keyPrefix", prefix.json().to_owned());
    }
    JsonValue::from_serializable_with_limits(&fields, crate::document_limits::json())
        .map_err(|_| InvocationError::frame_protocol())
}
pub(super) fn check_payload(request: &CheckSourceRequest) -> Call<JsonValue> {
    let kind = request
        .kind()
        .as_str()
        .ok_or_else(InvocationError::frame_protocol)?;
    let mut limits = crate::document_limits::json();
    limits.max_bytes = limits.max_bytes.max(request.value().value().text().len());
    let clean = CheckSourceRequest::new_with_limits(kind, request.data(), None, limits)
        .map_err(|_| InvocationError::frame_protocol())?;
    Ok(clean.value().value().clone())
}

#[cfg(test)]
#[test]
fn delegate_answer_failures_identify_the_operation_and_owner_repair() {
    for (value, cause) in [
        ("[]", "does not decode"),
        ("{}", "fails the operation's output schema"),
    ] {
        let Fault::Answer(error) = unread(
            LIST_KINDS,
            &JsonValue::parse(value).unwrap(),
            "does not decode",
        ) else {
            panic!("expected answer failure")
        };
        assert!(error.to_string().contains(cause) && error.to_string().contains(LIST_KINDS));
        let cause = Unasked::Malformed(error).cause();
        assert_eq!(cause.next_step(), Some("correct the operation's answer"));
    }
}

#[cfg(test)]
#[test]
fn the_source_check_handoff_uses_its_actual_request_and_response_bounds() {
    let mut limits = openbindings_kind_description::DescriptionLimits::default();
    limits.max_request_bytes = 150;
    limits.max_response_bytes = 23;
    for (resource, bound) in [("request-bytes", 150), ("response-bytes", 23)] {
        let message = description_bound(resource, limits);
        assert!(message.contains(&format!("{resource} limit of {bound} bytes")));
        assert_eq!(
            description_bound_step(resource, "d_test"),
            if resource == "request-bytes" {
                "reduce the source data ob sends to the provider"
            } else {
                "ask the owner of d_test to reduce the answer"
            },
        );
    }
}

#[cfg(test)]
#[tokio::test]
async fn a_one_answer_delegate_names_the_extra_answer_and_owner_repair() {
    use crate::install_fake::{self, Local};
    let mut doc = serde_json::to_value(
        install_fake::bridge_document("Bridge", "1", "test.kind", &[PULL_SOURCE])
            .document()
            .value(),
    )
    .unwrap();
    doc["bindings"][LIST_KINDS]["data"] = "two-answers".into();
    let interface = openbindings::validate_document(doc.to_string().as_bytes())
        .unwrap()
        .conformant()
        .unwrap();
    let delegate = Delegate::new(
        "d_test".into(),
        interface,
        Rc::new(install_fake::registry(Local::default())),
    );
    let Err(Fault::Answer(error)) = delegate
        .one_observed(LIST_KINDS, None, CancellationToken::new())
        .await
    else {
        panic!("expected extra output")
    };
    assert!(
        error
            .to_string()
            .contains("listKinds answer is more than one value")
    );
    assert_eq!(
        Unasked::Malformed(error).cause().next_step(),
        Some("correct the operation's answer"),
    );
}

#[cfg(test)]
#[tokio::test]
async fn the_broker_names_an_executing_carrier_and_the_binding_to_change() {
    use crate::install_fake::{self, Local};
    let carrier = Local {
        executes: true,
        ..Default::default()
    };
    let calls = carrier.calls.clone();
    let delegate = Delegate::new(
        "d_test".into(),
        install_fake::bridge_document("Bridge", "1", "test.kind", &[PULL_SOURCE]),
        Rc::new(install_fake::registry(carrier)),
    );
    let Err(fault) = delegate
        .one_observed(LIST_KINDS, None, CancellationToken::new())
        .await
    else {
        panic!("expected the broker to refuse the executing carrier")
    };
    let error = fault.into_io();
    let failure = crate::kinds::invocation_error(&error).unwrap();
    assert_eq!(failure.code(), "ERR_REFUSED");
    let reason = failure.data().unwrap().view().as_str().unwrap();
    assert!(reason.contains(install_fake::KIND));
    assert!(reason.contains("did not disclose a non-executing carrier"));
    assert!(
        reason
            .contains("Give the provider a binding through a built-in kind that does not execute")
    );
    assert_eq!(calls.get(), 0);
}
