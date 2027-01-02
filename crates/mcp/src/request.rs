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
pub use mcp_protocol::request::*;
use openbindings::{JsonKind, JsonRef, JsonValue};
use std::collections::BTreeSet;

/// How deep an input value may be placed. A limit of this implementation, so that recursion stays
/// within an ordinary stack.
const MAX_PLACE: usize = 128;

/// How a call is used as a task.
#[derive(Clone, Debug)]
pub struct Task {
    /// `"follow"`: wait for the end. Otherwise `"handle"`: the handle is the answer.
    pub follow: bool,
    /// A number of milliseconds as the author wrote it.
    pub ttl: Option<JsonValue>,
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

/// Why an input value was not placed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unplaced {
    /// The value is not usable here.
    Value,
    /// The value is one that this implementation cannot place, such as a key of an extension.
    Beyond,
}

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
    admit(text, openbindings::JsonLimits::default())
}

// One accumulator belongs to one invocation. The binding and the method
// establish the destination before the first input, never the first value.
pub(crate) enum Contributions<'a> {
    One(Option<JsonValue>),
    Members {
        template: Option<&'a Template>,
        defined: std::collections::BTreeMap<String, usize>,
        members: Vec<(String, String)>,
        remaining: usize,
        received: bool,
    },
}

fn object_slot(method: &str, path: &[String]) -> bool {
    match path {
        [one] => {
            one == "_meta"
                || matches!(
                    (method, one.as_str()),
                    ("tools/call" | "prompts/get", "arguments")
                        | ("completion/complete", "argument" | "ref" | "context")
                        | ("elicitation/create", "requestedSchema")
                        | (
                            "sampling/createMessage",
                            "modelPreferences" | "metadata" | "toolChoice"
                        )
                        | ("initialize", "clientInfo" | "capabilities")
                        | ("subscriptions/listen", "notifications")
                )
        }
        [one, two] => matches!(
            (method, one.as_str(), two.as_str()),
            ("completion/complete", "context", "arguments")
                | ("elicitation/create", "requestedSchema", "properties")
        ),
        [schema, props, _] => method == "elicitation/create"
            && schema == "requestedSchema" && props == "properties",
        _ => false,
    }
}

impl<'a> Contributions<'a> {
    fn new(method: &str, fixed: &JsonValue, input: Option<&'a Place>) -> Option<Self> {
        let template = match input? {
            Place::Template(_, template) => Some(template),
            Place::To(path)
                if object_slot(method, path) || at(fixed.view(), path).is_some_and(is_object) =>
            {
                None
            }
            Place::To(_) => return Some(Self::One(None)),
        };
        Some(Self::Members {
            template,
            defined: Default::default(),
            members: Vec::new(),
            remaining: openbindings::JsonLimits::default()
                .max_bytes
                .saturating_sub(2),
            received: false,
        })
    }

    pub(crate) fn push(&mut self, next: JsonValue) -> Result<(), Unplaced> {
        let Self::Members {
            template,
            defined,
            members,
            remaining,
            received,
        } = self
        else {
            let Self::One(slot) = self else {
                unreachable!()
            };
            return if slot.replace(next).is_some() {
                Err(Unplaced::Value)
            } else {
                Ok(())
            };
        };
        *received = true;
        let mut local = BTreeSet::new();
        let mut digits = openbindings::JsonLimits::default().max_bytes;
        for item in next.view().members().ok_or(Unplaced::Value)? {
            let name = text(item.name).ok_or(Unplaced::Value)?;
            if !local.insert(name.clone()) {
                return Err(Unplaced::Value);
            }
            if let Some(template) = template {
                let Some(setting) = template.setting(&name, item.value, &mut digits)? else {
                    continue;
                };
                if let Some(index) = defined.get(&name) {
                    let first =
                        JsonValue::parse(&members[*index].1).map_err(|_| Unplaced::Beyond)?;
                    let mut budget = openbindings::JsonLimits::default().max_bytes;
                    if template.setting(&name, first.view(), &mut budget)? != Some(setting) {
                        return Err(Unplaced::Value);
                    }
                    continue;
                }
            } else if defined.contains_key(&name) {
                return Err(Unplaced::Value);
            }
            let raw = item.value.text();
            let size = json::quote(&name).len() + 1 + raw.len() + usize::from(!members.is_empty());
            *remaining = remaining.checked_sub(size).ok_or(Unplaced::Beyond)?;
            defined.insert(name.clone(), members.len());
            members.push((name, raw.into_owned()));
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<Option<JsonValue>, Unplaced> {
        match self {
            Self::One(value) => Ok(value),
            Self::Members {
                received: false, ..
            } => Ok(None),
            Self::Members { members, .. } => admit(
                Some(json::entries(&members)),
                openbindings::JsonLimits::default(),
            )
            .map(Some),
        }
    }
}

impl Request {
    pub(crate) fn contributions(&self) -> Option<Contributions<'_>> {
        Contributions::new(self.method.as_str(), &self.params, self.input.as_ref())
    }
}
impl Told {
    pub(crate) fn contributions(&self) -> Option<Contributions<'_>> {
        Contributions::new(self.notice.name, &self.params, self.input.as_ref())
    }
}
impl Bound {
    /// Only an ordinary value destination rules out two assignments.
    /// No-input bindings decline the stream independently.
    pub fn single_input(&self) -> bool {
        matches!(self.contributions(), Some(Contributions::One(_)))
    }

    pub(crate) fn contributions(&self) -> Option<Contributions<'_>> {
        match self {
            Self::Request(request) => request.contributions(),
            Self::Notice(told) => told.contributions(),
        }
    }
}

/// A conflict in the destination is a bad input. Once it has a place,
/// the composed parameters may themselves exceed the SDK's limits.
fn admit(text: Option<String>, limits: openbindings::JsonLimits) -> Result<JsonValue, Unplaced> {
    JsonValue::parse_with_limits(text.ok_or(Unplaced::Value)?, limits)
        .map_err(|_| Unplaced::Beyond)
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

    pub fn asks_for_context(&self, params: JsonRef<'_>) -> bool {
        self.method.asks_for_context(params)
    }
    pub fn suits(&self, revision: Revision, params: JsonRef<'_>) -> bool {
        self.method.suits(revision, params)
    }
    pub fn needs(&self, params: JsonRef<'_>) -> Vec<&'static str> {
        match self.method {
            // Nothing else could send what `emit` alone waits for.
            Method::Initialize => self
                .emit
                .iter()
                .filter_map(|emit| match Notice::named(&emit.notification)?.needs? {
                    (Party::Sender, needs) => Some(needs),
                    (Party::Receiver, _) => None,
                })
                .collect(),
            method => method.needs(params),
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
            admit(join(params.view(), &["arguments".to_owned()], nothing.view()), openbindings::JsonLimits::default())?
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
            // MCP-018 fixes an empty object here. MCP-029 therefore checks
            // for repeated names at this exact join before transmission.
            params: json::value(json::object([
                ("name", json::quote(&binding.tool)),
                ("arguments", "{}".to_owned()),
            ]))?,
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
    // Both protocol editions distinguish a request by its ID. Reserve their exact
    // notification names here, independently of the notifications this host delivers.
    let name = text(data.get("request")?)
        .filter(|name| !name.is_empty() && !PROTOCOL_NOTIFICATIONS.contains(&name.as_str()))?;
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

#[cfg(test)]
mod parameter_limits {
    use super::{admit, set, Unplaced};
    use openbindings::{JsonLimits, JsonValue};

    #[test]
    fn full_parameters_exceed_limit_only_after_placing_address() {
        let fixed = JsonValue::parse(r#"{"name":"echo","arguments":{"u":"{x}"}}"#).unwrap();
        let address = r#""/find?x=1234567890""#;
        let path = ["arguments".to_owned(), "u".to_owned()];
        let placed = set(Some(fixed.view()), &path, &|_| Some(address.to_owned()));
        let bytes = placed.as_ref().unwrap().len();
        let with = |max_bytes| {
            let mut limits = JsonLimits::default();
            limits.max_bytes = max_bytes;
            limits
        };
        assert!(JsonValue::parse_with_limits(address, with(bytes - 1)).is_ok());
        assert!(admit(placed.clone(), with(bytes)).is_ok());
        assert!(matches!(admit(placed, with(bytes - 1)), Err(Unplaced::Beyond)));
        let blocked = set(Some(fixed.view()), &["name".to_owned(), "u".to_owned()], &|_| Some(address.to_owned()));
        assert!(matches!(admit(blocked, with(bytes)), Err(Unplaced::Value)));
    }
}
