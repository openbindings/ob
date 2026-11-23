//! Invoke a delegate's own operations through bindings in the retained OBI.
//! Only built-ins bootstrap these calls. A registration never selects its own
//! transport, and caller/stored context is never copied into a delegate request.
use crate::kinds::{Carrier, Provider, Registry};
use openbindings::{ConformantDocument, ExternalSchemas, JsonValue};
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CancellationToken, ContextChallenge, DefaultOperationInvoker,
    INVOKE_BINDING, InvocationError, InvocationSupport, OperationRequest, OutputEvent,
    PREFLIGHT_BINDING, ProviderIo,
};
use openbindings_json_schema_evaluator::DefaultEvaluator;
use openbindings_kind_description::{
    CHECK_SOURCE, CheckFailure, CheckSourceRequest, CheckedSource, DESCRIBE_KIND,
    DescribeKindRequest, KindDescription, KindDescriptor, KindDescriptorExt, KindError,
    KindSummary, LIST_KINDS, SourceChecker,
};
use openbindings_source_pull::{PULL_SOURCE, PullFailure, PullRequest, PullResult, SourcePuller};
use std::{future::Future, pin::Pin, rc::Rc, time::Duration};

/// How long ob waits for a delegate to answer one descriptor query
/// (listKinds, describeKind). A delegate that has not answered by then
/// could not be asked: ob never waits on it indefinitely.
pub(crate) const DEADLINE: Duration = Duration::from_secs(5);

pub(crate) type Task<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;
type Call<T> = Result<T, InvocationError>;
type Invoker = DefaultOperationInvoker<Host, DefaultEvaluator>;

#[derive(Clone)]
pub(crate) struct Delegate {
    id: Rc<str>,
    /// The retained OBI's name and version label, as ob delegate list shows it.
    label: Rc<str>,
    /// The last call this delegate's own binding failed to carry, until
    /// the caller asks where it failed.
    failed: Rc<std::cell::Cell<Option<Carried>>>,
    /// An answer entered for one challenge on this pinned registration.
    /// Registry providers always start without one.
    prompted: Option<Rc<Prompted>>,
    interface: ConformantDocument,
    host: Host,
    invoker: Rc<Invoker>,
}

/// Why ob could not ask a delegate, said in a warning after "could not be
/// asked" or "ob cannot ask this delegate ...".
pub(crate) enum Unasked {
    /// No binding of the operation uses a kind this ob invokes built in.
    NoBinding(&'static str),
    /// More than one does, and the OBI does not choose between them.
    Ambiguous(&'static str),
    /// The selected binding's kind executes what its data names.
    Executes(&'static str, String),
    /// No answer within the deadline.
    Late,
    /// The built-in kind carrying the call got no complete response: the
    /// delegate could not be reached.
    Unreached(Failure),
    /// The call to the operation failed with this code, from the kind
    /// carrying it or from the delegate.
    Failed(&'static str, Failure),
    /// The answer is not a list of kinds with unique names.
    Invalid,
    /// The answer to the operation is not what the operation returns: a
    /// call that ended in ERR_FRAME_PROTOCOL, which the bridge gives an
    /// answer it cannot read as the operation's output.
    Malformed(&'static str),
}
/// What a delegate's answer to `op` must be, in the words of the interface
/// that declares it.
fn returns(op: &str) -> &'static str {
    match op {
        DESCRIBE_KIND => "a description of the kind",
        CHECK_SOURCE => "a source entry",
        PULL_SOURCE => "the additions and report of a pull",
        _ => "what the operation returns",
    }
}
/// A failed listKinds call: its code and, when it gave one, its message.
pub(crate) struct Failure {
    code: String,
    message: Option<String>,
}
/// The built-in OpenAPI kind's code for a request that returned no complete
/// response, such as a refused connection. Only built-in kinds carry a
/// descriptor query, so this is the one code that says nothing answered.
const NO_RESPONSE: &str = "example.openapi.http";
impl Failure {
    fn new(error: &InvocationError) -> Self {
        Self {
            code: error.code().to_owned(),
            message: error
                .data()
                .and_then(|data| data.view().as_str().map(str::to_owned)),
        }
    }
}
/// The relayed text keeps the kind's words after a colon, before its code
/// (S4), controls escaped.
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::text::visible;
        if let Some(message) = &self.message {
            write!(f, ": {}", visible(message))?;
        }
        write!(f, " ({})", visible(&self.code))
    }
}
impl Unasked {
    fn failed(op: &'static str, error: &InvocationError) -> Self {
        if error.code() == InvocationError::frame_protocol().code() {
            return Self::Malformed(op);
        }
        let failure = Failure::new(error);
        if failure.code == NO_RESPONSE {
            Self::Unreached(failure)
        } else {
            Self::Failed(op, failure)
        }
    }
    /// The warning about registration `id`: it could not be reached, or it
    /// could not be asked, and why.
    pub(crate) fn warning(&self, id: &str) -> String {
        match self {
            Self::Unreached(failure) => format!("delegate {id} could not be reached{failure}"),
            cause => format!("delegate {id} could not be asked: {cause}"),
        }
    }
}
impl std::fmt::Display for Unasked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::text::visible;
        match self {
            Self::NoBinding(op) => write!(
                f,
                "no binding of its {op} uses a kind this ob invokes built in"
            ),
            Self::Ambiguous(op) => write!(
                f,
                "more than one binding of its {op} uses a kind this ob invokes built in, \
                 and nothing chooses between them"
            ),
            Self::Executes(op, kind) => write!(
                f,
                "its {op} binding uses {}, whose calls execute, and ob runs nothing \
                 to ask a delegate",
                visible(kind)
            ),
            Self::Late => write!(f, "it did not answer within {} seconds", DEADLINE.as_secs()),
            Self::Unreached(failure) => write!(f, "it could not be reached{failure}"),
            Self::Failed(op, failure) => write!(f, "its {op} call failed{failure}"),
            Self::Invalid => f.write_str("its answer is not a list of kinds with unique names"),
            Self::Malformed(op) => write!(f, "its {op} answer is not {}", returns(op)),
        }
    }
}

/// ob's error for `kind`, which delegate `id` could not describe, and the
/// hint that shows the registration: the describeKind call's failure as
/// the binding carrying it reported it (S4), its deadline, or an answer
/// that describes no kind. ob cancels the query only at that deadline, so
/// a cancelled call is a late one.
pub(crate) fn undescribed(
    id: &str,
    kind: &str,
    error: &KindError<std::io::Error>,
) -> (String, String) {
    use crate::text::visible;
    let call = match error {
        KindError::Provider(e) => crate::kinds::invocation_error(e),
        _ => None,
    };
    let cause = match call {
        Some(e) if e.code() == InvocationError::cancelled().code() => Unasked::Late,
        Some(e) => Unasked::failed(DESCRIBE_KIND, e),
        None => Unasked::Malformed(DESCRIBE_KIND),
    };
    (
        format!(
            "could not describe {} through delegate {}: {cause}",
            visible(kind),
            visible(id)
        ),
        registration_hint(id),
    )
}

/// The hint after a delegate's failure: the command that shows its
/// registration, which names the OBI ob calls it through.
pub(crate) fn registration_hint(id: &str) -> String {
    format!(
        "ob delegate list shows registration {}",
        crate::text::visible(id)
    )
}

/// Why a delegate's `op` call failed, for ob's error after "through
/// delegate <id>: ": the failure as the binding carrying the call reported
/// it (S4), or an answer that is not what `op` returns, in the words a
/// describe failure uses.
pub(crate) fn call_failed(op: &'static str, error: &InvocationError) -> String {
    Unasked::failed(op, error).to_string()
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
impl InvocationSupport for Host {
    fn can_invoke(&self, kind: &str) -> bool {
        self.builtin(kind).is_some()
    }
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
            let provider = self
                .builtin(source.kind())
                .ok_or_else(InvocationError::binding_not_found)?;
            if Self::executes(provider, source.kind(), control.clone()).await {
                return Err(InvocationError::refused());
            }
            provider
                .invoker()
                .ok_or_else(InvocationError::binding_not_found)?
                .handle_invoke(request, io, control)
                .await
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
        let invoker = DefaultOperationInvoker::new(
            host.clone(),
            DefaultEvaluator::new(),
            ExternalSchemas::default(),
        );
        Self {
            id: id.into(),
            label: super::store::label(&interface).into(),
            failed: Rc::default(),
            prompted: None,
            interface,
            host,
            invoker: Rc::new(invoker),
        }
    }
    /// Why ob cannot call this delegate's descriptor operation `op`, found
    /// without calling the delegate: the binding the SDK would select for
    /// it, and whether the built-in kind carrying that call executes.
    pub(crate) async fn unreachable(&self, op: &'static str) -> Option<Unasked> {
        let binding = match self
            .invoker
            .select(&self.interface, &self.request(op).address)
        {
            Ok(binding) => binding,
            Err(e) if e.code() == "ERR_BINDING_SELECTION_REQUIRED" => {
                return Some(Unasked::Ambiguous(op));
            }
            Err(_) => return Some(Unasked::NoBinding(op)),
        };
        let source = binding.source();
        let kind = source.kind();
        let Some(provider) = self.host.builtin(kind) else {
            return Some(Unasked::NoBinding(op));
        };
        Host::executes(provider, kind, CancellationToken::new())
            .await
            .then(|| Unasked::Executes(op, kind.to_owned()))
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
            Ok(Err(KindError::Provider(e)))
                if e.code() != InvocationError::frame_protocol().code() =>
            {
                return Err(Unasked::failed(LIST_KINDS, &e));
            }
            Ok(Err(_)) => return Err(Unasked::Invalid),
        };
        // A routing key has to be a unique scalar string.
        let mut seen = std::collections::BTreeSet::new();
        if items
            .iter()
            .all(|k| k.kind().as_str().is_some_and(|s| seen.insert(s)))
        {
            Ok(items)
        } else {
            Err(Unasked::Invalid)
        }
    }
    fn request(&self, key: &'static str) -> OperationRequest {
        OperationRequest::operation(self.interface.clone(), key)
    }
    /// The delegate's own binding for `op`, as the SDK selects it, named
    /// with the delegate's ID and label for a call it failed to carry.
    fn carrier(&self, op: &'static str) -> Carrier {
        use crate::text::visible;
        let delegate = format!("delegate {} ({})", visible(&self.id), self.label);
        match self
            .invoker
            .select(&self.interface, &self.request(op).address)
        {
            Ok(binding) => Carrier {
                subject: format!("binding {} of {delegate}", visible(binding.key())),
                kind: binding.source().kind().to_owned(),
            },
            Err(_) => Carrier {
                subject: delegate,
                kind: String::new(),
            },
        }
    }
    /// Record that carrying a call through the binding for `op` failed.
    fn carrying(&self, op: &'static str, error: InvocationError) -> InvocationError {
        self.failed.set(Some(Carried {
            code: error.code().to_owned(),
            data: error.data().map(|d| d.bytes().to_vec()),
            carrier: self.carrier(op),
        }));
        error
    }
    /// Where this delegate's own binding failed to carry the call that
    /// ended with `error`: None when the delegate answered with it.
    pub(crate) fn carried(&self, error: &InvocationError) -> Option<Carrier> {
        let failed = self.failed.take()?;
        (failed.code == error.code() && failed.data.as_deref() == error.data().map(|d| d.bytes()))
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
        fields.insert("context", answer.value().value().clone());
        JsonValue::from_serializable(&fields).map_err(|_| InvocationError::frame_protocol())
    }
    async fn one(
        &self,
        key: &'static str,
        value: Option<JsonValue>,
        control: CancellationToken,
    ) -> Call<JsonValue> {
        let invocation = self
            .invoker
            .invoke(self.request(key), control)
            .map_err(|_| InvocationError::execution_failed())?;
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
                OutputEvent::InputClosed => (),
                OutputEvent::Complete => return result.ok_or_else(InvocationError::frame_protocol),
                OutputEvent::Error(error) => return Err(error),
                _ => return Err(InvocationError::frame_protocol()),
            }
        }
        Err(InvocationError::transport_closed())
    }
}

impl KindDescriptor for Delegate {
    type Error = InvocationError;
    type List<'a> = Task<'a, Call<Vec<KindSummary>>>;
    type Describe<'a> = Task<'a, Call<KindDescription>>;
    fn handle_list_kinds(&self, control: CancellationToken) -> Self::List<'_> {
        Box::pin(async move {
            let value = self.one(LIST_KINDS, None, control).await?;
            let items = value
                .view()
                .elements()
                .ok_or_else(InvocationError::frame_protocol)?;
            if items.len()
                > openbindings_kind_description::DescriptionLimits::default().max_listed_kinds
            {
                return Err(InvocationError::frame_protocol());
            }
            items
                .map(|i| {
                    KindSummary::from_json(i.to_owned())
                        .map_err(|_| InvocationError::frame_protocol())
                })
                .collect()
        })
    }
    fn handle_describe_kind(
        &self,
        request: DescribeKindRequest,
        control: CancellationToken,
    ) -> Self::Describe<'_> {
        Box::pin(async move {
            let query = self.one(
                DESCRIBE_KIND,
                Some(request.value().value().clone()),
                control,
            );
            // ob cancels a query its delegate has not answered by the deadline.
            let value = tokio::time::timeout(DEADLINE, query)
                .await
                .map_err(|_| InvocationError::cancelled())??;
            KindDescription::from_json(value).map_err(|_| InvocationError::frame_protocol())
        })
    }
}
impl SourceChecker for Delegate {
    type Error = InvocationError;
    type Check<'a> = Task<'a, Result<CheckedSource, CheckFailure<InvocationError>>>;
    fn handle_check_source(
        &self,
        request: CheckSourceRequest,
        control: CancellationToken,
    ) -> Self::Check<'_> {
        Box::pin(async move {
            let fail = || CheckFailure::Operational(InvocationError::frame_protocol());
            let clean = check_payload(&request).map_err(CheckFailure::Operational)?;
            let payload = self
                .payload(CHECK_SOURCE, clean)
                .map_err(CheckFailure::Operational)?;
            let result = self
                .one(CHECK_SOURCE, Some(payload), control)
                .await
                .map_err(|e| match e.context_required() {
                    Some(c) => CheckFailure::ContextRequired(c),
                    None => CheckFailure::Operational(e),
                })?;
            CheckedSource::from_json(result).map_err(|_| fail())
        })
    }
}
impl SourcePuller for Delegate {
    type Error = InvocationError;
    type Pull<'a> = Task<'a, Result<PullResult, PullFailure<InvocationError>>>;
    fn handle_pull_source(
        &self,
        request: PullRequest,
        control: CancellationToken,
    ) -> Self::Pull<'_> {
        Box::pin(async move {
            let fail = || PullFailure::Operational(InvocationError::frame_protocol());
            let payload = pull_payload(&request).map_err(PullFailure::Operational)?;
            let payload = self
                .payload(PULL_SOURCE, payload)
                .map_err(PullFailure::Operational)?;
            let value = self
                .one(PULL_SOURCE, Some(payload), control)
                .await
                .map_err(|e| match e.context_required() {
                    Some(c) => PullFailure::ContextRequired(c),
                    None => PullFailure::Operational(e),
                })?;
            PullResult::from_json(value).map_err(|_| fail())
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
                .to_json()
                .map_err(|_| InvocationError::frame_protocol())?;
            let payload = self.payload(PREFLIGHT_BINDING, payload)?;
            // The delegate's preflight is one value each way, so any failure
            // is in calling it through its own binding, or in its answer.
            let response = self
                .one(PREFLIGHT_BINDING, Some(payload), control)
                .await
                .map_err(|e| self.carrying(PREFLIGHT_BINDING, e))?;
            if response.view().kind() == openbindings::JsonKind::Null {
                Ok(None)
            } else {
                ContextChallenge::try_from(response).map(Some).map_err(|_| {
                    self.carrying(PREFLIGHT_BINDING, InvocationError::frame_protocol())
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
                .to_json()
                .map_err(|_| InvocationError::frame_protocol())?;
            let opening = self.payload(INVOKE_BINDING, opening)?;
            let wire = self
                .invoker
                .invoke(self.request(INVOKE_BINDING), control)
                .map_err(|_| self.carrying(INVOKE_BINDING, InvocationError::refused()))?;
            match super::frames::relay(opening, io, wire).await {
                Ok(()) => Ok(()),
                Err(super::frames::Failure::Answered(error)) => Err(error),
                Err(super::frames::Failure::Carrying(error)) => {
                    Err(self.carrying(INVOKE_BINDING, error))
                }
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
            .to_json()
            .map_err(|_| InvocationError::frame_protocol())?;
        Ok(self.prompted(
            INVOKE_BINDING,
            clean,
            ask(&self.id, binding.source_key(), challenge),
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
        Option<CheckedSource>,
        openbindings_kind_description::KindError<CheckFailure<InvocationError>>,
    > {
        use openbindings_kind_description::{KindError, SourceCheckerExt};
        if control.is_cancelled() {
            return Err(KindError::Cancelled);
        }
        let clean = check_payload(&request)
            .map_err(|error| KindError::Provider(CheckFailure::Operational(error)))?;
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
    let fields = std::collections::BTreeMap::from([
        ("interface", request.interface().value().to_owned()),
        (
            "source",
            JsonValue::string(request.source()).map_err(|_| InvocationError::frame_protocol())?,
        ),
    ]);
    JsonValue::from_serializable(&fields).map_err(|_| InvocationError::frame_protocol())
}
pub(super) fn check_payload(request: &CheckSourceRequest) -> Call<JsonValue> {
    let kind = request
        .kind()
        .as_str()
        .ok_or_else(InvocationError::frame_protocol)?;
    let clean = CheckSourceRequest::new(kind, request.data(), None)
        .map_err(|_| InvocationError::frame_protocol())?;
    Ok(clean.value().value().clone())
}
