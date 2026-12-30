//! The request form, to which the tool form is translated. Pure.
//!
//! Limits, none of which is a rule of the kind: `emit` of anything but [`DELIVERED`], templates
//! that [`Template`] does not read, notifications outside [`NOTICES`], `_meta` keys and filters of
//! extensions, and every method outside [`Method`] are read as valid and then refused. Tasks are
//! carried out under 2025-11-25 and toward servers only.
use crate::{
    Revision,
    data::{
        BadData, BindingData, Input, Output, Side, closed, parameter_headers, pointer_tokens,
        requires, text, tool_form,
    },
    json,
    schema::is_object,
    template::Template,
};
use openbindings::{JsonKind, JsonRef, JsonValue};
use std::collections::BTreeSet;

/// How deep an input value may be placed. A limit of this implementation, so that recursion stays
/// within an ordinary stack.
const MAX_PLACE: usize = 128;

/// The requests that this implementation sends for a binding, to a server or to a client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    CallTool,
    ListTools,
    ListResources,
    ListTemplates,
    ReadResource,
    ListPrompts,
    GetPrompt,
    Complete,
    Subscribe,
    Unsubscribe,
    Listen,
    SetLogLevel,
    GetTask,
    TaskResult,
    ListTasks,
    CancelTask,
    Ping,
    Discover,
    /// Sent once, to open the exchange. A binding reads its result or, with `emit` alone, the
    /// notices of the open session.
    Initialize,
    CreateMessage,
    Elicit,
    ListRoots,
}

fn is_text(value: Option<JsonRef<'_>>) -> bool {
    value.is_some_and(|value| value.kind() == JsonKind::String)
}

/// Absent, or an object whose values are all strings.
fn holds_texts(value: Option<JsonRef<'_>>) -> bool {
    value.is_none_or(|value| {
        value.members().is_some_and(|mut members| {
            members.all(|member| member.value.kind() == JsonKind::String)
        })
    })
}

impl Method {
    const NAMES: [(Self, &'static str); 22] = [
        (Self::CallTool, "tools/call"),
        (Self::ListTools, "tools/list"),
        (Self::ListResources, "resources/list"),
        (Self::ListTemplates, "resources/templates/list"),
        (Self::ReadResource, "resources/read"),
        (Self::ListPrompts, "prompts/list"),
        (Self::GetPrompt, "prompts/get"),
        (Self::Complete, "completion/complete"),
        (Self::Subscribe, "resources/subscribe"),
        (Self::Unsubscribe, "resources/unsubscribe"),
        (Self::Listen, "subscriptions/listen"),
        (Self::SetLogLevel, "logging/setLevel"),
        (Self::GetTask, "tasks/get"),
        (Self::TaskResult, "tasks/result"),
        (Self::ListTasks, "tasks/list"),
        (Self::CancelTask, "tasks/cancel"),
        (Self::Ping, "ping"),
        (Self::Discover, "server/discover"),
        (Self::Initialize, "initialize"),
        (Self::CreateMessage, "sampling/createMessage"),
        (Self::Elicit, "elicitation/create"),
        (Self::ListRoots, "roots/list"),
    ];

    pub fn parse(name: &str) -> Option<Self> {
        Self::NAMES.iter().find(|(_, known)| *known == name).map(|(method, _)| *method)
    }

    pub fn as_str(self) -> &'static str {
        Self::NAMES.iter().find(|(method, _)| *method == self).expect("every method has a name").1
    }

    /// Whether the revision defines this request for this side.
    pub(crate) fn defined_by(self, side: Side, revision: Revision) -> bool {
        let legacy = revision == Revision::Legacy2025;
        match (self, side) {
            // Under 2026-07-28 they are entries of `inputRequests`.
            (Self::CreateMessage | Self::Elicit | Self::ListRoots, side) => side == Side::Client,
            // Either side may ask the other, and either may keep tasks.
            (Self::Ping, _) => legacy,
            // Under 2026-07-28 tasks belong to an extension, which a binding would have to name.
            (Self::GetTask | Self::TaskResult | Self::ListTasks | Self::CancelTask, _) => legacy,
            (_, Side::Client) => false,
            (
                Self::SetLogLevel | Self::Subscribe | Self::Unsubscribe | Self::Initialize,
                Side::Server,
            ) => legacy,
            (Self::Discover | Self::Listen, Side::Server) => !legacy,
            (_, Side::Server) => true,
        }
    }

    /// Whether one request reads one page, and a cursor names the next one.
    pub(crate) fn has_pages(self) -> bool {
        matches!(
            self,
            Self::ListTools
                | Self::ListResources
                | Self::ListTemplates
                | Self::ListPrompts
                | Self::ListTasks
        )
    }

    /// What the described side must have declared, as a pointer into its capabilities. For what
    /// depends on more than the method see [`Request::needs`].
    pub(crate) fn capability(self) -> Option<&'static str> {
        match self {
            Self::CallTool | Self::ListTools => Some("/tools"),
            Self::ListResources | Self::ListTemplates | Self::ReadResource => Some("/resources"),
            Self::ListPrompts | Self::GetPrompt => Some("/prompts"),
            Self::Complete => Some("/completions"),
            Self::Subscribe | Self::Unsubscribe => Some("/resources/subscribe"),
            Self::SetLogLevel => Some("/logging"),
            Self::GetTask | Self::TaskResult => Some("/tasks"),
            Self::ListTasks => Some("/tasks/list"),
            Self::CancelTask => Some("/tasks/cancel"),
            Self::CreateMessage => Some("/sampling"),
            Self::ListRoots => Some("/roots"),
            Self::Ping | Self::Discover | Self::Listen | Self::Initialize | Self::Elicit => None,
        }
    }

    pub(crate) fn is_about_tasks(self) -> bool {
        matches!(self, Self::GetTask | Self::TaskResult | Self::ListTasks | Self::CancelTask)
    }

    /// Whether the invocation stays open after the answer when `emit` is present.
    pub fn opens(self) -> bool {
        matches!(self, Self::SetLogLevel | Self::Subscribe | Self::Initialize)
    }

    /// Whether 2026-07-28 lets the answer be `input_required`.
    pub fn continues(self) -> bool {
        matches!(self, Self::CallTool | Self::ReadResource | Self::GetPrompt)
    }

    /// The parameter that `Mcp-Name` repeats.
    pub fn name_member(self) -> Option<&'static str> {
        match self {
            Self::CallTool | Self::GetPrompt => Some("name"),
            Self::ReadResource => Some("uri"),
            _ => None,
        }
    }

    /// The members that upstream requires of these parameters, and what each has to be. Under
    /// 2025-11-25 [`Request::suits`] knows one more.
    fn required(self, params: JsonRef<'_>) -> impl Iterator<Item = (&'static str, Check)> {
        let always: &[(&'static str, Check)] = match self {
            Self::CallTool | Self::GetPrompt => &[("name", is_text)],
            Self::ReadResource | Self::Subscribe | Self::Unsubscribe => &[("uri", is_text)],
            Self::Complete => &[("ref", is_reference), ("argument", is_argument)],
            Self::GetTask | Self::TaskResult | Self::CancelTask => &[("taskId", is_text)],
            Self::SetLogLevel => &[("level", is_level)],
            Self::Listen => &[("notifications", is_filter)],
            Self::CreateMessage => &[("messages", are_messages), ("maxTokens", is_number)],
            Self::Elicit => &[("message", is_text)],
            _ => &[],
        };
        let mode = params.get("mode").map(|mode| text(mode).unwrap_or_default());
        let of_mode: &[(&'static str, Check)] = match (self, mode.as_deref()) {
            (Self::Elicit, None | Some("form")) => &[("requestedSchema", is_form)],
            (Self::Elicit, Some("url")) => &[("url", is_text)],
            // Upstream has no other mode.
            (Self::Elicit, Some(_)) => &[("mode", is_nothing)],
            _ => &[],
        };
        always.iter().chain(of_mode).copied()
    }

    /// Whether finished parameters have the shape that upstream gives this request, as far as this
    /// implementation looks.
    fn accepts(self, params: JsonRef<'_>) -> bool {
        let optional = match self {
            Self::CallTool => params.get("arguments").is_none_or(is_object),
            Self::GetPrompt => holds_texts(params.get("arguments")),
            Self::Complete => {
                params.get("context").is_none_or(is_object)
                    && holds_texts(params.at("/context/arguments"))
            }
            method if method.has_pages() => {
                params.get("cursor").is_none_or(|cursor| cursor.kind() == JsonKind::String)
            }
            _ => true,
        };
        optional && self.required(params).all(|(name, is_right)| is_right(params.get(name)))
    }
}

/// Whether a member is what upstream wants there. An absent one is `None`.
type Check = fn(Option<JsonRef<'_>>) -> bool;

fn is_nothing(value: Option<JsonRef<'_>>) -> bool {
    value.is_none()
}
fn is_number(value: Option<JsonRef<'_>>) -> bool {
    value.is_some_and(|value| value.kind() == JsonKind::Number)
}
/// The prompt or the resource of a completion.
fn is_reference(value: Option<JsonRef<'_>>) -> bool {
    value.is_some_and(|value| match value.get("type").and_then(|sort| sort.as_str()).as_deref() {
        Some("ref/prompt") => is_text(value.get("name")),
        Some("ref/resource") => is_text(value.get("uri")),
        _ => false,
    })
}
fn is_argument(value: Option<JsonRef<'_>>) -> bool {
    value.is_some_and(|value| is_text(value.get("name")) && is_text(value.get("value")))
}
/// What a listen asks for.
fn is_filter(value: Option<JsonRef<'_>>) -> bool {
    value.and_then(|filter| filter.members()).is_some_and(|mut members| {
        members.all(|member| match member.name.as_str().as_deref() {
            Some(ADDRESSES) => member.value.elements().is_some_and(|mut addresses| {
                addresses.all(|address| address.kind() == JsonKind::String)
            }),
            Some(name) if LISTS.iter().any(|(flag, ..)| *flag == name) => {
                member.value.kind() == JsonKind::Boolean
            }
            // For the extension that defines it to say.
            _ => true,
        })
    })
}
/// The messages of a sampling request. What their content holds is not looked at.
fn are_messages(value: Option<JsonRef<'_>>) -> bool {
    let is_message = |message: JsonRef<'_>| {
        let role = message.get("role").and_then(|role| role.as_str());
        let content = message.get("content").map(|content| content.kind());
        matches!(role.as_deref(), Some("user" | "assistant"))
            && matches!(content, Some(JsonKind::Object | JsonKind::Array))
    };
    value.and_then(|value| value.elements()).is_some_and(|mut messages| messages.all(is_message))
}
/// The schema of a form. How it describes its fields is not looked at.
fn is_form(value: Option<JsonRef<'_>>) -> bool {
    value.is_some_and(|schema| {
        schema.get("type").and_then(|sort| sort.as_str()).as_deref() == Some("object")
            && schema.get("properties").is_some_and(is_object)
    })
}

/// The capability to show a form. A client may declare it by naming no mode at all.
pub(crate) const FORM: &str = "/elicitation/form";

/// The part of a listen's filter that names resources.
const ADDRESSES: &str = "resourceSubscriptions";
pub(crate) const UPDATED: &str = "notifications/resources/updated";
const LOG_MESSAGE: &str = "notifications/message";
/// The flag of a listen's filter, the notice that it asks for and the capability it needs.
pub(crate) const LISTS: [(&str, &str, &str); 3] = [
    ("toolsListChanged", "notifications/tools/list_changed", "/tools/listChanged"),
    ("promptsListChanged", "notifications/prompts/list_changed", "/prompts/listChanged"),
    ("resourcesListChanged", "notifications/resources/list_changed", "/resources/listChanged"),
];

/// Whether the filter of a listen asks for something that only an extension defines.
fn filter_of_extension(method: &str, params: JsonRef<'_>) -> bool {
    method == "subscriptions/listen"
        && params.get("notifications").and_then(|filter| filter.members()).is_some_and(
            |mut members| {
                members.any(|member| {
                    member.name.as_str().is_none_or(|name| {
                        name != ADDRESSES && LISTS.iter().all(|(flag, ..)| *flag != name)
                    })
                })
            },
        )
}

/// Whether an acknowledgement grants all that a listen asked for: every true flag and every entry
/// of every list.
pub(crate) fn grants(accepted: JsonRef<'_>, asked: JsonRef<'_>) -> bool {
    asked.members().into_iter().flatten().all(|member| {
        let given = member.name.as_str().and_then(|name| accepted.get(&name));
        match member.value.elements() {
            Some(mut wanted) => wanted.all(|wanted| {
                given.and_then(|given| given.elements()).is_some_and(|mut entries| {
                    entries
                        .any(|entry| entry.as_str().is_some() && entry.as_str() == wanted.as_str())
                })
            }),
            None => {
                member.value.as_bool() != Some(true)
                    || given.and_then(|given| given.as_bool()) == Some(true)
            }
        }
    })
}

/// The log levels of both revisions.
const LEVELS: [&str; 8] =
    ["debug", "info", "notice", "warning", "error", "critical", "alert", "emergency"];
fn is_level(level: Option<JsonRef<'_>>) -> bool {
    level.and_then(|level| level.as_str()).is_some_and(|level| LEVELS.contains(&&*level))
}

/// Whose capability upstream ties a notification to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Party {
    Sender,
    Receiver,
}
/// A notification of upstream's core that a binding can name.
#[derive(Debug, PartialEq, Eq)]
pub struct Notice {
    pub name: &'static str,
    /// Which sides send it.
    from: &'static [Side],
    revisions: &'static [Revision],
    /// What must have been declared for it, and by whom.
    pub needs: Option<(Party, &'static str)>,
}
const BOTH: &[Side] = &[Side::Server, Side::Client];
const LEGACY: &[Revision] = &[Revision::Legacy2025];
static NOTICES: [Notice; 10] = {
    use Party::{Receiver, Sender};
    const SERVER: &[Side] = &[Side::Server];
    const ALL: &[Revision] = &Revision::ALL;
    const fn notice(
        name: &'static str,
        from: &'static [Side],
        revisions: &'static [Revision],
        needs: Option<(Party, &'static str)>,
    ) -> Notice {
        Notice { name, from, revisions, needs }
    }
    [
        notice(PROGRESS, BOTH, ALL, None),
        notice(LOG_MESSAGE, SERVER, ALL, Some((Sender, "/logging"))),
        notice(UPDATED, SERVER, ALL, Some((Sender, "/resources/subscribe"))),
        notice(LISTS[0].1, SERVER, ALL, Some((Sender, LISTS[0].2))),
        notice(LISTS[1].1, SERVER, ALL, Some((Sender, LISTS[1].2))),
        notice(LISTS[2].1, SERVER, ALL, Some((Sender, LISTS[2].2))),
        notice(ACKNOWLEDGED, SERVER, &[Revision::Modern2026], None),
        notice(TASK_STATE, BOTH, LEGACY, Some((Sender, "/tasks"))),
        notice(ROOTS_CHANGED, &[Side::Client], LEGACY, Some((Sender, "/roots/listChanged"))),
        notice(ELICITED, SERVER, LEGACY, Some((Receiver, "/elicitation/url"))),
    ]
};
impl Notice {
    fn named(name: &str) -> Option<&'static Self> {
        NOTICES.iter().find(|notice| notice.name == name)
    }

    /// Whether finished parameters have the shape that upstream gives this notification.
    fn accepts(&self, params: JsonRef<'_>) -> bool {
        match self.name {
            ELICITED => is_text(params.get("elicitationId")),
            UPDATED => is_text(params.get("uri")),
            TASK_STATE => {
                let texts = ["taskId", "status", "createdAt", "lastUpdatedAt"];
                let ttl = params.get("ttl").map(|ttl| ttl.kind());
                texts.iter().all(|name| is_text(params.get(name)))
                    && matches!(ttl, Some(JsonKind::Number | JsonKind::Null))
            }
            LOG_MESSAGE => is_level(params.get("level")) && params.get("data").is_some(),
            PROGRESS => {
                let token = params.get("progressToken").map(|token| token.kind());
                matches!(token, Some(JsonKind::String | JsonKind::Number))
                    && params.get("progress").is_some_and(|done| done.kind() == JsonKind::Number)
            }
            _ => true,
        }
    }
}

/// One notification that a binding sends.
#[derive(Clone, Debug)]
pub struct Told {
    pub notice: &'static Notice,
    params: JsonValue,
    input: Option<Place>,
}

/// What a binding does with the described side.
#[derive(Clone, Debug)]
pub enum Bound {
    Request(Request),
    Notice(Told),
}

/// Where the input value goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// `{"to": pointer}`.
    To(Vec<String>),
    /// `{"template": pointer}`: the string there, and what it consists of.
    Template(Vec<String>, Template),
}

/// Where the output value is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    /// A choice of the tool form.
    Choice(Output),
    /// `{"from": pointer}` as decoded tokens. None of them is the whole result.
    At(Vec<String>),
}

/// A notification whose value is an output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Emit {
    pub notification: String,
    /// Decoded tokens of the pointer. They start at an object with `method` and `params`.
    pub from: Vec<String>,
}

/// One bound request that this implementation can carry out.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: Method,
    /// The fixed parameters, always an object.
    pub params: JsonValue,
    /// Whether `arguments` is `{}` when no input value supplied it.
    pub always_arguments: bool,
    /// `None` takes no input value.
    pub input: Option<Place>,
    pub output: Read,
    pub parameter_headers: Vec<(String, String)>,
    pub tool_errors_are_output: bool,
    pub include_errors: bool,
    pub emit: Vec<Emit>,
    pub task: Option<Task>,
}

/// How a call is used as a task.
#[derive(Clone, Debug)]
pub struct Task {
    /// `"follow"`: wait for the end. Otherwise `"handle"`: the handle is the answer.
    pub follow: bool,
    /// A number of milliseconds as the author wrote it.
    pub ttl: Option<JsonValue>,
}

/// Why an input value was not placed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unplaced {
    /// The value is not usable here.
    Value,
    /// The value is one that this implementation cannot place, such as a key of an extension.
    Beyond,
}

pub(crate) const LOG_LEVEL: &str = "io.modelcontextprotocol/logLevel";

/// A `_meta` key that belongs to the exchange.
fn of_exchange(key: &str) -> bool {
    key == "progressToken"
        || key.strip_prefix("io.modelcontextprotocol/").is_some_and(|name| {
            [
                "protocolVersion",
                "clientInfo",
                "clientCapabilities",
                "serverInfo",
                "subscriptionId",
                "related-task",
            ]
            .contains(&name)
        })
}

/// A `_meta` key under a prefix that upstream reserves and that neither revision defines. It
/// belongs to an extension, and this implementation knows none.
fn of_extension(key: &str) -> bool {
    let owner = key.split_once('/').and_then(|(prefix, _)| prefix.split('.').nth(1));
    matches!(owner, Some("modelcontextprotocol" | "mcp")) && key != LOG_LEVEL && !of_exchange(key)
}

/// Whether the parameters hold a `_meta` key of this sort.
fn meta_holds(params: JsonRef<'_>, sort: fn(&str) -> bool) -> bool {
    params
        .get("_meta")
        .and_then(|meta| meta.members())
        .is_some_and(|mut keys| keys.any(|key| key.name.as_str().is_some_and(|key| sort(&key))))
}

/// A parameter that belongs to the exchange, in a request that a revision itself defines. In the
/// own request of an extension such a name means what the extension says.
fn controlled(method: &str, name: &str) -> bool {
    matches!(name, "requestState" | "inputResponses" | "task") && Method::parse(method).is_some()
}

/// Whether these parameters set nothing that the exchange controls.
fn leaves_exchange_alone(method: &str, params: JsonRef<'_>) -> bool {
    params.members().is_some_and(|mut members| {
        members.all(|member| match member.name.as_str().as_deref() {
            None => false,
            Some("_meta") => member.value.members().is_some_and(|mut keys| {
                keys.all(|key| key.name.as_str().is_some_and(|key| !of_exchange(&key)))
            }),
            Some(name) => !controlled(method, name),
        })
    })
}

/// Tokens of a pointer that may be empty.
fn path(pointer: &str) -> Option<Vec<String>> {
    if pointer.is_empty() { Some(Vec::new()) } else { pointer_tokens(pointer) }
}

/// The members of an object, their values as text. `None` for another value or an unusable name.
pub(crate) fn owned(object: JsonRef<'_>) -> Option<Vec<(String, String)>> {
    object
        .members()?
        .map(|member| Some((member.name.as_str()?.into_owned(), member.value.text().into_owned())))
        .collect()
}

/// The object `fixed` with what `leaf` makes of the value at `path`. `None` when something fixed is
/// in the way, or when `leaf` finds no answer. The caller bounds how long the path is.
pub(crate) fn set(
    fixed: Option<JsonRef<'_>>,
    path: &[String],
    leaf: &dyn Fn(Option<JsonRef<'_>>) -> Option<String>,
) -> Option<String> {
    let Some((first, rest)) = path.split_first() else {
        return leaf(fixed);
    };
    let mut members = match fixed {
        Some(fixed) => owned(fixed)?,
        None => Vec::new(),
    };
    let inside = fixed.and_then(|fixed| fixed.get(first));
    let text = set(inside, rest, leaf)?;
    match members.iter().position(|(name, _)| name == first) {
        Some(place) => members[place].1 = text,
        None => members.push((first.clone(), text)),
    }
    Some(json::entries(&members))
}

/// Put `value` at `path` below what is fixed there. `None` also when members that would be joined
/// repeat a name.
fn join(fixed: JsonRef<'_>, path: &[String], value: JsonRef<'_>) -> Option<String> {
    set(Some(fixed), path, &|fixed| {
        let Some(fixed) = fixed else {
            return Some(value.text().into_owned());
        };
        let mut members = owned(fixed)?;
        members.extend(owned(value)?);
        let mut taken = BTreeSet::new();
        let distinct = members.iter().all(|(name, _)| taken.insert(name));
        distinct.then(|| json::entries(&members))
    })
}

/// The parameters with the input value in its place.
fn placed(
    fixed: &JsonValue,
    input: Option<&Place>,
    value: Option<&JsonValue>,
) -> Result<JsonValue, Unplaced> {
    let text = match (input, value) {
        (Some(Place::To(path)), Some(value)) => join(fixed.view(), path, value.view()),
        (Some(Place::Template(path, template)), value) => {
            let address = json::quote(&template.expand(value.map(|value| value.view()))?);
            set(Some(fixed.view()), path, &|_| Some(address.clone()))
        }
        _ => return Ok(fixed.clone()),
    };
    text.and_then(json::value).ok_or(Unplaced::Value)
}

impl Told {
    pub fn takes_input(&self) -> bool {
        self.input.is_some()
    }

    /// Whether the revision has the side that a source of this kind does not describe send it.
    fn defined_by(&self, described: Side, revision: Revision) -> bool {
        self.notice.from.iter().any(|sender| *sender != described)
            && self.notice.revisions.contains(&revision)
    }

    /// The finished parameters.
    ///
    /// # Errors
    /// As [`Request::place`].
    pub fn place(&self, value: Option<&JsonValue>) -> Result<JsonValue, Unplaced> {
        let params = placed(&self.params, self.input.as_ref(), value)?;
        if !leaves_exchange_alone(self.notice.name, params.view())
            || !self.notice.accepts(params.view())
        {
            return Err(Unplaced::Value);
        }
        if meta_holds(params.view(), of_extension) {
            return Err(Unplaced::Beyond);
        }
        Ok(params)
    }
}

impl Bound {
    /// Whether the revision defines what is bound for the side that the source describes, and in
    /// the direction in which each named notification goes.
    pub fn defined_by(&self, described: Side, revision: Revision) -> bool {
        match self {
            Self::Request(request) => request.defined_by(described, revision),
            Self::Notice(told) => told.defined_by(described, revision),
        }
    }

    /// As [`Request::cannot_be_whole`].
    pub fn cannot_be_whole(&self, revision: Revision) -> bool {
        match self {
            Self::Request(request) => request.cannot_be_whole(revision),
            Self::Notice(told) => {
                !told.takes_input() && told.place(None).is_err_and(|why| why == Unplaced::Value)
            }
        }
    }

    pub fn takes_input(&self) -> bool {
        match self {
            Self::Request(request) => request.input.is_some(),
            Self::Notice(told) => told.takes_input(),
        }
    }

    /// # Errors
    /// As [`Request::place`].
    pub fn place(&self, value: Option<&JsonValue>) -> Result<JsonValue, Unplaced> {
        match self {
            Self::Request(request) => request.place(value),
            Self::Notice(told) => told.place(value),
        }
    }
}

impl Request {
    /// `emit` alone, which waits in the open session and sends no request of its own.
    pub fn only_waits(&self) -> bool {
        self.method == Method::Initialize && !self.emit.is_empty()
    }

    /// Whether it waits for the end of an elicitation and sends nothing. A server tells only a
    /// client that can be asked to open an address (`client/elicitation`).
    pub fn waits_for_elicitation(&self) -> bool {
        self.only_waits() && self.emit.iter().any(|emit| emit.notification == ELICITED)
    }

    fn defined_by(&self, described: Side, revision: Revision) -> bool {
        let hands_over = self.task.as_ref().is_some_and(|task| !task.follow);
        let method = match self.only_waits() {
            true => revision == Revision::Legacy2025,
            // Only 2025-11-25 has a handle to return.
            false if hands_over && revision == Revision::Modern2026 => false,
            false => self.method.defined_by(described, revision),
        };
        // A notice that the described side never sends. One that it sends under another revision
        // only is no reason to refuse, and never comes.
        let comes = |emit: &Emit| {
            Notice::named(&emit.notification).is_none_or(|notice| notice.from.contains(&described))
        };
        method && self.emit.iter().all(comes)
    }

    /// Whether no input value could make these parameters whole, so that the binding is at fault.
    /// It looks at whole members that are absent and out of reach of the input value, and for a
    /// binding without input at everything.
    pub fn cannot_be_whole(&self, revision: Revision) -> bool {
        let Some(place) = &self.input else {
            return match self.place(None) {
                Ok(params) => !self.suits(revision, params.view()),
                Err(why) => why == Unplaced::Value,
            };
        };
        let (Place::To(path) | Place::Template(path, _)) = place;
        let Some(reached) = path.first() else {
            return false;
        };
        // The mode of an elicitation decides what else it needs.
        if self.method == Method::Elicit && reached == "mode" {
            return false;
        }
        let fixed = self.params.view();
        let id = (!self.suits(revision, fixed)).then_some("elicitationId");
        let mut required = self.method.required(fixed).map(|(name, _)| name).chain(id);
        required.any(|name| name != reached.as_str() && fixed.get(name).is_none())
    }

    /// Whether the request asks a client for context of other servers, or of this one.
    pub fn asks_for_context(&self, params: JsonRef<'_>) -> bool {
        let context = params.get("includeContext").and_then(|context| context.as_str());
        self.method == Method::CreateMessage && context.is_some_and(|context| context != "none")
    }

    /// Whether these finished parameters hold what only this revision requires.
    pub fn suits(&self, revision: Revision, params: JsonRef<'_>) -> bool {
        // 2026-07-28 took the id of an elicitation at a URL away.
        self.method != Method::Elicit
            || revision == Revision::Modern2026
            || params.get("mode").and_then(|mode| mode.as_str()).as_deref() != Some("url")
            || is_text(params.get("elicitationId"))
    }

    /// What the described side must have declared for these finished parameters, as pointers into
    /// its capabilities. Not `/sampling/context`, whose absence is no reason to refuse.
    pub fn needs(&self, params: JsonRef<'_>) -> Vec<&'static str> {
        match self.method {
            Method::Listen => {
                let asks = |name| params.get("notifications").and_then(|filter| filter.get(name));
                let flags = LISTS
                    .iter()
                    .filter(|(flag, ..)| {
                        asks(*flag).and_then(|value| value.as_bool()) == Some(true)
                    })
                    .map(|(.., capability)| *capability);
                let addresses = asks(ADDRESSES)
                    .and_then(|list| list.elements())
                    .filter(|addresses| addresses.len() != 0)
                    .map(|_| "/resources/subscribe");
                flags.chain(addresses).collect()
            }
            // Nothing else could send what `emit` alone waits for.
            Method::Initialize => self
                .emit
                .iter()
                .filter_map(|emit| match Notice::named(&emit.notification)?.needs? {
                    (Party::Sender, needs) => Some(needs),
                    (Party::Receiver, _) => None,
                })
                .collect(),
            Method::Elicit => {
                let mode = params.get("mode").and_then(|mode| mode.as_str());
                vec![if mode.as_deref() == Some("url") { "/elicitation/url" } else { FORM }]
            }
            Method::CreateMessage => {
                let tools = ["tools", "toolChoice"].iter().any(|n| params.get(n).is_some());
                Some("/sampling").into_iter().chain(tools.then_some("/sampling/tools")).collect()
            }
            method => method.capability().into_iter().collect(),
        }
    }

    /// Whether the request has to do with a task, which nothing here asks of a client.
    pub fn is_about_tasks(&self) -> bool {
        self.task.is_some() || self.method.is_about_tasks()
    }

    /// Whether the call is to be followed to its end, should it become a task.
    pub fn follows(&self) -> bool {
        self.task.as_ref().is_some_and(|task| task.follow)
    }

    /// The finished parameters, before the exchange adds its metadata.
    ///
    /// # Errors
    /// When the input value is refused, and why.
    pub fn place(&self, value: Option<&JsonValue>) -> Result<JsonValue, Unplaced> {
        let params = placed(&self.params, self.input.as_ref(), value)?;
        let params = if self.always_arguments && params.get("arguments").is_none() {
            let nothing = JsonValue::parse("{}").expect("constant JSON");
            join(params.view(), &["arguments".to_owned()], nothing.view())
                .and_then(json::value)
                .ok_or(Unplaced::Value)?
        } else {
            params
        };
        let sound = leaves_exchange_alone(self.method.as_str(), params.view())
            && self.method.accepts(params.view());
        if !sound {
            return Err(Unplaced::Value);
        }
        if meta_holds(params.view(), of_extension)
            || filter_of_extension(self.method.as_str(), params.view())
        {
            return Err(Unplaced::Beyond);
        }
        Ok(params)
    }

    /// The request that the tool form stands for. `arguments` is always sent, and is `{}` without
    /// an input value. The request form can leave it out.
    fn from_tool(binding: BindingData) -> Option<Self> {
        let input = match binding.input {
            Input::None => None,
            Input::Arguments => Some(Place::To(vec!["arguments".to_owned()])),
            Input::Member(member) => Some(Place::To(vec!["arguments".to_owned(), member])),
        };
        Some(Self {
            method: Method::CallTool,
            params: json::value(json::object([("name", json::quote(&binding.tool))]))?,
            always_arguments: true,
            input,
            output: Read::Choice(binding.output),
            parameter_headers: binding.parameter_headers,
            tool_errors_are_output: false,
            include_errors: binding.include_errors,
            emit: binding.emit,
            task: binding.task,
        })
    }
}

/// Messages that carry out the exchange. Neither `emit` nor `notify` can name them.
const OF_EXCHANGE: [&str; 2] = ["notifications/cancelled", "notifications/initialized"];

pub(crate) const PROGRESS: &str = "notifications/progress";
pub(crate) const TASK_STATE: &str = "notifications/tasks/status";
pub(crate) const ACKNOWLEDGED: &str = "notifications/subscriptions/acknowledged";
const ROOTS_CHANGED: &str = "notifications/roots/list_changed";
const ELICITED: &str = "notifications/elicitation/complete";
/// The notifications that this implementation delivers as outputs. The kind knows more.
const DELIVERED: [&str; 10] = [
    PROGRESS,
    LOG_MESSAGE,
    UPDATED,
    ACKNOWLEDGED,
    TASK_STATE,
    ROOTS_CHANGED,
    ELICITED,
    LISTS[0].1,
    LISTS[1].1,
    LISTS[2].1,
];

/// Whether `emit` names something that this implementation does not deliver.
fn emits_beyond(emit: &[Emit]) -> bool {
    emit.iter().any(|emit| !DELIVERED.contains(&&*emit.notification))
}

/// `alone` says that the binding names no request, so nothing could have progress.
fn usable_emit(list: JsonRef<'_>, alone: bool) -> Option<Vec<Emit>> {
    let (mut found, mut names) = (Vec::new(), BTreeSet::new());
    for item in list.elements()? {
        let notification = text(item.get("notification")?)?;
        let from = path(&text(item.get("from")?)?)?;
        let sound = closed(item, &["notification", "from"])
            && !notification.is_empty()
            && !OF_EXCHANGE.contains(&&*notification)
            && !(alone && notification == PROGRESS)
            && names.insert(notification.clone());
        if !sound {
            return None;
        }
        found.push(Emit { notification, from });
    }
    (!found.is_empty()).then_some(found)
}

fn usable_task(task: JsonRef<'_>) -> Option<Task> {
    let reading = text(task.get("as")?)?;
    let sound = closed(task, &["as", "ttl"])
        && ["follow", "handle"].contains(&&*reading)
        // Upstream's request has a number here. `null` stands only in the task it returns.
        && task.get("ttl").is_none_or(|ttl| ttl.kind() == JsonKind::Number);
    sound.then(|| Task { follow: reading == "follow", ttl: task.get("ttl").map(|t| t.to_owned()) })
}

/// The members that the tool form and the request form share.
pub(crate) struct Shared {
    pub include_errors: bool,
    pub emit: Vec<Emit>,
    pub task: Option<Task>,
    /// `emit` names what this implementation does not deliver, or `requires` what it does not have.
    pub beyond: bool,
}

/// `None` when one of the shared members is unusable.
pub(crate) fn shared(data: JsonRef<'_>) -> Option<Shared> {
    let include_errors = match data.get("errors") {
        None => false,
        Some(choice) if choice.as_str().as_deref() == Some("include") => true,
        Some(_) => return None,
    };
    let emit = match data.get("emit") {
        None => Vec::new(),
        Some(list) => usable_emit(list, false)?,
    };
    let task = match data.get("task") {
        None => None,
        Some(task) => Some(usable_task(task)?),
    };
    let beyond = requires(data)? || emits_beyond(&emit);
    Some(Shared { include_errors, emit, task, beyond })
}

/// The fixed parameters of the request and notification forms.
fn fixed_params(method: &str, data: JsonRef<'_>) -> Option<JsonValue> {
    match data.get("params") {
        None => JsonValue::parse("{}").ok(),
        Some(params) => leaves_exchange_alone(method, params).then(|| params.to_owned()),
    }
}

/// `{"to": pointer}` as tokens, unless it leads to what the exchange controls.
fn destination(method: &str, input: JsonRef<'_>) -> Option<Vec<String>> {
    if !closed(input, &["to"]) {
        return None;
    }
    let path = path(&text(input.get("to")?)?)?;
    let closed_to_callers = match path.as_slice() {
        [first, key, ..] if first == "_meta" => of_exchange(key),
        [first, ..] => controlled(method, first),
        [] => false,
    };
    (!closed_to_callers).then_some(path)
}

/// Whether a destination leads further than this implementation follows it.
fn leads_beyond(path: &[String]) -> bool {
    path.len() > MAX_PLACE
        || matches!(path, [first, key, ..] if first == "_meta" && of_extension(key))
}

/// The notification form. `None` and `Some(None)` as in [`judge`].
fn notification_form(data: JsonRef<'_>) -> Option<Option<Told>> {
    let name = text(data.get("notify")?)?;
    let sound = closed(data, &["notify", "params", "input", "output", "requires"])
        && !name.is_empty()
        && !OF_EXCHANGE.contains(&&*name)
        && data.get("output")?.as_str().as_deref() == Some("none");
    if !sound {
        return None;
    }
    let params = fixed_params(&name, data)?;
    let input = data.get("input")?;
    let input = match input.as_str().as_deref() {
        Some("none") => None,
        _ => Some(destination(&name, input)?),
    };
    let beyond = requires(data)?
        || meta_holds(params.view(), of_extension)
        || input.as_ref().is_some_and(|path| leads_beyond(path));
    let notice = Notice::named(&name).filter(|_| !beyond);
    Some(notice.map(|notice| Told { notice, params, input: input.map(Place::To) }))
}

/// The value that a path of member names leads to.
pub(crate) fn at<'a>(object: JsonRef<'a>, path: &[String]) -> Option<JsonRef<'a>> {
    path.iter().try_fold(object, |inside, name| {
        Some(inside).filter(|inside| is_object(*inside))?.get(name)
    })
}

/// `None` for unusable data, `Some(None)` for valid data beyond this implementation.
fn judge(data: JsonRef<'_>) -> Option<Option<Request>> {
    if data.get("tool").is_some() {
        return match tool_form(data)? {
            Some(binding) => Request::from_tool(binding).map(Some),
            None => Some(None),
        };
    }
    if data.get("request").is_none() {
        let emit = usable_emit(data.get("emit")?, true)?;
        if !closed(data, &["emit", "requires"]) {
            return None;
        }
        if requires(data)? || emits_beyond(&emit) {
            return Some(None);
        }
        return Some(Some(Request {
            method: Method::Initialize,
            params: JsonValue::parse("{}").ok()?,
            always_arguments: false,
            input: None,
            output: Read::Choice(Output::None),
            parameter_headers: Vec::new(),
            tool_errors_are_output: false,
            include_errors: false,
            emit,
            task: None,
        }));
    }

    let members = [
        "request",
        "params",
        "input",
        "output",
        "parameterHeaders",
        "toolErrors",
        "errors",
        "emit",
        "task",
        "requires",
    ];
    // A notification has a form of its own.
    let name = text(data.get("request")?)
        .filter(|name| !name.is_empty() && !name.starts_with("notifications/"))?;
    if !closed(data, &members) {
        return None;
    }
    let call = name == "tools/call";
    // What `tasks/result` returns is the tool's own result.
    let tool_result = call || name == "tasks/result";
    let params = fixed_params(&name, data)?;
    let Shared { include_errors, emit, task, mut beyond } = shared(data)?;
    beyond |= meta_holds(params.view(), of_extension) || filter_of_extension(&name, params.view());

    let place = data.get("input")?;
    // The parameters of `initialize` are the client's own. Only its result can be read.
    if name == "initialize"
        && (place.as_str().as_deref() != Some("none")
            || ["params", "emit", "task"].iter().any(|member| data.get(member).is_some()))
    {
        return None;
    }
    let input = if place.as_str().as_deref() == Some("none") {
        None
    } else if place.get("template").is_some() {
        let pointer = text(place.get("template")?).filter(|pointer| !pointer.is_empty())?;
        if !closed(place, &["template"]) || !is_text(params.at(&pointer)) {
            return None;
        }
        let path = pointer_tokens(&pointer)?;
        beyond |= leads_beyond(&path);
        let template = at(params.view(), &path).and_then(text);
        match template.map(|template| Template::read(&template)) {
            Some(Ok(template)) => Some(Place::Template(path, template)),
            Some(Err(BadData::Unsupported)) | None => {
                beyond = true;
                None
            }
            Some(Err(_)) => return None,
        }
    } else {
        let path = destination(&name, place)?;
        beyond |= leads_beyond(&path);
        Some(Place::To(path))
    };

    let source = data.get("output")?;
    let output = match source.as_str().as_deref() {
        Some("none") => Read::Choice(Output::None),
        Some("text") if tool_result => Read::Choice(Output::Text),
        Some("result") if tool_result => Read::Choice(Output::Result),
        None if closed(source, &["from"]) => Read::At(path(&text(source.get("from")?)?)?),
        _ => return None,
    };
    let whole = matches!(&output, Read::At(path) if path.is_empty());
    let tool_errors_are_output = match data.get("toolErrors") {
        None => false,
        Some(choice) if tool_result && whole && choice.as_str().as_deref() == Some("output") => {
            true
        }
        Some(_) => return None,
    };
    if !call && data.get("parameterHeaders").is_some() {
        return None;
    }
    let parameter_headers = parameter_headers(data)?;

    Some(Method::parse(&name).filter(|_| !beyond).map(|method| Request {
        method,
        params,
        always_arguments: false,
        input,
        output,
        parameter_headers,
        tool_errors_are_output,
        include_errors,
        emit,
        task,
    }))
}

/// Read binding data of any form.
///
/// # Errors
/// [`BadData::Binding`] when the kind does not define it, and [`BadData::Unsupported`] when it is
/// valid and this implementation cannot carry it out.
pub fn read_request(data: Option<&JsonValue>) -> Result<Bound, BadData> {
    let read = |data: JsonRef<'_>| match data.get("notify") {
        // The tool form does not know the member either.
        Some(_) => notification_form(data).map(|form| form.map(Bound::Notice)),
        None => judge(data).map(|form| form.map(Bound::Request)),
    };
    data.and_then(|data| read(data.view())).ok_or(BadData::Binding)?.ok_or(BadData::Unsupported)
}

/// The method or the notification that this valid binding data names and this implementation does
/// not know, as it is written there. `None` when it knows it, and for invalid data. Whoever shows
/// the binding can say then that nothing is known of it: not whether it changes something, and not
/// how long it takes. [`read_request`] refuses such data as [`BadData::Unsupported`], and also some
/// whose method is known: also `None` is given when only a notification in `emit` is unknown,
/// because then it is known what the request does.
pub fn unknown_method(data: Option<&JsonValue>) -> Option<String> {
    if !matches!(read_request(data), Err(BadData::Unsupported)) {
        return None;
    }
    let data = data?;
    let named = |member: &str| data.get(member).and_then(text);
    let request = named("request").filter(|name| Method::parse(name).is_none());
    request.or_else(|| named("notify").filter(|name| Notice::named(name).is_none()))
}

/// The tool that valid or invalid data names, if it names one. For reports only.
pub(crate) fn named_tool(data: JsonRef<'_>) -> Option<String> {
    if let Some(tool) = data.get("tool") {
        return text(tool);
    }
    (data.get("request")?.as_str().as_deref() == Some("tools/call"))
        .then(|| data.at("/params/name").and_then(text))
        .flatten()
}
