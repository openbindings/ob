//! Binding invocation over the SDK's `BindingInvoker`.
mod others;

use crate::{
    AUTHORIZATION_REQUIRED, Deviation, KIND, NEEDS_CLIENT_SUPPORT, PARTLY_ACCEPTED, PROTOCOL_ERROR,
    RESULT_MISMATCH, Revision, TASK_LEFT, TOOL_ERROR,
    agree::{Agreement, NoAgreement, settle, wants_authorization},
    ask::{self, Entry, Offers},
    common::Common,
    data::{BadData, Output, Server, Side, SourceData, Votes, can_carry, read_source},
    decode::{
        Emitted, Reading, notification_as_evidence, read_answer, read_checked_answer, read_handle,
        read_notification,
    },
    json,
    kept::NoRoom,
    link::{
        Answer, Asker, CANCEL_WAIT_MS, Challenge, Connector, Failure, Followed, Joined, Obstacle,
        Session, Stage, Step, Supplied, Work, or_never,
    },
    output::{Check, OutputSchema},
    project::{Cursor, MAX_PAGES},
    request::{
        ACKNOWLEDGED, Bound, LOG_LEVEL, Method, PROGRESS, Read, Request, TASK_STATE, Task,
        Unplaced, grants, read_request,
    },
    schema::{is_object, marks},
    wire,
};
use openbindings::{ConformantDocument, JsonKind, JsonLimits, JsonObject, JsonRef, JsonValue};
use openbindings_invocation::{
    BindingInvoker, BindingRequest, CanActOnKind, CancellationToken, Context, ContextChallenge,
    InvocationError, InvocationLimits, ProviderIo,
};
use std::{
    cell::Cell,
    collections::{BTreeSet, VecDeque},
    fmt,
    sync::Arc,
};

/// How often one call may be sent: continued, after accounts were linked, or with new
/// authorization. A limit of this implementation.
const MAX_ROUNDS: usize = 16;
/// How many questions about a task may be lost since it was last seen alive, and how many may be
/// answered with an error in place of its result. A limit of this implementation. The number of
/// questions that are answered has none.
const MAX_LOST: usize = 3;
/// Pending selected notifications while the server has not identified the task.
/// Exceeding this local bound fails the exchange rather than losing an output.
const MAX_EARLY: usize = 32;

/// Invokes bindings of this kind through servers that the host's connector opens.
pub struct McpTools<C> {
    pub connector: C,
    /// Always `Deviation::None` outside a sensitivity check.
    pub deviation: Deviation,
    /// The largest encoded error this provider reports with its `data`.
    ///
    /// The SDK replaces a larger error, code included, with `ERR_EXECUTION_FAILED`, and a provider
    /// cannot see the limit in force. A host that lowers `InvocationLimits::max_error_bytes` must
    /// therefore lower this value as well.
    pub max_error_bytes: usize,
    /// The largest listing of tools that is read, all pages together. A longer one is partial.
    pub max_listing_bytes: usize,
}

impl<C> McpTools<C> {
    pub fn new(connector: C) -> Self {
        Self {
            connector,
            deviation: Deviation::None,
            max_error_bytes: InvocationLimits::default().max_error_bytes,
            max_listing_bytes: 16 * 1024 * 1024,
        }
    }
}

/// For the local host only: an error's `data` was too large and was left out.
#[derive(Debug)]
pub struct DataOmitted;
impl fmt::Display for DataOmitted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the server's answer was too large to report with the error")
    }
}
impl std::error::Error for DataOmitted {}

/// The server did not answer this message of the opening within the host's limit, and nothing was
/// called. For `tools/list`: no answer came to the listing that was to correct a call whose header
/// fields the server had rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotAnswered {
    pub method: &'static str,
}
impl fmt::Display for NotAnswered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the server did not answer {}", self.method)
    }
}
impl std::error::Error for NotAnswered {}

/// The session that the bindings of a source share has this revision, and the binding was refused
/// because of it. Another source would serve it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OtherRevision {
    pub revision: Revision,
}
impl fmt::Display for OtherRevision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the shared session has revision {}, not for this binding",
            self.revision.as_str()
        )
    }
}
impl std::error::Error for OtherRevision {}

/// A page was not asked for, because this session did not give the cursor, or this client has
/// forgotten it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorNotKnown;
impl fmt::Display for CursorNotKnown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the session is not known to have given this cursor: begin at the first page")
    }
}
impl std::error::Error for CursorNotKnown {}

/// A JSON-RPC error, for the local host. It enters the outcome only when the author includes
/// errors, or when its code has an ending of its own.
#[derive(Debug)]
pub struct ProtocolError {
    pub code: Option<i64>,
    pub message: Option<String>,
    /// As received.
    pub data: Option<JsonValue>,
}
impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.code {
            Some(code) => write!(f, "the MCP server answered with JSON-RPC error {code}"),
            None => f.write_str("the MCP server answered with a JSON-RPC error"),
        }
    }
}
impl std::error::Error for ProtocolError {}

/// For the local host only: the server rejected the call for its header fields, and now the same
/// call goes out with those that the tool asks for. **It is no reason for what comes after.** When
/// it is the last diagnostic, the call succeeded, or it ended in a way that has no diagnostic, such
/// as a bare status or a lost answer.
#[derive(Debug)]
pub struct Corrected {
    /// What the server said to the first sending. It was reported alone before.
    pub rejection: ProtocolError,
}
impl fmt::Display for Corrected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "the MCP server rejected the header fields of the call, and it was sent again with \
             those that the tool asks for now",
        )
    }
}
impl std::error::Error for Corrected {}

/// For the local host only: a change came before the server acknowledged the listen, which it must
/// not do, and was dropped.
#[derive(Debug)]
pub struct ChangeDropped;
impl fmt::Display for ChangeDropped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the server sent a change before it acknowledged the subscription")
    }
}
impl std::error::Error for ChangeDropped {}

/// For the local host only: the server asked for authorization after it had taken the call, and the
/// host gave none. It is no reason to call again. What the server asked for last, such as a missing
/// scope, stands here alone. It is the server's word, unverified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotAuthorized {
    pub status: u16,
    pub challenges: Vec<Challenge>,
}
impl fmt::Display for NotAuthorized {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the server had taken the call when it refused a message with {} for want of \
             authorization",
            self.status
        )
    }
}
impl std::error::Error for NotAuthorized {}

/// For the local host only: a client was asked for context that it did not declare. It may have
/// ignored that, and its answer does not say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextNotDeclared;
impl fmt::Display for ContextNotDeclared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the client was asked for context and did not declare that it can give any")
    }
}
impl std::error::Error for ContextNotDeclared {}

/// For the local host only: the answer named another address, and the client did not go there.
/// `location` is the server's word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotFollowed {
    pub status: u16,
    pub location: Option<String>,
}
impl fmt::Display for NotFollowed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the MCP server answered with a redirect ({}) that is not followed", self.status)
    }
}
impl std::error::Error for NotFollowed {}

/// For the local host only: the request succeeded, and its whole effect ended with the session of
/// this invocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NothingLeft;
impl fmt::Display for NothingLeft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "the server's session ended with the invocation, and what was asked for with it",
        )
    }
}
impl std::error::Error for NothingLeft {}

/// For the local host only: what became known about a 2025-11-25 task and is no part of the
/// outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskNotice {
    /// The work was done, and only its result could not be had.
    ResultLost,
    /// More notices came before the handle than are kept.
    StateDropped,
    /// With the new authorization the server does not know the task. It may still run.
    OutOfReach,
    /// The answer that may have brought a handle was lost. Work may go on that nobody can name.
    MayExist,
    /// The server makes no tasks, or its tool runs as none. The call that follows is an ordinary
    /// one, so the host's limit for it covers the whole work, and a lost connection ends it.
    NotOffered,
}
impl fmt::Display for TaskNotice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ResultLost => "the task was completed, but its result could not be had",
            Self::StateDropped => {
                "too many notifications before the task id, the task may still exist"
            }
            Self::OutOfReach => "the task cannot be asked for with the new authorization",
            Self::MayExist => "the answer to a call for a task was lost, and a task may exist",
            Self::NotOffered => {
                "the tool runs as no task here, and one call lasts as long as the work"
            }
        })
    }
}
impl std::error::Error for TaskNotice {}

/// For the local host only: what the server said beside the state of a task that failed or was
/// cancelled and whose outcome was read. The caller has the outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskSaid {
    pub status: String,
    pub message: String,
}
impl fmt::Display for TaskSaid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the server said of the {} task: {}", self.status, self.message)
    }
}
impl std::error::Error for TaskSaid {}

/// For the local host only: the handle of this task is being handed to the caller. **Whether it was
/// accepted or read is not known.** It is reported just before the output is offered, because a
/// caller on another thread may end the invocation right after, and later reports are ignored.
/// After a caller who left early, the task may go on at this server. If the invocation had not
/// accepted the handle, the client asks the server to cancel the task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandedOver {
    pub task: String,
    pub server: Server,
}
impl fmt::Display for HandedOver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "task {} is being handed to the caller. Whether anybody read it is not known",
            self.task
        )
    }
}
impl std::error::Error for HandedOver {}

/// For the local host only: why the server ended a listen of 2026-07-28.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListenEnded {
    pub reason: String,
}
impl fmt::Display for ListenEnded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the server ended the listen: {}", self.reason)
    }
}
impl std::error::Error for ListenEnded {}

/// Where a 2025-11-25 task stands. `None` for one without a known status.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stand {
    Working,
    NeedsInput,
    Completed,
    Failed,
    Cancelled,
}
fn stand(task: &JsonValue) -> Option<Stand> {
    let status = task.get("status").and_then(|status| status.as_str())?;
    Some(match &*status {
        "working" => Stand::Working,
        "input_required" => Stand::NeedsInput,
        "completed" => Stand::Completed,
        "failed" => Stand::Failed,
        "cancelled" => Stand::Cancelled,
        _ => return None,
    })
}

fn refused(reason: &str) -> InvocationError {
    let data = json::value(json::object([("reason", json::quote(reason))]));
    InvocationError::new("ERR_REFUSED", data).expect("a nonempty code")
}

fn bare(code: &str) -> InvocationError {
    InvocationError::new(code, None).expect("a nonempty code")
}

/// Whether the SDK lets the error through. The same measure that it applies when the invocation
/// ends.
fn fits(error: &InvocationError, most: usize) -> bool {
    let mut limits = JsonLimits::default();
    limits.max_bytes = most;
    error.to_json_with_limits(limits).is_ok()
}

/// An error with `data`, or without it when both exceed `most` encoded bytes.
fn reported(io: &ProviderIo, code: &str, data: JsonValue, most: usize) -> InvocationError {
    let complete = InvocationError::new(code, Some(data)).expect("a nonempty code");
    if fits(&complete, most) {
        return complete;
    }
    io.report_diagnostic(Arc::new(DataOmitted));
    bare(code)
}

/// Resolve the context a source names, or describe all of it. The fixed values stand beside it.
/// `Err(None)` when it names more than a challenge can hold.
pub(crate) fn credentials(
    source: &SourceData,
    context: Option<&Context>,
) -> Result<Supplied, Option<ContextChallenge>> {
    let is_field = matches!(source.server, Some(Server::Url(_)));
    let found: Option<Vec<_>> = source
        .context
        .iter()
        .map(|(name, member)| {
            let value = context?.value().value().get(member)?.as_str()?.into_owned();
            can_carry(&value, is_field).then(|| (name.clone(), value))
        })
        .collect();
    let context = found.ok_or_else(|| challenge(source))?;
    Ok(Supplied { context, fixed: source.fixed.clone() })
}

fn challenge(source: &SourceData) -> Option<ContextChallenge> {
    let mut names: Vec<&str> = source.context.iter().map(|(_, member)| &**member).collect();
    names.sort_unstable();
    names.dedup();
    let properties = json::object(
        names.iter().map(|name| (*name, r#"{"type":"string","writeOnly":true}"#.to_owned())),
    );
    let schema = json::object([
        ("type", json::quote("object")),
        ("properties", properties),
        ("required", json::array(names.iter().map(|name| json::quote(name)))),
    ]);
    let message = json::quote("The MCP server needs values that were not supplied.");
    let text = json::object([("message", message), ("schema", schema)]);
    ContextChallenge::try_from(json::value(text)?).ok()
}

/// Whether the whole effect of the request is on what follows in its session.
fn is_for_later(asked: &Request) -> bool {
    matches!(asked.method, Method::Subscribe | Method::SetLogLevel) && asked.emit.is_empty()
}

/// Whether this request asks for a page by a cursor. Under 2025-11-25 that is good only in the
/// session that gave it.
fn holds_cursor(asked: &Request, params: &JsonValue) -> bool {
    asked.method.has_pages() && params.get("cursor").is_some()
}

/// Whether the client starts a program for this invocation alone.
fn starts_alone(source: &SourceData, server: Option<&Server>) -> bool {
    !source.shared && matches!(server, Some(Server::Command { .. }))
}

// A failed or cancelled input never yields graceful end of input.
// With no mapping, decline the stream without waiting for it.
async fn receive(
    io: &mut ProviderIo,
    input: Option<crate::request::Contributions<'_>>,
) -> Result<Option<JsonValue>, InvocationError> {
    let Some(mut input) = input else {
        io.close_input();
        return Ok(None);
    };
    while let Some(value) = io.next().await {
        input.push(value).map_err(unplaced)?;
    }
    input.finish().map_err(unplaced)
}

fn unplaced(why: Unplaced) -> InvocationError {
    refused(match why {
        Unplaced::Value => "input-value",
        Unplaced::Beyond => "implementation",
    })
}

/// An error that the caller could have avoided, unless the binding takes nothing from the caller.
fn at_fault(takes_input: bool) -> InvocationError {
    refused(if takes_input { "input-value" } else { "binding-data" })
}

/// What every binding of this source says about the revision of its shared session. It is the same
/// whoever comes first. One that cannot be read says nothing.
pub(crate) fn votes(interface: &ConformantDocument, source: &str, permitted: &[Revision]) -> Votes {
    let bindings = interface.bindings().unwrap_or_default();
    let ours = bindings.iter().filter(|binding| binding.source_key() == source);
    let bound = ours.filter_map(|binding| read_request(binding.data().as_ref()).ok());
    let each = bound.map(|bound| {
        let mut defined = permitted.to_vec();
        defined.retain(|revision| bound.defined_by(Side::Server, *revision));
        defined
    });
    Votes { permitted: permitted.to_vec(), each: each.collect() }
}

/// What the document says, and the revisions that define what is bound. Needs no host.
fn read(request: &BindingRequest) -> Result<(SourceData, Bound), InvocationError> {
    let binding = request
        .interface
        .binding(&request.binding)
        .ok_or_else(InvocationError::binding_not_found)?;
    let source = binding.source();
    if source.kind() != KIND {
        return Err(InvocationError::refused());
    }
    let read = (read_source(source.data().as_ref()), read_request(binding.data().as_ref()));
    let (mut source, bound) = match read {
        (Ok(source), Ok(bound)) => (source, bound),
        // Data that the kind does not define is named before a limit of this implementation.
        (Err(BadData::Source), _) => return Err(refused("source-data")),
        (_, Err(BadData::Binding)) => return Err(refused("binding-data")),
        _ => return Err(refused("implementation")),
    };
    // Only a revision that defines the request may be agreed. When none is left, nothing is started
    // to find that out.
    let describes = source.describes;
    let permitted = source.revisions.clone();
    source.revisions.retain(|revision| bound.defined_by(describes, *revision));
    if source.revisions.is_empty() {
        return Err(refused("revision"));
    }
    if source.shared && describes == Side::Server && permitted.len() > 1 {
        source.votes = Some(votes(&request.interface, &binding.source_key(), &permitted));
    }
    if source.revisions.iter().all(|revision| bound.cannot_be_whole(*revision)) {
        return Err(refused("binding-data"));
    }
    Ok((source, bound))
}

/// Everything else that can be decided about a request to a server without that server. Starts and
/// contacts nothing. `most` is as in [`reported`].
fn prepare(
    source: &mut SourceData,
    asked: &Request,
    context: Option<&Context>,
    connector: &impl Connector,
    most: usize,
) -> Result<(Server, Supplied), InvocationError> {
    if asked.follows() {
        // Only under 2025-11-25 can the call become the task that the author asked for.
        source.revisions.sort_by_key(|revision| *revision == Revision::Modern2026);
    }
    let server = source.server.take().or_else(|| connector.server());
    // Under 2026-07-28 a server at an address runs by itself and has no sessions.
    if source.revisions == [Revision::Modern2026] && matches!(server, Some(Server::Url(_))) {
        source.shared = false;
        source.votes = None;
    }
    // Without input the fixed arguments are all there is, and their marks can be judged now.
    if asked.input.is_none() && matches!(server, Some(Server::Url(_))) {
        let params = asked.place(None).map_err(unplaced)?;
        let arguments = params.get("arguments").map(|arguments| arguments.to_owned());
        let fields = wire::parameter_fields(&asked.parameter_headers, arguments.as_ref());
        if fields.is_err() && source.revisions == [Revision::Modern2026] {
            return Err(at_fault(false));
        }
    }
    reachable(connector, source, server.as_ref())?;
    // The program that this client starts ends with the invocation, and nothing would be left.
    let ends = starts_alone(source, server.as_ref());
    let handle = asked.task.as_ref().is_some_and(|task| !task.follow);
    // A cursor that the binding fixes itself.
    let foreign = source.revisions == [Revision::Legacy2025]
        && asked.input.is_none()
        && asked.place(None).is_ok_and(|params| holds_cursor(asked, &params));
    if ends && (handle || is_for_later(asked) || foreign) {
        return Err(refused("exchange"));
    }
    opening(source, server, context, most)
}

/// Refuse a server that this client cannot ask, or that its host does not permit. No context could
/// help, so nobody is asked for any.
fn reachable(
    connector: &impl Connector,
    source: &SourceData,
    server: Option<&Server>,
) -> Result<(), InvocationError> {
    let asked = server.map(|server| connector.can_ask(server, &source.names(), &source.fixed));
    asked.unwrap_or(Ok(())).map_err(|obstacle| {
        refused(match obstacle {
            Obstacle::Client => "implementation",
            Obstacle::Host => "host",
        })
    })
}

/// The server and what it needs of the context.
fn opening(
    source: &mut SourceData,
    server: Option<Server>,
    context: Option<&Context>,
    most: usize,
) -> Result<(Server, Supplied), InvocationError> {
    source.server = server;
    let supplied = credentials(source, context).map_err(|challenge| {
        // The number and the length of the names are the document's.
        let challenge = challenge.map(InvocationError::challenge);
        challenge.filter(|error| fits(error, most)).unwrap_or_else(|| refused("implementation"))
    })?;
    Ok((source.server.take().ok_or_else(|| refused("host"))?, supplied))
}

/// How far a call had come when an answer failed to arrive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reached {
    /// The revision was not settled, so the call was not sent.
    NotYet,
    /// The call, and nothing before speaks against the server's word that nothing happened.
    First,
    /// The server wants the same call again after an elicitation (`-32042`). It does not say that
    /// its tool did nothing before.
    Asked,
    /// Something of the call may have had effects: a round was answered, progress or a redirect
    /// came, or the call was refused with 403 before.
    Later,
}

/// Whether the tool may have run although the call was refused. A server may find out in the midst
/// of the work which scope it needs.
fn is_late(failure: &Failure) -> bool {
    matches!(failure, Failure::Unauthorized { status: 403, .. })
}

/// What a listing says about one tool.
enum Listed {
    Tool(JsonValue),
    Nowhere,
    /// The server refused, or its answer is no listing.
    Unreadable,
    Failed(Failure),
    /// The tool may stand on a page that this client does not read.
    Beyond,
}

/// What becomes of a message that has no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    /// The host gave new authorization, and the message is sent again.
    Again,
    Over,
    /// Progress of the refused call came, so the tool had begun.
    Begun,
}

/// Tell the local host where the server pointed.
fn note_redirect(io: &ProviderIo, failure: &Failure) {
    if let Failure::Redirected { status, location } = failure {
        let (status, location) = (*status, location.clone());
        io.report_diagnostic(Arc::new(NotFollowed { status, location }));
    }
}

/// Tell the local host what the server asked for after it had taken the call.
fn note_refusal(io: &ProviderIo, failure: &Failure) {
    if let Failure::Unauthorized { status, challenges } = failure
        && wants_authorization(*status, challenges)
    {
        let (status, challenges) = (*status, challenges.clone());
        io.report_diagnostic(Arc::new(NotAuthorized { status, challenges }));
    }
}

/// Tell the local host what the server said beside the end of a followed task.
fn note_ended(io: &ProviderIo, task: Option<&Followed>) {
    if let Some(Followed { status: Some(status), message: Some(message), .. }) = task
        && matches!(&**status, "failed" | "cancelled")
    {
        let (status, message) = (status.clone(), message.clone());
        io.report_diagnostic(Arc::new(TaskSaid { status, message }));
    }
}

/// The ending for a message that has no answer.
fn unanswered(
    io: &ProviderIo,
    failure: &Failure,
    reached: Reached,
    most: usize,
) -> InvocationError {
    match failure {
        Failure::NotSent if matches!(reached, Reached::NotYet | Reached::First) => refused("host"),
        // A 401 after the call was accepted. Whoever read `AUTHORIZATION_REQUIRED` would call
        // again, and the tool would run twice.
        Failure::Unauthorized { status, challenges }
            if reached == Reached::Later && wants_authorization(*status, challenges) =>
        {
            note_refusal(io, failure);
            InvocationError::execution_failed()
        }
        // The host gave no new authorization, or was asked often enough.
        Failure::Unauthorized { status, challenges }
            if wants_authorization(*status, challenges) =>
        {
            let mut data = vec![("status", status.to_string())];
            let names =
                [("resourceMetadata", "resource_metadata"), ("scope", "scope"), ("error", "error")];
            for (member, parameter) in names {
                if let Some(value) = challenges.iter().find_map(|c| c.bearer(parameter)) {
                    data.push((member, json::quote(value)));
                }
            }
            data.push(("requestSent", (reached != Reached::NotYet).to_string()));
            match json::value(json::object(data)) {
                Some(data) => reported(io, AUTHORIZATION_REQUIRED, data, most),
                None => bare(AUTHORIZATION_REQUIRED),
            }
        }
        _ => {
            note_redirect(io, failure);
            InvocationError::execution_failed()
        }
    }
}

/// The list of a `-32042` error, when every elicitation in it is usable.
fn url_elicitations(error: &JsonObject) -> Option<JsonValue> {
    let list = error.value().at("/data/elicitations")?;
    let is_text = |item: JsonRef<'_>, name| {
        item.get(name).is_some_and(|value| value.kind() == JsonKind::String)
    };
    let mut items = list.elements().filter(|items| items.len() != 0)?;
    items
        .all(|item| {
            item.get("mode").and_then(|mode| mode.as_str()).as_deref() == Some("url")
                && ["elicitationId", "url", "message"].iter().all(|name| is_text(item, *name))
        })
        .then(|| list.to_owned())
}

/// What the server needs and did not get, under the name that upstream gives it.
fn unmet(io: &ProviderIo, name: &str, value: Option<&JsonValue>, most: usize) -> InvocationError {
    let data =
        value.and_then(|value| json::value(json::object([(name, value.text().into_owned())])));
    match data {
        Some(data) => reported(io, NEEDS_CLIENT_SUPPORT, data, most),
        None => bare(NEEDS_CLIENT_SUPPORT),
    }
}

/// What the server's error says.
fn said(code: Option<i64>, error: &JsonObject) -> ProtocolError {
    ProtocolError {
        code,
        message: error
            .member("message")
            .ok()
            .flatten()
            .and_then(|message| message.view().as_str().map(|text| text.into_owned())),
        data: error.value().get("data").map(|data| data.to_owned()),
    }
}

/// Tell the local host what the server's error says.
fn note(io: &ProviderIo, code: Option<i64>, error: &JsonObject) {
    io.report_diagnostic(Arc::new(said(code, error)));
}

/// `whole` says that the error is the whole answer to the first request of the call. `most` is as
/// in [`reported`].
fn protocol_error(
    io: &ProviderIo,
    revision: Revision,
    whole: bool,
    include: bool,
    code: Option<i64>,
    error: &JsonObject,
    most: usize,
) -> InvocationError {
    note(io, code, error);
    // Some condition failed, so the call is not sent again. The caller still gets the list.
    if (revision, code) == (Revision::Legacy2025, Some(-32042))
        && let Some(list) = url_elicitations(error)
    {
        return unmet(io, "elicitations", Some(&list), most);
    }
    match (revision, code) {
        // 2026-07-28 defines both as rejections of the request for its fields or its version. That
        // the tool did not run is an inference, and upstream does not say it. It fails when the
        // server had begun: with an earlier request, a message before the error, or an open stream.
        // After a redirect nothing is promised.
        (Revision::Modern2026, Some(-32020)) if whole => refused("header-mismatch"),
        (Revision::Modern2026, Some(-32022)) if whole => refused("revision"),
        (Revision::Modern2026, Some(-32021)) => {
            let required = error.value().at("/data/requiredCapabilities");
            let required = required.map(|required| required.to_owned());
            unmet(io, "requiredCapabilities", required.as_ref(), most)
        }
        // Under 2025-11-25 a server may use these numbers for failures of its own.
        _ if include => reported(io, PROTOCOL_ERROR, error.value().clone(), most),
        _ => InvocationError::execution_failed(),
    }
}

fn number(value: Option<JsonRef<'_>>) -> Option<u64> {
    value?.as_number()?.to_u64()
}

/// What tells the messages of this invocation from those of others. It relies on names in the
/// messages, and not on having the connection alone.
#[derive(Clone, Debug)]
struct Own {
    revision: Revision,
    method: Method,
    /// The latest request of the call. A followed task keeps it, and its progress names it.
    id: u64,
    /// Whether that request waits for its answer, or its task for the end.
    open: bool,
    /// Whether the request holds a log level. A log message names no request, so this one rule does
    /// need a connection without another such request.
    logs: bool,
    /// Whether the server said what it agreed to send for this listen.
    accepted: bool,
    /// Whether the invocation follows a task, and that task once its handle arrived.
    follows: bool,
    task: Option<String>,
    /// Only a listing already required by this invocation can supply a schema.
    output_schema: Option<(Asker, OutputSchema)>,
}
impl Own {
    fn listens_for(&self, params: Option<JsonRef<'_>>) -> bool {
        let listen = params
            .and_then(|params| params.get("_meta")?.get("io.modelcontextprotocol/subscriptionId"));
        self.method == Method::Listen && number(listen) == Some(self.id)
    }

    fn owns(&self, notification: &str, params: Option<JsonRef<'_>>) -> bool {
        match (notification, self.revision) {
            (PROGRESS, _) => {
                let token = params.and_then(|params| params.get("progressToken"));
                self.open && number(token) == Some(self.id)
            }
            (TASK_STATE, Revision::Legacy2025) if self.follows => {
                let named = params.and_then(|params| params.get("taskId")?.as_str());
                named.is_some() && named.as_deref() == self.task.as_deref()
            }
            // The session has no names for its notices.
            (_, Revision::Legacy2025) => true,
            ("notifications/message", Revision::Modern2026) => self.logs,
            (_, Revision::Modern2026) => self.accepted && self.listens_for(params),
        }
    }

    /// What the server agreed to send, when this is the acknowledgement of this listen. The inner
    /// `None` means that it cannot be read.
    fn acknowledged(&self, message: &JsonObject) -> Option<Option<JsonValue>> {
        let method = message.value().get("method").and_then(|method| method.as_str());
        let params = message.value().get("params");
        (method.as_deref() == Some(ACKNOWLEDGED) && self.listens_for(params)).then(|| {
            let filter = params.and_then(|params| params.get("notifications"));
            filter.filter(|filter| is_object(*filter)).map(|filter| filter.to_owned())
        })
    }
}

impl<C: Connector> McpTools<C> {
    /// Hand a notification over. When that fails, the invocation ends for a reason of its own, and
    /// no question of the server is answered any more.
    async fn deliver(
        &self,
        io: &mut ProviderIo,
        session: &mut Session<'_>,
        asked: &Request,
        own: &Own,
        message: &JsonObject,
    ) -> Result<(), InvocationError> {
        let given = self.emit(io, asked, own, message).await;
        if given.is_err() {
            session.take_back();
        }
        given
    }

    /// Hand over a notification that `emit` names and that belongs to this invocation. Any other is
    /// evidence only.
    async fn emit(
        &self,
        io: &mut ProviderIo,
        asked: &Request,
        own: &Own,
        message: &JsonObject,
    ) -> Result<(), InvocationError> {
        let method = message.value().get("method").and_then(|method| method.as_str());
        let params = message.value().get("params");
        // The named wrong behavior.
        if self.deviation == Deviation::ProgressIsOutput
            && method.as_deref() == Some(PROGRESS)
            && let Some(params) = params
        {
            return io.send(params.to_owned()).await;
        }
        let named = asked.emit.iter().find(|emit| method.as_deref() == Some(&*emit.notification));
        let Some(emit) = named else {
            return Ok(());
        };
        if !own.owns(&emit.notification, params) {
            if !own.accepted && own.listens_for(params) {
                io.report_diagnostic(Arc::new(ChangeDropped));
            }
            return Ok(());
        }
        match read_notification(message, &emit.from) {
            Emitted::Value(value) => io.send(value).await,
            Emitted::Mismatch(data) => {
                Err(reported(io, RESULT_MISMATCH, data, self.max_error_bytes))
            }
            Emitted::Unreadable => Err(InvocationError::execution_failed()),
        }
    }

    /// The server reported success. The invocation is over, or it stays open until the caller
    /// cancels or the session is lost.
    async fn succeed(
        &self,
        io: &mut ProviderIo,
        session: &mut Session<'_>,
        asked: &Request,
        own: Own,
        value: Option<JsonValue>,
    ) -> Result<(), InvocationError> {
        if let Some(value) = value {
            io.send(value).await?;
        }
        if asked.emit.is_empty() || !own.method.opens() {
            return Ok(());
        }
        // The request was answered, so there is no second answer to it.
        let own = Own { open: false, ..own };
        loop {
            match session.next(own.id).await {
                Step::Notification(message) => {
                    self.deliver(io, session, asked, &own, &message).await?;
                }
                // No notice comes any more.
                Step::Answer(Answer::Failed(_)) | Step::Idle | Step::NoRoom => {
                    return Err(InvocationError::execution_failed());
                }
                Step::Answer(_) | Step::Finished(_) | Step::Authorized(_) => {}
            }
        }
    }

    /// The server ended a listen on purpose and without a result.
    fn finished(
        &self,
        io: &ProviderIo,
        asked: &Request,
        own: &Own,
        message: &JsonObject,
    ) -> Result<(), InvocationError> {
        let reason = message.value().at("/params/reason").and_then(|reason| reason.as_str());
        if let Some(reason) = reason {
            io.report_diagnostic(Arc::new(ListenEnded { reason: reason.into_owned() }));
        }
        if !own.accepted {
            return Err(InvocationError::execution_failed());
        }
        if asked.output == Read::Choice(Output::None) {
            return Ok(());
        }
        // There is no result that could hold the value.
        Err(match notification_as_evidence(message) {
            Some(data) => reported(io, RESULT_MISMATCH, data, self.max_error_bytes),
            None => InvocationError::execution_failed(),
        })
    }

    /// Whether the message that failed so may be sent again, because the host gave new
    /// authorization. What arrives meanwhile is handed over. Progress of any sending of the call
    /// ends the wait, because nothing would be sent whatever the host says.
    #[allow(clippy::too_many_arguments)]
    async fn may_repeat(
        &self,
        io: &mut ProviderIo,
        session: &mut Session<'_>,
        asked: &Request,
        own: &Own,
        failure: &Failure,
        stage: Stage,
        attempt: usize,
    ) -> Result<Next, InvocationError> {
        if !session.demand(failure, stage, attempt) {
            return Ok(Next::Over);
        }
        let given = loop {
            match session.next(own.id).await {
                Step::Authorized(given) => break given,
                Step::Notification(message) => {
                    self.deliver(io, session, asked, own, &message).await?;
                    if stage.repeats_call() && session.begun() {
                        return Ok(Next::Begun);
                    }
                }
                // The work is taken back first. Without a task the refusal stands.
                Step::NoRoom if own.task.is_some() => {
                    return Err(InvocationError::execution_failed());
                }
                // Nothing can be sent any more, whatever the host says.
                _ if session.is_gone() => return Ok(Next::Over),
                Step::Answer(_) | Step::Finished(_) | Step::Idle | Step::NoRoom => {}
            }
        };
        Ok(if given { Next::Again } else { Next::Over })
    }

    /// Send a request that serves the call, and hand over what comes before its answer.
    /// One that is open for too long counts as lost, and one that the server refuses for want of
    /// authorization is sent again when the host gives it. `stage` is what the host is told then.
    #[allow(clippy::too_many_arguments)]
    async fn question(
        &self,
        io: &mut ProviderIo,
        session: &mut Session<'_>,
        asked: &Request,
        own: &Own,
        server: &Server,
        method: Method,
        params: &str,
        stage: Stage,
    ) -> Result<Answer, InvocationError> {
        loop {
            let answer = self.question_once(io, session, asked, own, server, method, params);
            let answer = answer.await?;
            let attempt = session.count(&answer);
            if let Answer::Failed(failure) = &answer
                && self.may_repeat(io, session, asked, own, failure, stage, attempt).await?
                    == Next::Again
            {
                continue;
            }
            return Ok(answer);
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn question_once(
        &self,
        io: &mut ProviderIo,
        session: &mut Session<'_>,
        asked: &Request,
        own: &Own,
        server: &Server,
        method: Method,
        params: &str,
    ) -> Result<Answer, InvocationError> {
        let mut limit = or_never(self.connector.limit(server, method.as_str()));
        let id = session.reserve();
        let fields = match own.revision {
            Revision::Modern2026 => wire::modern_fields(method.as_str(), None),
            Revision::Legacy2025 => Vec::new(),
        };
        let sent = session.send(id, own.revision, method.as_str(), params, fields).await;
        if let Err(failure) = sent {
            return Ok(Answer::Failed(failure));
        }
        loop {
            match session.next_until(id, &mut limit).await {
                Some(Step::Answer(answer)) => return Ok(answer),
                Some(Step::Notification(message)) => {
                    self.deliver(io, session, asked, own, &message).await?;
                }
                Some(Step::Finished(_) | Step::Authorized(_) | Step::Idle) => {}
                Some(Step::NoRoom) => return Err(InvocationError::execution_failed()),
                None => {
                    session.abandon(id).await;
                    return Ok(Answer::Failed(Failure::Lost));
                }
            }
        }
    }

    /// What the server's listing says about this tool. It is read no further than to the tool. An
    /// error ends the invocation. `stage` is as in [`Self::question`].
    #[allow(clippy::too_many_arguments)]
    async fn look_up(
        &self,
        io: &mut ProviderIo,
        session: &mut Session<'_>,
        asked: &Request,
        own: &mut Own,
        server: &Server,
        tool: &str,
        stage: Stage,
    ) -> Result<Listed, InvocationError> {
        let mut cursor = Cursor::default();
        let mut bytes: usize = 0;
        for _ in 0..MAX_PAGES {
            let params = wire::list_params(
                own.revision,
                &session.offers(own.revision),
                session.introduction(),
                cursor.current(),
            );
            let method = Method::ListTools;
            let page = self.question(io, session, asked, own, server, method, &params, stage);
            let page = match page.await? {
                Answer::Result(page) => page,
                Answer::Error { code, error, .. } => {
                    note(io, code, &error);
                    return Ok(Listed::Unreadable);
                }
                Answer::Failed(failure) => return Ok(Listed::Failed(failure)),
            };
            let Some(mut tools) = page.get("tools").and_then(|tools| tools.elements()) else {
                return Ok(Listed::Unreadable);
            };
            let listed = tools.find(|listed| {
                listed.get("name").and_then(|name| name.as_str()).as_deref() == Some(tool)
            });
            if let Some(listed) = listed {
                let listed = listed.to_owned();
                own.output_schema = Some((session.asker(), OutputSchema::from_tool(&listed)));
                return Ok(Listed::Tool(listed));
            }
            bytes = bytes.saturating_add(page.text().len());
            match cursor.advance(&page) {
                Ok(true) if bytes <= self.max_listing_bytes => {}
                Ok(true) => break,
                Ok(false) => return Ok(Listed::Nowhere),
                Err(_) => return Ok(Listed::Unreadable),
            }
        }
        Ok(Listed::Beyond)
    }

    /// The fields that the tool asks for now, after the server rejected the call with those that
    /// were `sent` (`basic/transports/streamable-http`, *Client Behavior*). `None` when that is not
    /// known, or when the same ones would go out again. The host hears why there was no listing.
    #[allow(clippy::too_many_arguments)]
    async fn corrected(
        &self,
        io: &mut ProviderIo,
        session: &mut Session<'_>,
        asked: &Request,
        own: &mut Own,
        server: &Server,
        params: &JsonValue,
        sent: &[(String, String)],
    ) -> Result<Option<Vec<(String, String)>>, InvocationError> {
        let Some(tool) = params.get("name").and_then(|name| name.as_str()) else {
            return Ok(None);
        };
        // With new authorization the call may go out again, and the host is asked about that.
        let found = self.look_up(io, session, asked, own, server, &tool, Stage::Call).await?;
        let listed = match found {
            Listed::Tool(listed) => listed,
            Listed::Failed(failure) => {
                note_redirect(io, &failure);
                if matches!(failure, Failure::Lost) {
                    let method = Method::ListTools.as_str();
                    io.report_diagnostic(Arc::new(NotAnswered { method }));
                }
                return Ok(None);
            }
            // An error of the server was reported where it was read.
            Listed::Nowhere | Listed::Unreadable | Listed::Beyond => return Ok(None),
        };
        let marks = listed.get("inputSchema").and_then(|schema| marks(schema).ok());
        let arguments = params.get("arguments").map(|arguments| arguments.to_owned());
        let fields =
            marks.and_then(|marks| wire::parameter_fields(&marks, arguments.as_ref()).ok());
        let compared = |fields: &[(String, String)]| -> BTreeSet<(String, String)> {
            fields.iter().map(|(name, value)| (name.to_ascii_lowercase(), value.clone())).collect()
        };
        Ok(fields.filter(|fields| compared(fields) != compared(sent)))
    }

    /// Whether a call may be sent as a 2025-11-25 task: by the server's word for calls as a whole,
    /// and by its listing for this tool. An error when nobody can know that, and for a handle that
    /// cannot come.
    #[allow(clippy::too_many_arguments)]
    async fn allows_task(
        &self,
        io: &mut ProviderIo,
        session: &mut Session<'_>,
        asked: &Request,
        own: &mut Own,
        server: &Server,
        agreed: &Agreement,
        tool: Option<JsonRef<'_>>,
    ) -> Result<bool, InvocationError> {
        let forbidden = || refused("capability");
        let without = || if asked.follows() { Ok(false) } else { Err(forbidden()) };
        if asked.method != Method::CallTool || !agreed.task_calls() {
            return without();
        }
        let tool = tool.and_then(|tool| tool.as_str()).ok_or_else(forbidden)?;
        match self.look_up(io, session, asked, own, server, &tool, Stage::Before).await? {
            Listed::Tool(listed) => {
                let support = listed.at("/execution/taskSupport").and_then(|word| word.as_str());
                match support.as_deref() {
                    Some("optional" | "required") => Ok(true),
                    _ => without(),
                }
            }
            Listed::Nowhere => without(),
            Listed::Unreadable => Err(forbidden()),
            Listed::Failed(failure) => {
                Err(unanswered(io, &failure, Reached::NotYet, self.max_error_bytes))
            }
            Listed::Beyond => Err(refused("implementation")),
        }
    }

    /// Wait before the next question about a task, and hand over what arrives meanwhile. What
    /// somebody answers leaves at once, also when nothing can arrive.
    async fn pause(
        &self,
        io: &mut ProviderIo,
        session: &mut Session<'_>,
        asked: &Request,
        own: &Own,
        mut wait: Work<'_, ()>,
    ) -> Result<(), InvocationError> {
        loop {
            match session.next_until(own.id, &mut wait).await {
                None => return Ok(()),
                Some(Step::Notification(message)) => {
                    self.deliver(io, session, asked, own, &message).await?;
                }
                Some(Step::NoRoom) => return Err(InvocationError::execution_failed()),
                Some(_) if session.is_behind() => return Ok(()),
                Some(_) => {}
            }
        }
    }

    /// Put these questions to whoever answers, all at once, and go on reading meanwhile. `usable`
    /// makes of each answer what the caller of this function needs. `None` as soon as one gives
    /// nothing, or once nothing can be sent any more. The other questions lapse then.
    async fn consult<T: 'static>(
        &self,
        io: &mut ProviderIo,
        session: &mut Session<'_>,
        asked: &Request,
        own: &Own,
        entries: Vec<Entry>,
        usable: fn(ask::Need, Option<JsonObject>) -> Option<T>,
    ) -> Result<Option<Vec<T>>, InvocationError> {
        if session.is_gone() {
            return Ok(None);
        }
        let works: Option<Vec<Work<'_, Option<T>>>> = entries
            .into_iter()
            .map(|Entry { need, params, .. }| {
                let answer = session.ask_client(need, params)?;
                Some(Box::pin(async move { usable(need, answer.await) }) as Work<'_, Option<T>>)
            })
            .collect();
        let Some(works) = works else {
            return Ok(None);
        };
        let found = Cell::new(None);
        let mut wait: Work<'_, ()> = Box::pin(async { found.set(ask::every(works).await) });
        while !session.is_gone() {
            match session.next_until(own.id, &mut wait).await {
                None => break,
                Some(Step::Notification(message)) => {
                    self.deliver(io, session, asked, own, &message).await?;
                }
                Some(_) => {}
            }
        }
        drop(wait);
        Ok(found.into_inner())
    }

    /// Whether the call may be sent once more after a `-32042`: everybody was asked anew and
    /// agreed, and the server called each elicitation complete for the first time, or the person
    /// says to go on without that.
    async fn may_call_again(
        &self,
        io: &mut ProviderIo,
        session: &mut Session<'_>,
        asked: &Request,
        own: &Own,
        list: &JsonValue,
    ) -> Result<bool, InvocationError> {
        let Some(entries) =
            ask::read_elicitations(list, &session.offers(own.revision), session.room())
        else {
            return Ok(false);
        };
        let ids: Vec<String> = entries.iter().map(|entry| entry.key.clone()).collect();
        session.begin_round();
        let agreed = |_: ask::Need, answer: Option<JsonObject>| {
            ask::is_accepted(answer.as_ref()).then_some(())
        };
        if self.consult(io, session, asked, own, entries, agreed).await?.is_none() {
            return Ok(false);
        }
        let word = Cell::new(false);
        let going = session.go_on();
        let mut waiting: Work<'_, ()> = Box::pin(async { word.set(going.await) });
        while !ids.iter().all(|id| session.is_complete(id)) {
            match session.next_until(own.id, &mut waiting).await {
                Some(Step::Notification(message)) => {
                    self.deliver(io, session, asked, own, &message).await?;
                }
                Some(_) if session.is_gone() => return Ok(false),
                Some(_) => {}
                None => return Ok(word.get()),
            }
        }
        Ok(true)
    }

    /// Follow a task to its end and return what answers the call: a result or an error, and never
    /// [`Answer::Failed`]. `task` is as the handle told it, and `early` are the notices that came
    /// before the handle. The call is not sent again, whatever happens to a question. `None` when
    /// this client gives up, and leaves the task alone, because only the caller can take the work
    /// back. An error when the invocation has to end while the task goes on.
    #[allow(clippy::too_many_arguments)]
    async fn follow(
        &self,
        io: &mut ProviderIo,
        session: &mut Session<'_>,
        asked: &Request,
        own: &Own,
        server: &Server,
        task: JsonValue,
        early: VecDeque<JsonObject>,
    ) -> Result<Option<Answer>, InvocationError> {
        for message in early {
            self.deliver(io, session, asked, own, &message).await?;
        }
        let params = wire::task_params(own.task.as_deref().unwrap_or_default());
        let mut interval = wire::poll_interval(task.view());
        let Some(mut at) = stand(&task) else {
            return Ok(None);
        };
        // Whether the next question is for the state. Otherwise it is for the result. That is asked
        // early when the server needs input, because its answer brings the questions.
        let mut state_next = at == Stand::Working;
        // An error from `tasks/result` that may be about the task and not about the call. The state
        // decides, and is asked for at once.
        let mut doubtful = None;
        let mut pausing = true;
        // Questions lost since the task was last seen alive, and errors in place of a result since
        // it was last seen at work.
        let (mut lost, mut denied) = (0, 0);
        // A link that fell behind brings no answer to a further question.
        while lost < MAX_LOST && denied < MAX_LOST && !session.is_behind() {
            if state_next && pausing {
                let wait = self.connector.wait(server, interval);
                self.pause(io, session, asked, own, wait).await?;
            }
            pausing = true;
            let method = if state_next { Method::GetTask } else { Method::TaskResult };
            match self
                .question(io, session, asked, own, server, method, &params, Stage::Taken)
                .await?
            {
                Answer::Result(task) if state_next => {
                    session.task_is(&task);
                    interval = wire::poll_interval(task.view());
                    let Some(now) = stand(&task) else { break };
                    at = now;
                    if matches!(at, Stand::Working | Stand::NeedsInput) {
                        lost = 0;
                    }
                    state_next = at == Stand::Working;
                    match (at, doubtful.take()) {
                        (Stand::Failed, Some(error)) => return Ok(Some(error)),
                        (Stand::Cancelled, Some(_)) => break,
                        (Stand::Working, _) => denied = 0,
                        // The task goes on, so only the question failed.
                        (Stand::NeedsInput, Some(_)) => {
                            denied += 1;
                            state_next = true;
                        }
                        _ => {}
                    }
                }
                Answer::Error { code, error, .. }
                    if state_next || matches!(at, Stand::Completed | Stand::Cancelled) =>
                {
                    note(io, code, &error);
                    if code == Some(-32602) && session.renewed() {
                        io.report_diagnostic(Arc::new(TaskNotice::OutOfReach));
                    }
                    // The task or its result is gone. For a cancelled task no error is an outcome.
                    if code == Some(-32602) || (!state_next && at == Stand::Cancelled) {
                        break;
                    }
                    lost += 1;
                    state_next = true;
                }
                error @ Answer::Error { .. } => {
                    doubtful = Some(error);
                    state_next = true;
                    pausing = false;
                }
                Answer::Failed(failure @ Failure::Unauthorized { .. }) => {
                    note_refusal(io, &failure);
                    return Ok(None);
                }
                Answer::Failed(failure) => {
                    note_redirect(io, &failure);
                    lost += 1;
                    state_next = true;
                }
                result => return Ok(Some(result)),
            }
        }
        if at == Stand::Completed {
            io.report_diagnostic(Arc::new(TaskNotice::ResultLost));
        }
        Ok(None)
    }

    /// The ending for a task that this client leaves alone, which also tells the host. `otherwise`
    /// is the ending when the server had called the task cancelled.
    fn task_left(
        &self,
        io: &ProviderIo,
        session: &mut Session<'_>,
        otherwise: InvocationError,
    ) -> InvocationError {
        let Some(task) = session.give_task_up().filter(|task| !task.is_cancelled()) else {
            return otherwise;
        };
        let mut data = vec![("taskId", json::quote(&task.id))];
        data.extend(task.status.map(|status| ("status", json::quote(&status))));
        data.extend(task.message.map(|message| ("statusMessage", json::quote(&message))));
        // The id is worth more than the state, and the state more than the text.
        let mut is_whole = true;
        while !data.is_empty() {
            let said = json::value(json::object(data.iter().cloned()));
            let error = InvocationError::new(TASK_LEFT, said).expect("a nonempty code");
            if error.data().is_some() && fits(&error, self.max_error_bytes) {
                if !is_whole {
                    io.report_diagnostic(Arc::new(DataOmitted));
                }
                return error;
            }
            data.pop();
            is_whole = false;
        }
        io.report_diagnostic(Arc::new(DataOmitted));
        bare(TASK_LEFT)
    }

    /// The invocation has to end for this reason while its task goes on. Cancel the task, and keep
    /// the reason only when the server confirmed that.
    async fn take_back(
        &self,
        io: &ProviderIo,
        session: &mut Session<'_>,
        server: &Server,
        reason: InvocationError,
    ) -> InvocationError {
        // The caller waits for nothing else any more, so this always has an end.
        let limit = self.connector.limit(server, "tasks/cancel");
        let limit = limit.unwrap_or_else(|| self.connector.wait(server, Some(CANCEL_WAIT_MS)));
        if session.cancel_task(limit).await {
            session.leave_task();
            return reason;
        }
        io.report_diagnostic(Arc::new(reason.clone()));
        self.task_left(io, session, reason)
    }

    /// Open the connection, or take part in the shared session.
    async fn open(
        &self,
        server: &Server,
        shared: bool,
        supplied: Supplied,
    ) -> Result<Joined, InvocationError> {
        let joined = if shared {
            let joining = self.connector.join(server, supplied);
            joining.ok_or_else(|| refused("exchange"))?.await
        } else {
            let link = self.connector.connect(server, supplied).await;
            link.map(|link| {
                let (common, offers) = (Arc::new(Common::default()), Offers::default());
                Joined { link, common, offers }
            })
        };
        joined.map_err(|_| refused("host"))
    }

    /// Settle the revision. Nothing that is bound was sent before.
    async fn agree(
        &self,
        io: &ProviderIo,
        session: &mut Session<'_>,
        server: &Server,
        source: &SourceData,
    ) -> Result<Agreement, InvocationError> {
        let silence = || self.connector.silence(server);
        let limit = |method: &str| or_never(self.connector.limit(server, method));
        let order = match &source.votes {
            Some(votes) => votes.order(server),
            None => source.revisions.clone(),
        };
        let settled = settle(session, &order, silence, limit).await;
        if settled.is_err()
            && let Some((code, error)) = session.refusal()
        {
            note(io, code, &error);
        }
        let failure = match settled {
            Ok(agreed) if source.revisions.contains(&agreed.revision) => return Ok(agreed),
            // This binding cannot use what the shared session has.
            Ok(agreed) => {
                io.report_diagnostic(Arc::new(OtherRevision { revision: agreed.revision }));
                return Err(refused(match session.common().has_order(&order) {
                    // Every binding of this source comes to this revision.
                    true => "revision",
                    false => "exchange",
                }));
            }
            Err(failure) => failure,
        };
        Err(match failure {
            NoAgreement::Refused => refused("revision"),
            // Some other fault, which is not the caller's to look for in the revisions.
            NoAgreement::Unopened | NoAgreement::Elsewhere => refused("exchange"),
            NoAgreement::Silent(method) => {
                io.report_diagnostic(Arc::new(NotAnswered { method }));
                InvocationError::execution_failed()
            }
            NoAgreement::Unanswered(failure) => {
                unanswered(io, &failure, Reached::NotYet, self.max_error_bytes)
            }
        })
    }

    async fn run(
        &self,
        request: BindingRequest,
        io: ProviderIo,
        control: CancellationToken,
    ) -> Result<(), InvocationError> {
        let (source, bound) = read(&request)?;
        let context = request.context.as_ref();
        match (source.describes, bound) {
            (Side::Client, bound) => self.turn_to_client(source, bound, context, io).await,
            (Side::Server, Bound::Notice(told)) => {
                self.tell_server(source, told, context, io).await
            }
            (Side::Server, Bound::Request(asked)) => {
                self.call(source, asked, context, io, &control).await
            }
        }
    }

    /// What preflight can find out: whether [`Self::run`] would get as far as contacting anybody.
    fn may_run(&self, request: &BindingRequest) -> Result<(), InvocationError> {
        let (mut source, bound) = read(request)?;
        let context = request.context.as_ref();
        match (source.describes, bound) {
            (Side::Client, bound) => self.opened(&source, &bound, context).map(|_| ()),
            (Side::Server, Bound::Notice(told)) => {
                self.may_tell(&mut source, &told, context).map(|_| ())
            }
            (Side::Server, Bound::Request(asked)) => {
                prepare(&mut source, &asked, context, &self.connector, self.max_error_bytes)
                    .map(|_| ())
            }
        }
    }

    /// One request to a server.
    async fn call(
        &self,
        mut source: SourceData,
        asked: Request,
        context: Option<&Context>,
        mut io: ProviderIo,
        control: &CancellationToken,
    ) -> Result<(), InvocationError> {
        let (server, supplied) =
            prepare(&mut source, &asked, context, &self.connector, self.max_error_bytes)?;
        let value = receive(&mut io, asked.contributions()).await?;
        let params = asked.place(value.as_ref()).map_err(unplaced)?;
        // The new program cannot have given it, so nothing is started.
        if source.revisions == [Revision::Legacy2025]
            && starts_alone(&source, Some(&server))
            && holds_cursor(&asked, &params)
        {
            return Err(refused("exchange"));
        }
        let arguments = params.get("arguments").map(|arguments| arguments.to_owned());
        let fields = wire::parameter_fields(&asked.parameter_headers, arguments.as_ref())
            .map_err(|_| at_fault(asked.input.is_some()));
        // Over stdio the marks have no effect, so an unusable value matters only for a URL.
        let parameter_fields = match server {
            Server::Url(_) => Some(fields),
            Server::Command { .. } => None,
        };
        // Refuse before contacting a server that can only agree on 2026-07-28.
        if source.revisions == [Revision::Modern2026]
            && let Some(Err(error)) = &parameter_fields
        {
            return Err(error.clone());
        }

        let Joined { mut link, common, offers } =
            self.open(&server, source.shared, supplied).await?;
        let mut session = Session::new(&mut *link, common);
        session.refuse_task_result = self.deviation == Deviation::TaskResultIsRefused;
        session.declared_by_keeper(offers);
        if let Some(answerer) = self.connector.answerer(&server) {
            session.answered_by(answerer, answerer.offers(), &server, source.shared);
        }
        let subject = ["name", "uri"].iter().find_map(|member| params.get(member)?.as_str());
        let subject = subject.map(|subject| subject.into_owned());
        session.authorized_by(&self.connector, &server, subject);
        let ended = {
            let (io, session) = (&mut io, &mut session);
            self.converse(io, session, &source, &asked, &server, &params, parameter_fields, control)
                .await
        };
        if session.is_stopped() {
            io.report_diagnostic(Arc::new(NoRoom));
        }
        let rest = session.rest();
        drop(session);
        if let Some(rest) = rest {
            // The caller has its result, and the server may still fetch an answer.
            rest.hand_over(link);
        }
        ended
    }

    /// All of an invocation that happens in its open session.
    #[allow(clippy::too_many_arguments)]
    async fn converse(
        &self,
        io: &mut ProviderIo,
        session: &mut Session<'_>,
        source: &SourceData,
        asked: &Request,
        server: &Server,
        params: &JsonValue,
        parameter_fields: Option<Result<Vec<(String, String)>, InvocationError>>,
        control: &CancellationToken,
    ) -> Result<(), InvocationError> {
        let agreed = self.agree(io, session, server, source).await?;
        let revision = agreed.revision;
        // This implementation does not declare the extension for tasks. A server that has it does
        // without, or rejects the call (`basic/versioning`, *Extension Negotiation*).
        let mut goes_plainly = revision == Revision::Modern2026 && asked.follows();
        let method = asked.method;
        let needs = asked.needs(params.view());
        let missing = needs.iter().filter(|needed| !agreed.declares(needed)).count();
        // An author who reads the acknowledgement of a listen accepts a part of it.
        let reads_acknowledgement = asked.emit.iter().any(|emit| emit.notification == ACKNOWLEDGED);
        let in_part = reads_acknowledgement && missing < needs.len();
        let is_untold = asked.waits_for_elicitation() && !session.declares().url;
        if (missing != 0 && !in_part) || is_untold {
            return Err(refused("capability"));
        }
        // A cursor is good only in the session that gave it. The cursors of a server at an address
        // that gave no session id are taken for good anywhere.
        let cursor = params.get("cursor").and_then(|cursor| cursor.as_str());
        if revision == Revision::Legacy2025
            && (matches!(server, Server::Command { .. }) || session.ends())
            && holds_cursor(asked, params)
            && !cursor.is_some_and(|cursor| session.common().gave(&cursor))
            && self.deviation != Deviation::AnyCursorIsSent
        {
            io.report_diagnostic(Arc::new(CursorNotKnown));
            return Err(refused("exchange"));
        }
        let (fields, mut marked) = match (revision, parameter_fields) {
            (Revision::Modern2026, marked) => {
                let name = method.name_member().and_then(|member| params.get(member)?.as_str());
                let fields = wire::modern_fields(method.as_str(), name.as_deref());
                (fields, marked.transpose()?.unwrap_or_default())
            }
            (Revision::Legacy2025, _) => (Vec::new(), Vec::new()),
        };
        // Only a tool has marks, and only over HTTP do they become fields.
        let mut can_correct = revision == Revision::Modern2026
            && method == Method::CallTool
            && matches!(server, Server::Url(_));

        // Under 2026-07-28 a server has log messages only for a request that asks for them. Over
        // stdio they name no request. An invocation with a connection of its own is alone with such
        // a request. In a shared one this client does not see to that, and refuses.
        let logs = params.get("_meta").is_some_and(|meta| meta.get(LOG_LEVEL).is_some());
        if source.shared && revision == Revision::Modern2026 && logs {
            return Err(refused("implementation"));
        }
        let mut own = Own {
            revision,
            method,
            id: 0,
            open: false,
            logs,
            accepted: false,
            follows: asked.task.as_ref().is_some_and(|task| task.follow),
            task: None,
            output_schema: None,
        };
        if let Some(said) = agreed.initialized.as_ref().filter(|_| method == Method::Initialize) {
            // Settling the revision sent this request, and nothing sends it again. No request has
            // the id 0.
            return match read_answer(asked, said, revision, self.deviation) {
                Reading::Success(value) => self.succeed(io, session, asked, own, value).await,
                Reading::Mismatch(data) => {
                    Err(reported(io, RESULT_MISMATCH, data, self.max_error_bytes))
                }
                _ => Err(InvocationError::execution_failed()),
            };
        }
        let filter = params.get("notifications").map(|filter| filter.to_owned());
        let address = params.get("uri").map(|address| address.to_owned());
        if asked.task.is_some() && !goes_plainly {
            let tool = params.get("name");
            goes_plainly =
                !self.allows_task(io, session, asked, &mut own, server, &agreed, tool).await?;
        }
        if let (Method::Subscribe, Some(address)) = (method, &address) {
            session.subscribing(address, source.shared);
        }

        // No task can come of this call, so it goes out as an ordinary one. The host hears that
        // before it is asked for the limit of the call.
        let plain;
        let asked = match goes_plainly {
            true => {
                io.report_diagnostic(Arc::new(TaskNotice::NotOffered));
                plain = Request { task: None, ..asked.clone() };
                &plain
            }
            false => asked,
        };
        let mut next = wire::Round::default();
        // For the whole call and not for one sending: a caller who reads that nothing happened may
        // call again, or by another binding.
        let mut reached = Reached::First;
        // How often the same message was refused for want of authorization.
        let mut attempt = 0;
        for round in 0..MAX_ROUNDS {
            let last = round + 1 == MAX_ROUNDS;
            // The id of a request is unique among those open, so it serves as the token too.
            let reports = asked.emit.iter().any(|emit| emit.notification == PROGRESS);
            let id = session.reserve();
            let token = reports.then_some(id);
            if let Some(token) = token {
                session.expect_progress(token);
            }
            // The handle identifies which task notices are ours. A later selected
            // notification must wait behind them, including progress for this request.
            let mut early = VecDeque::new();
            let task = asked.task.as_ref();
            if task.is_some() {
                session.expect_task(id, agreed.declares("/tasks/cancel"));
            }
            let offers = session.offers(revision);
            let message = wire::request_params(
                revision,
                &offers,
                session.introduction(),
                params,
                &next,
                token,
                task.map(|task| wire::Task { ttl: task.ttl.as_ref() }),
            );
            // Asked before every sending, because another one may have come in the meantime.
            if let (Method::Unsubscribe, Some(address)) = (method, &address)
                && !session.may_unsubscribe(address)
            {
                // The server counts no subscriptions, so the other one would lose its own. A refusal
                // promises that nothing happened, which nobody knows of an earlier sending.
                return Err(match reached {
                    Reached::NotYet | Reached::First => refused("exchange"),
                    Reached::Asked | Reached::Later => InvocationError::execution_failed(),
                });
            }
            session.answers(next.asker.clone());
            let all = [&fields[..], &marked].concat();
            let sent = session.send(id, revision, method.as_str(), &message, all).await;
            own = Own { id, open: true, ..own };
            let mut limit = or_never(self.connector.limit(server, method.as_str()));
            let answer = loop {
                if let Err(failure) = &sent {
                    break Answer::Failed(failure.clone());
                }
                let message = match session.next_until(id, &mut limit).await {
                    Some(Step::Answer(answer)) => break answer,
                    Some(Step::Authorized(_) | Step::Idle) => continue,
                    Some(Step::Finished(message)) => {
                        return self.finished(io, asked, &own, &message);
                    }
                    Some(Step::Notification(message)) => message,
                    // Dropping the link cancels the request.
                    Some(Step::NoRoom) | None => {
                        // No handle will arrive. Progress with our token is
                        // still attributable even when earlier states aren't.
                        if task.is_some()
                            && (matches!(server, Server::Url(_)) || session.is_behind())
                        {
                            io.report_diagnostic(Arc::new(TaskNotice::MayExist));
                        }
                        session.take_back();
                        for message in early {
                            // The deadline has already passed. Preserve the ready
                            // prefix only. Dropping a pending SDK send withdraws it.
                            use std::task::Poll;
                            let mut send = std::pin::pin!(self.emit(io, asked, &own, &message));
                            match std::future::poll_fn(|cx| Poll::Ready(send.as_mut().poll(cx)))
                                .await
                            {
                                Poll::Ready(result) => result?,
                                Poll::Pending => break,
                            }
                        }
                        return Err(InvocationError::execution_failed());
                    }
                };
                match own.acknowledged(&message) {
                    None => {}
                    Some(None) => return Err(InvocationError::execution_failed()),
                    Some(Some(agreed_to)) => {
                        own.accepted = true;
                        let asked_for = filter.as_ref().map(|filter| filter.view());
                        if !reads_acknowledgement
                            && !asked_for.is_some_and(|all| grants(agreed_to.view(), all))
                        {
                            // The listen is still open, so dropping the link cancels it.
                            let most = self.max_error_bytes;
                            return Err(reported(io, PARTLY_ACCEPTED, agreed_to, most));
                        }
                    }
                }
                let method = message.value().get("method").and_then(|name| name.as_str());
                if own.follows
                    && task.is_some()
                    && let Some(method) = method.as_deref()
                    && (method == TASK_STATE || !early.is_empty())
                    && asked.emit.iter().any(|entry| entry.notification == method)
                    && (method == TASK_STATE || own.owns(method, message.value().get("params")))
                {
                    if early.len() == MAX_EARLY {
                        io.report_diagnostic(Arc::new(TaskNotice::StateDropped));
                        session.take_back();
                        return Err(InvocationError::execution_failed());
                    }
                    early.push_back(message);
                    continue;
                }
                self.deliver(io, session, asked, &own, &message).await?;
            };
            // Before the caller can have it.
            if let Answer::Result(page) = &answer
                && method.has_pages()
                && revision == Revision::Legacy2025
                && let Some(next) = page.get("nextCursor").and_then(|next| next.as_str())
            {
                session.common().gives(&next);
            }
            // What was never sent met no redirect.
            let strayed = sent.is_ok() && session.redirected();
            // Whoever asked now, whatever is read meanwhile.
            let asker = session.asker();
            let handle = match &answer {
                Answer::Result(result) if task.is_some() => wire::task_id(result.view())
                    .and_then(|id| Some((id, result.get("task")?.to_owned()))),
                _ => None,
            };
            let direct = handle.is_none();
            let answer = match (task, handle, answer) {
                (Some(Task { follow: false, .. }), Some((id, state)), Answer::Result(result)) => {
                    // Until the output was accepted, a caller who leaves takes the work back.
                    session.follow_task(&id, &state, agreed.declares("/tasks/cancel"));
                    return match read_handle(asked, &result, self.deviation) {
                        Reading::Success(value) => {
                            let server = server.clone();
                            io.report_diagnostic(Arc::new(HandedOver { task: id, server }));
                            let done = self.succeed(io, session, asked, own, value).await;
                            if done.is_ok() {
                                session.hand_task_over();
                            }
                            done
                        }
                        // The data holds the whole result, but no operation has the handle.
                        Reading::Mismatch(data) => {
                            let error = reported(io, RESULT_MISMATCH, data, self.max_error_bytes);
                            if error.data().is_none() {
                                // Nothing else would tell the caller of the task.
                                return Err(self.task_left(io, session, error));
                            }
                            session.give_task_up();
                            Err(error)
                        }
                        _ => {
                            let failed = InvocationError::execution_failed();
                            Err(self.task_left(io, session, failed))
                        }
                    };
                }
                (_, Some((id, state)), _) => {
                    session.follow_task(&id, &state, agreed.declares("/tasks/cancel"));
                    let own = Own { task: Some(id), ..own.clone() };
                    match self.follow(io, session, asked, &own, server, state, early).await {
                        Ok(Some(ended)) => {
                            note_ended(io, session.followed());
                            session.leave_task();
                            ended
                        }
                        Ok(None) => {
                            let failed = InvocationError::execution_failed();
                            return Err(self.task_left(io, session, failed));
                        }
                        Err(reason) => {
                            return Err(self.take_back(io, session, server, reason).await);
                        }
                    }
                }
                // The answer is the tool's own, or there is none.
                (Some(_), None, answer) => {
                    // A direct answer identifies no task. Discard its unrelated
                    // states while still delivering selected progress in wire order.
                    for message in early {
                        self.deliver(io, session, asked, &own, &message).await?;
                    }
                    // What a program did that this client started, and that ended, is over.
                    let goes_on = matches!(server, Server::Url(_)) || session.is_behind();
                    if goes_on && matches!(answer, Answer::Failed(Failure::Lost)) {
                        io.report_diagnostic(Arc::new(TaskNotice::MayExist));
                    }
                    session.leave_task();
                    answer
                }
                (None, None, answer) => answer,
            };
            let must_link = match &answer {
                Answer::Error { code: Some(-32042), error, .. }
                    if direct && !last && revision == Revision::Legacy2025 =>
                {
                    url_elicitations(error)
                }
                _ => None,
            };
            if let Some(list) = must_link {
                own.open = false;
                if self.may_call_again(io, session, asked, &own, &list).await? {
                    attempt = 0;
                    if session.begun() || strayed {
                        reached = Reached::Later;
                    } else if reached == Reached::First
                        && self.deviation != Deviation::ElicitationProvesNothingRan
                    {
                        reached = Reached::Asked;
                    }
                    continue;
                }
            }
            let result = match answer {
                // A listen is nothing until the server says what it agreed to.
                Answer::Result(_) if method == Method::Listen && !own.accepted => {
                    return Err(InvocationError::execution_failed());
                }
                Answer::Result(result) => result,
                Answer::Error { code, error, status } => {
                    let alone = match server {
                        Server::Url(_) => status == Some(400),
                        Server::Command { .. } => true,
                    };
                    let whole = reached == Reached::First
                        && alone
                        && !session.heard()
                        && !session.begun()
                        && !session.redirected();
                    if can_correct && whole && !last && code == Some(-32020) {
                        can_correct = false;
                        own.open = false;
                        // Before the host can be asked for authorization of the listing.
                        note(io, code, &error);
                        let corrected =
                            self.corrected(io, session, asked, &mut own, server, params, &marked);
                        let corrected = corrected.await?;
                        if session.begun() {
                            // The tool runs after all.
                            return Err(InvocationError::execution_failed());
                        }
                        let Some(corrected) = corrected else {
                            return Err(refused("header-mismatch"));
                        };
                        let rejection = said(code, &error);
                        io.report_diagnostic(Arc::new(Corrected { rejection }));
                        (marked, attempt) = (corrected, 0);
                        continue;
                    }
                    return Err(protocol_error(
                        io,
                        revision,
                        whole,
                        asked.include_errors,
                        code,
                        &error,
                        self.max_error_bytes,
                    ));
                }
                // The reply is lost and the call is not sent again. A link that can resume a stream
                // does so before it reports the end.
                Answer::Failed(failure) => {
                    attempt += 1;
                    let stage = if next.is_first() { Stage::Call } else { Stage::Round };
                    // Nobody is asked for what would not be used.
                    let then = if session.begun() {
                        Next::Begun
                    } else if last {
                        Next::Over
                    } else {
                        self.may_repeat(io, session, asked, &own, &failure, stage, attempt).await?
                    };
                    if then == Next::Begun
                        || (then == Next::Again && (strayed || is_late(&failure)))
                    {
                        reached = Reached::Later;
                    }
                    if then == Next::Again {
                        continue;
                    }
                    return Err(unanswered(io, &failure, reached, self.max_error_bytes));
                }
            };
            // A schema failure alone is an unreadable success. Keep the reason
            // local, without copying unselected tool data into a new error payload.
            let mut problem = None;
            let check = |object: &JsonObject| {
                // A private tool listing is inapplicable after authorization changed.
                let Some((issuer, schema)) = &own.output_schema else { return Ok(()) };
                if !session.same_listing_authorization() || *issuer != session.asker() {
                    return Ok(());
                }
                schema.check(object, revision, control).map_err(|why| problem = Some(why))
            };
            match read_checked_answer(asked, &result, revision, self.deviation, check) {
                Reading::Success(value) => {
                    // The open invocation withdraws at its end what it asked for. Without `emit`
                    // the subscription stays for the session.
                    if is_for_later(asked) && !source.shared && session.ends() {
                        io.report_diagnostic(Arc::new(NothingLeft));
                    }
                    match (method, &address) {
                        (Method::Subscribe, Some(address)) => {
                            session.subscribed(address, asked.emit.is_empty());
                        }
                        (Method::Unsubscribe, Some(address)) => session.unsubscribed(address),
                        _ => {}
                    }
                    return self.succeed(io, session, asked, own, value).await;
                }
                Reading::ToolError(data) => {
                    return Err(reported(io, TOOL_ERROR, data, self.max_error_bytes));
                }
                Reading::Mismatch(data) => {
                    return Err(reported(io, RESULT_MISMATCH, data, self.max_error_bytes));
                }
                // A state is the server's own and is never shown.
                Reading::Interim { state: Some(state), .. } if state.kind() != JsonKind::String => {
                    return Err(InvocationError::execution_failed());
                }
                Reading::Interim { state, asks: Some(asks) } => {
                    // Nobody is asked about any entry when one cannot be answered.
                    let entries = ask::read_requests(&asks, &offers, session.room());
                    let entries = entries.filter(|_| !last);
                    let keys = entries.iter().flatten().map(|entry| entry.key.clone());
                    let keys: Vec<String> = keys.collect();
                    own.open = false;
                    let answers = match entries {
                        Some(entries) => {
                            let usable = ask::sendable;
                            self.consult(io, session, asked, &own, entries, usable).await?
                        }
                        None => None,
                    };
                    // The client could have answered, and nothing can be sent any more.
                    if answers.is_none() && !keys.is_empty() && session.is_gone() {
                        return Err(InvocationError::execution_failed());
                    }
                    let Some(answers) = answers else {
                        let most = self.max_error_bytes;
                        return Err(unmet(io, "inputRequests", Some(&asks), most));
                    };
                    let responses = json::object(keys.iter().map(|key| &**key).zip(answers));
                    next = wire::Round { state, responses: Some(responses), asker: Some(asker) };
                    session.next_round();
                    (reached, attempt) = (Reached::Later, 0);
                }
                Reading::Interim { state: Some(state), .. } => {
                    next = wire::Round { state: Some(state), responses: None, asker: Some(asker) };
                    session.next_round();
                    (reached, attempt) = (Reached::Later, 0);
                }
                Reading::Interim { .. } | Reading::Unreadable => {
                    if let Some(problem) = problem {
                        io.report_diagnostic(Arc::new(problem));
                    }
                    return Err(InvocationError::execution_failed());
                }
            }
        }
        Err(InvocationError::execution_failed())
    }
}

impl<C: Connector> BindingInvoker for McpTools<C> {
    type Invoke<'a>
        = Work<'a, Result<(), InvocationError>>
    where
        Self: 'a;
    type Preflight<'a>
        = std::future::Ready<Result<Option<ContextChallenge>, InvocationError>>
    where
        Self: 'a;

    fn handle_invoke<'a>(
        &'a self,
        request: BindingRequest,
        io: ProviderIo,
        // Dropping this future withdraws outstanding I/O. Synchronous schema work
        // observes the same cancellation token cooperatively.
        control: CancellationToken,
    ) -> Self::Invoke<'a> {
        Box::pin(self.run(request, io, control))
    }

    fn handle_preflight<'a>(
        &'a self,
        request: BindingRequest,
        _control: CancellationToken,
    ) -> Self::Preflight<'a> {
        std::future::ready(match self.may_run(&request) {
            Ok(()) => Ok(None),
            Err(error) => match error.context_required() {
                Some(challenge) => Ok(Some(challenge)),
                None => Err(error),
            },
        })
    }
}

impl<C> CanActOnKind for McpTools<C> {
    fn can_act_on(&self, kind: &str) -> bool {
        kind == KIND
    }
}
