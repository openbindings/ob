//! Messages and HTTP fields. Pure: no I/O.
//!
//! What a client repeats in HTTP fields, and how it is encoded, is decided here and nowhere else.
//! An HTTP transport calls these functions or sends the fields it was given.
use crate::{
    Revision,
    ask::Offers,
    data::{TASKS, is_extension_identifier, pointer_tokens},
    json::{entries, object, quote},
    link::Asker,
    request::LOG_LEVEL,
    schema::is_object,
};
use exact_json_value::{JsonKind, JsonRef, JsonValue};
use std::collections::BTreeSet;

const CLIENT: &str = r#"{"name":"mcp-client","version":"0"}"#;

/// Who the client says it is. For display and for finding faults, so nothing follows from it.
#[derive(Clone, Debug)]
pub struct ClientInfo(Option<String>);
impl ClientInfo {
    pub fn new(name: &str, version: &str) -> Self {
        Self(Some(object([("name", quote(name)), ("version", quote(version))])))
    }
    /// For a host that wants to stay unnamed. Under 2026-07-28 nothing is said then. 2025-11-25
    /// requires a name, and this implementation gives its own.
    pub fn unnamed() -> Self {
        Self(None)
    }
    /// With whatever else upstream allows there, such as a title or icons. `None` unless it is an
    /// object whose `name` and `version` are strings.
    pub fn read(said: JsonRef<'_>) -> Option<Self> {
        said.get("name")?.as_str()?;
        said.get("version")?.as_str()?;
        Some(Self(Some(said.text().into_owned())))
    }
}
/// The name of this implementation, for a host that gives none.
impl Default for ClientInfo {
    fn default() -> Self {
        Self(Some(CLIENT.to_owned()))
    }
}

/// Extensions declared by the host when obtaining authorization, with their settings. The default names none.
#[derive(Clone, Debug, Default)]
pub struct Extensions(Vec<(String, String)>);
impl Extensions {
    /// An object from extension identifier to settings object. `None` for anything else, for a name
    /// that comes twice, and for the unsupported tasks extension.
    pub fn read(said: JsonRef<'_>) -> Option<Self> {
        let mut names = BTreeSet::new();
        let read = said.members()?.map(|member| {
            let name = member.name.as_str().filter(|name| is_extension_identifier(name))?;
            let sound = is_object(member.value) && *name != *TASKS;
            (sound && names.insert(name.clone().into_owned()))
                .then(|| (name.into_owned(), member.value.text().into_owned()))
        });
        read.collect::<Option<_>>().map(Self)
    }
}

/// What the client says of itself, whatever is bound.
#[derive(Clone, Debug, Default)]
pub struct Introduction {
    pub client: ClientInfo,
    pub authorizes_by: Extensions,
}
impl Introduction {
    /// Upstream's client capabilities object: what the host can answer, and how it authorizes.
    fn capabilities(&self, offers: &Offers, revision: Revision) -> String {
        let mut members = offers.declared(revision);
        if !self.authorizes_by.0.is_empty() {
            members.push(("extensions", entries(&self.authorizes_by.0)));
        }
        object(members)
    }
}

/// The `_meta` that belongs to 2026-07-28 in every request. Who the client is may be left out.
fn modern_meta(offers: &Offers, own: &Introduction) -> Vec<(&'static str, String)> {
    let capabilities = own.capabilities(offers, Revision::Modern2026);
    let mut meta = vec![
        ("io.modelcontextprotocol/protocolVersion", quote(Revision::Modern2026.as_str())),
        ("io.modelcontextprotocol/clientCapabilities", capabilities),
    ];
    let client = own.client.0.clone();
    meta.extend(client.map(|client| ("io.modelcontextprotocol/clientInfo", client)));
    meta
}

/// Parameters with the metadata the revision requires. For requests that nobody bound. Under
/// 2026-07-28 each request stands for itself, so they declare what the others do.
fn params(
    revision: Revision,
    offers: &Offers,
    own: &Introduction,
    mut members: Vec<(&str, String)>,
) -> String {
    if revision == Revision::Modern2026 {
        members.push(("_meta", object(modern_meta(offers, own))));
    }
    object(members)
}

/// What a repetition under 2026-07-28 adds to the request. Empty for the first.
#[derive(Clone, Debug, Default)]
pub struct Round {
    pub state: Option<JsonValue>,
    /// `inputResponses`, as text.
    pub responses: Option<String>,
    /// Who asked for both.
    pub asker: Option<Asker>,
}
impl Round {
    pub fn is_first(&self) -> bool {
        self.state.is_none() && self.responses.is_none()
    }
}

/// Request a task with an optional time to live in milliseconds.
#[derive(Clone, Copy, Debug)]
pub struct Task<'a> {
    pub ttl: Option<&'a JsonValue>,
}

/// Parameters of one request. `placed` comes from the caller, which
/// let nothing in that belongs to the exchange. `progress_token` asks for reports about this
/// request. `task` asks for a task. `offers` is what the host can answer, and `introduction` what
/// the client says of itself. Both are declared under 2026-07-28.
pub fn request_params(
    revision: Revision,
    offers: &Offers,
    introduction: &Introduction,
    placed: &JsonValue,
    round: &Round,
    progress_token: Option<u64>,
    task: Option<Task<'_>>,
) -> String {
    let own = |object: JsonRef<'_>| -> Vec<(String, String)> {
        let members = object.members().into_iter().flatten();
        members
            .map(|member| {
                let name = member.name.as_str().unwrap_or_default().into_owned();
                (name, member.value.text().into_owned())
            })
            .collect()
    };
    let mut members = own(placed.view());
    members.retain(|(name, _)| name != "_meta");
    if let Some(state) = &round.state {
        members.push(("requestState".to_owned(), state.text().into_owned()));
    }
    if let Some(responses) = &round.responses {
        members.push(("inputResponses".to_owned(), responses.clone()));
    }
    if let Some(task) = task {
        let ttl = task.ttl.map(|ttl| ("ttl", ttl.text().into_owned()));
        members.push(("task".to_owned(), object(ttl)));
    }
    let mut meta = placed.get("_meta").map(own).unwrap_or_default();
    match revision {
        Revision::Modern2026 => {
            let required = modern_meta(offers, introduction);
            meta.extend(required.into_iter().map(|(name, value)| (name.to_owned(), value)));
        }
        // The one reserved key that callers may supply means nothing here.
        Revision::Legacy2025 => meta.retain(|(name, _)| name != LOG_LEVEL),
    }
    if let Some(token) = progress_token {
        meta.push(("progressToken".to_owned(), token.to_string()));
    }
    if !meta.is_empty() {
        members.push(("_meta".to_owned(), entries(&meta)));
    }
    entries(&members)
}

/// Parameters of one `tools/list` page.
pub fn list_params(
    revision: Revision,
    offers: &Offers,
    own: &Introduction,
    cursor: Option<&JsonValue>,
) -> String {
    let cursor = cursor.map(|cursor| ("cursor", cursor.text().into_owned()));
    params(revision, offers, own, cursor.into_iter().collect())
}

/// The id of a 2025-11-25 task, when this result of a call is the handle of one.
pub fn task_id(result: JsonRef<'_>) -> Option<String> {
    result.at("/task/taskId")?.as_str().map(|id| id.into_owned())
}

/// Parameters of a request about one task.
pub fn task_params(task: &str) -> String {
    object([("taskId", quote(task))])
}

/// How many milliseconds a server wants between two questions about this task. A fraction is
/// rounded up. `None` when it names no usable time.
pub fn poll_interval(task: JsonRef<'_>) -> Option<u64> {
    let interval = task.get("pollInterval").filter(|value| value.kind() == JsonKind::Number)?;
    // Every JSON number is one in Rust's notation too. The conversion below saturates.
    let interval = interval.text().parse::<f64>().ok().filter(|interval| *interval >= 0.0)?;
    Some(interval.ceil() as u64)
}

/// Parameters of the optional `server/discover` request.
pub fn discover_params(offers: &Offers, own: &Introduction) -> String {
    params(Revision::Modern2026, offers, own, Vec::new())
}

/// Parameters of the 2025-11-25 `initialize` request.
pub fn initialize_params(offers: &Offers, own: &Introduction) -> String {
    let client = own.client.0.as_deref().unwrap_or(CLIENT).to_owned();
    object([
        ("protocolVersion", quote(Revision::Legacy2025.as_str())),
        ("capabilities", own.capabilities(offers, Revision::Legacy2025)),
        ("clientInfo", client),
    ])
}

/// One JSON-RPC request on one line, without its line ending.
///
/// JSON strings cannot hold a raw CR or LF, so every such byte lies between tokens and can be
/// removed without changing the value.
pub fn request(id: u64, method: &str, params: &str) -> String {
    object([
        ("jsonrpc", quote("2.0")),
        ("id", id.to_string()),
        ("method", quote(method)),
        ("params", params.into()),
    ])
    .replace(['\r', '\n'], "")
}

/// One JSON-RPC notification on one line.
pub fn notification(method: &str, params: Option<&str>) -> String {
    let mut members = vec![("jsonrpc", quote("2.0")), ("method", quote(method))];
    if let Some(params) = params {
        members.push(("params", params.into()));
    }
    object(members).replace(['\r', '\n'], "")
}

/// The notification that cancels a request, for every link that says so with a message.
pub fn cancelled(id: u64) -> String {
    let params = object([("requestId", id.to_string())]);
    notification("notifications/cancelled", Some(&params))
}

/// Standard Base64 with padding.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let group = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for index in 0..4 {
            if index <= chunk.len() {
                out.push(ALPHABET[(group >> (18 - 6 * index)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A field value as 2026-07-28 encodes it: plain when safe, otherwise Base64. A tab is encoded,
/// which upstream allows and does not require (`basic/transports`).
pub fn encode_field(value: &str) -> String {
    let plain = value.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
        && !value.starts_with(' ')
        && !value.ends_with(' ')
        && !(value.starts_with("=?base64?") && value.ends_with("?="));
    if plain { value.to_owned() } else { format!("=?base64?{}?=", base64(value.as_bytes())) }
}

/// An argument that cannot be repeated in a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnusableArgument;

/// Follow object members only. An array index is not a parameter.
fn argument<'a>(arguments: JsonRef<'a>, pointer: &str) -> Option<JsonRef<'a>> {
    let mut current = arguments;
    for token in pointer_tokens(pointer)? {
        if current.kind() != JsonKind::Object {
            return None;
        }
        current = current.get(&token)?;
    }
    Some(current)
}

/// What an HTTP client does when a stream closes before the final answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AfterClose {
    /// Wait, then send a GET with this `Last-Event-ID`. The call is not sent again.
    Resume { last_event_id: String, wait_ms: Option<u64> },
    /// The reply is lost, and the invocation ends with `ERR_EXECUTION_FAILED`.
    Lost,
}

/// Decide from the last event id and the last `retry` field that were received.
///
/// This crate has no HTTP link, so only the tests call this here. Reading the event stream, and the
/// host's time limit after a resumption, belong to the link.
pub fn after_close(
    revision: Revision,
    last_event_id: Option<&str>,
    retry_ms: Option<u64>,
) -> AfterClose {
    match (revision, last_event_id) {
        (Revision::Legacy2025, Some(id)) => {
            AfterClose::Resume { last_event_id: id.to_owned(), wait_ms: retry_ms }
        }
        _ => AfterClose::Lost,
    }
}

/// An integer in the range that every JSON reader keeps, judged by its value, so that `3.0` becomes
/// `3`.
pub fn plain_digits(value: JsonRef<'_>) -> Option<String> {
    const SAFE: i64 = (1 << 53) - 1;
    let number = value.as_number()?.to_i64()?;
    (-SAFE..=SAFE).contains(&number).then(|| number.to_string())
}

/// The `Mcp-Param-*` fields for one call.
///
/// # Errors
/// When a marked argument is present and is no string, boolean or safe integer.
pub fn parameter_fields(
    marks: &[(String, String)],
    arguments: Option<&JsonValue>,
) -> Result<Vec<(String, String)>, UnusableArgument> {
    let mut fields = Vec::new();
    for (name, pointer) in marks {
        let Some(value) = arguments.and_then(|arguments| argument(arguments.view(), pointer))
        else {
            continue;
        };
        let value = match value.kind() {
            JsonKind::Null => continue,
            JsonKind::Boolean => value.as_bool().ok_or(UnusableArgument)?.to_string(),
            JsonKind::String => encode_field(&value.as_str().ok_or(UnusableArgument)?),
            JsonKind::Number => plain_digits(value).ok_or(UnusableArgument)?,
            JsonKind::Array | JsonKind::Object => return Err(UnusableArgument),
        };
        fields.push((format!("Mcp-Param-{name}"), value));
    }
    Ok(fields)
}

/// Fields that every 2026-07-28 POST carries. `name` is what `Mcp-Name` repeats, if anything.
pub fn modern_fields(method: &str, name: Option<&str>) -> Vec<(String, String)> {
    let mut fields = vec![
        ("Accept".into(), "application/json, text/event-stream".into()),
        ("Content-Type".into(), "application/json".into()),
        ("MCP-Protocol-Version".into(), Revision::Modern2026.as_str().into()),
        ("Mcp-Method".into(), method.into()),
    ];
    if let Some(name) = name {
        fields.push(("Mcp-Name".into(), encode_field(name)));
    }
    fields
}
