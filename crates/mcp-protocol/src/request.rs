use crate::{
    Revision,
    data::{Side, text},
    json,
    schema::is_object,
};
use exact_json_value::{JsonKind, JsonRef};
/// The requests that this implementation sends for a caller, to a server or to a client.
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
    /// Sent once, to open the exchange. The caller may read this result or the
    /// notices of the open session.
    Initialize,
    CreateMessage,
    Elicit,
    ListRoots,
}

pub fn is_text(value: Option<JsonRef<'_>>) -> bool {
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
    pub fn defined_by(self, side: Side, revision: Revision) -> bool {
        let legacy = revision == Revision::Legacy2025;
        match (self, side) {
            // Under 2026-07-28 they are entries of `inputRequests`.
            (Self::CreateMessage | Self::Elicit | Self::ListRoots, side) => side == Side::Client,
            // Either side may ask the other, and either may keep tasks.
            (Self::Ping, _) => legacy,
            // Under 2026-07-28 tasks belong to an extension, which a caller would have to name.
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
    pub fn has_pages(self) -> bool {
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
    /// depends on more than the method see per-request checks.
    pub fn capability(self) -> Option<&'static str> {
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

    pub fn is_about_tasks(self) -> bool {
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
    /// 2025-11-25 per-request checks knows one more.
    pub fn required(self, params: JsonRef<'_>) -> impl Iterator<Item = (&'static str, Check)> {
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
    pub fn accepts(self, params: JsonRef<'_>) -> bool {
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
pub type Check = fn(Option<JsonRef<'_>>) -> bool;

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
pub const FORM: &str = "/elicitation/form";

/// The part of a listen's filter that names resources.
pub const ADDRESSES: &str = "resourceSubscriptions";
pub const UPDATED: &str = "notifications/resources/updated";
pub const LOG_MESSAGE: &str = "notifications/message";
/// The flag of a listen's filter, the notice that it asks for and the capability it needs.
pub const LISTS: [(&str, &str, &str); 3] = [
    ("toolsListChanged", "notifications/tools/list_changed", "/tools/listChanged"),
    ("promptsListChanged", "notifications/prompts/list_changed", "/prompts/listChanged"),
    ("resourcesListChanged", "notifications/resources/list_changed", "/resources/listChanged"),
];

/// Whether the filter of a listen asks for something that only an extension defines.
pub fn filter_of_extension(method: &str, params: JsonRef<'_>) -> bool {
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
pub fn grants(accepted: JsonRef<'_>, asked: JsonRef<'_>) -> bool {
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
pub fn is_level(level: Option<JsonRef<'_>>) -> bool {
    level.and_then(|level| level.as_str()).is_some_and(|level| LEVELS.contains(&&*level))
}
pub const LOG_LEVEL: &str = "io.modelcontextprotocol/logLevel";
/// The members of an object, their values as text. `None` for another value or an unusable name.
pub fn owned(object: JsonRef<'_>) -> Option<Vec<(String, String)>> {
    object
        .members()?
        .map(|member| Some((member.name.as_str()?.into_owned(), member.value.text().into_owned())))
        .collect()
}

/// The object `fixed` with what `leaf` makes of the value at `path`. `None` when something fixed is
/// in the way, or when `leaf` finds no answer. The caller bounds how long the path is.
pub fn set(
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
pub const PROGRESS: &str = "notifications/progress";

/// Whose capability upstream ties a notification to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Party {
    Sender,
    Receiver,
}
/// A notification of upstream's core that a caller can name.
#[derive(Debug, PartialEq, Eq)]
pub struct Notice {
    pub name: &'static str,
    /// Which sides send it.
    pub from: &'static [Side],
    pub revisions: &'static [Revision],
    /// What must have been declared for it, and by whom.
    pub needs: Option<(Party, &'static str)>,
}
const BOTH: &[Side] = &[Side::Server, Side::Client];
const LEGACY: &[Revision] = &[Revision::Legacy2025];
pub static NOTICES: [Notice; 10] = {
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
    pub fn named(name: &str) -> Option<&'static Self> {
        NOTICES.iter().find(|notice| notice.name == name)
    }

    /// Whether finished parameters have the shape that upstream gives this notification.
    pub fn accepts(&self, params: JsonRef<'_>) -> bool {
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

/// Messages that carry out the exchange.
pub const OF_EXCHANGE: [&str; 2] = ["notifications/cancelled", "notifications/initialized"];

pub const TASK_STATE: &str = "notifications/tasks/status";
pub const ACKNOWLEDGED: &str = "notifications/subscriptions/acknowledged";
pub const ROOTS_CHANGED: &str = "notifications/roots/list_changed";
pub const ELICITED: &str = "notifications/elicitation/complete";
/// Notification methods defined by 2025-11-25 or 2026-07-28.
pub const PROTOCOL_NOTIFICATIONS: [&str; 12] = [
    OF_EXCHANGE[0],
    OF_EXCHANGE[1],
    TASK_STATE,
    LOG_MESSAGE,
    PROGRESS,
    LISTS[1].1,
    LISTS[2].1,
    UPDATED,
    ROOTS_CHANGED,
    LISTS[0].1,
    ELICITED,
    ACKNOWLEDGED,
];

impl Method {
    /// Whether the request asks a client for context of other servers, or of this one.
    pub fn asks_for_context(self, params: JsonRef<'_>) -> bool {
        let context = params.get("includeContext").and_then(|context| context.as_str());
        self == Method::CreateMessage && context.is_some_and(|context| context != "none")
    }

    /// Whether these finished parameters hold what only this revision requires.
    pub fn suits(self, revision: Revision, params: JsonRef<'_>) -> bool {
        // 2026-07-28 took the id of an elicitation at a URL away.
        self != Method::Elicit
            || revision == Revision::Modern2026
            || params.get("mode").and_then(|mode| mode.as_str()).as_deref() != Some("url")
            || is_text(params.get("elicitationId"))
    }

    /// What the described side must have declared for these finished parameters, as pointers into
    /// its capabilities. Not `/sampling/context`, whose absence is no reason to refuse.
    pub fn needs(self, params: JsonRef<'_>) -> Vec<&'static str> {
        match self {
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
}
