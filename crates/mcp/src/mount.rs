//! The adapter for bindings that exist already. Nothing is generated. What a binding settles is
//! used, and the host is asked only for what is missing.
//!
//! Limits, each a [`NotMounted::Beyond`]: tools only, and not every binding of one. The kind
//! permits the others.
use crate::{
    KIND, Revision,
    data::{BadData, Input, Output, Server, Side, SourceData, has_only, read_source, text},
    expose::{Exposed, Exposure, Refusal, Taken, TaskSupport, Values, expected, nothing},
    json,
    request::{Bound, Method, Place, Read, Request, at, owned, read_request},
    schema::{is_object, marks, parts},
};
use openbindings::{ConformantDocument, JsonRef, JsonValue};
use std::{collections::BTreeSet, fmt};

/// One binding to mount, and what it leaves open.
#[derive(Clone, Debug)]
pub struct Existing {
    /// Its key in the interface that holds it.
    pub binding: String,
    /// The operation to invoke, by its key in the accepted interface. `None` is the binding's own
    /// key.
    pub operation: Option<String>,
    /// `None` is what the binding promises: one value, or none with `"none"`.
    pub values: Option<Values>,
    pub include_failure_data: bool,
    /// The MCP tool declaration that the host publishes. It stays as it is.
    pub declaration: JsonValue,
}

/// Why nothing is offered, and because of which binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unmounted {
    pub binding: String,
    pub reason: NotMounted,
}
impl fmt::Display for Unmounted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "binding {:?}: {}", self.binding, self.reason)
    }
}
impl std::error::Error for Unmounted {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotMounted {
    /// For a reason that an entry can have too.
    Refused(Refusal),
    UnknownBinding,
    /// The source is of another kind.
    OtherKind,
    /// The kind does not define the data of the binding or of its source, or no call could follow
    /// it.
    Undefined,
    /// **A limit of this implementation.** The binding is legitimate. The text names the part.
    Beyond(&'static str),
    /// The binding and the declaration say different things. The text names the part.
    Contradicts(&'static str),
}
impl From<Refusal> for NotMounted {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}
impl From<BadData> for NotMounted {
    fn from(data: BadData) -> Self {
        match data {
            BadData::Source | BadData::Binding => Self::Undefined,
            BadData::Unsupported => Self::Beyond("something that it does not read"),
        }
    }
}
impl fmt::Display for NotMounted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(refusal) => refusal.fmt(f),
            Self::UnknownBinding => f.write_str("the interface has no binding with this key"),
            Self::OtherKind => write!(f, "its source is not of the kind {KIND}"),
            Self::Undefined => write!(f, "{KIND} does not define its data, or that of its source"),
            Self::Beyond(part) => write!(
                f,
                "the kind permits it, and this implementation makes no adapter for a binding with {part}"
            ),
            Self::Contradicts(part) => {
                write!(
                    f,
                    "the binding and the declaration of the tool contradict each other: {part}"
                )
            }
        }
    }
}

/// Offer the operations of `interface` as the tools that bindings of `caller` call. One document
/// can be both.
///
/// # Errors
/// The first binding that cannot be offered, and why.
pub fn mount(
    interface: &ConformantDocument,
    caller: &ConformantDocument,
    existing: &[Existing],
) -> Result<Exposure, Unmounted> {
    let (mut tools, mut names) = (Vec::new(), BTreeSet::new());
    for one in existing {
        let unmounted = |reason| Unmounted { binding: one.binding.clone(), reason };
        let tool = turned(interface, caller, one).map_err(unmounted)?;
        if !names.insert(tool.tool.clone()) {
            return Err(unmounted(Refusal::DuplicateTool.into()));
        }
        tools.push(tool);
    }
    Ok(Exposure { tools, caller: caller.clone(), reports: Vec::new() })
}

fn turned(
    interface: &ConformantDocument,
    caller: &ConformantDocument,
    one: &Existing,
) -> Result<Exposed, NotMounted> {
    use NotMounted::{Beyond, Undefined};
    let binding = caller.binding(&one.binding).ok_or(NotMounted::UnknownBinding)?;
    let source = binding.source();
    if *source.kind() != *KIND {
        return Err(NotMounted::OtherKind);
    }
    let source = read_source(source.data().as_ref())?;
    let Bound::Request(request) = read_request(binding.data().as_ref())? else {
        return Err(Beyond("a notification"));
    };
    if request.method != Method::CallTool {
        return Err(Beyond("a request other than tools/call"));
    }
    let params = request.params.view();
    let fixed = params.get("arguments");
    // No revision sends this request to a client, and no input value could mend the last one.
    if source.describes == Side::Client || fixed.is_some_and(|fixed| !is_object(fixed)) {
        return Err(Undefined);
    }
    if !request.emit.is_empty() {
        return Err(Beyond("notifications as outputs"));
    }
    if request.tool_errors_are_output {
        return Err(Beyond("a tool error as an output"));
    }
    if request.task.is_some() && !request.follows() {
        return Err(Beyond("the handle of a task as its output"));
    }
    let tool = match params.get("name") {
        None => return Err(Beyond("a tool name that the caller supplies")),
        Some(name) => text(name).filter(|name| !name.is_empty()).ok_or(Undefined)?,
    };
    if !has_only(params, &["name", "arguments"]) {
        return Err(Beyond("parameters beside the arguments"));
    }
    let is_free = fixed.is_none_or(|fixed| fixed.is_empty() == Some(true));
    let input = match &request.input {
        None if is_free => Taken::Choice(Input::None),
        None => Taken::Beside(Box::new(request.clone())),
        Some(Place::Template(..)) => return Err(Beyond("a template")),
        Some(Place::To(path)) => match path.as_slice() {
            [first, rest @ ..] if first == "arguments" => match rest {
                [] if is_free => Taken::Choice(Input::Arguments),
                _ => Taken::Beside(Box::new(request.clone())),
            },
            _ => return Err(Beyond("an input value outside the arguments")),
        },
    };
    let output = match &request.output {
        Read::Choice(choice) => choice.clone(),
        Read::At(path) => match path.as_slice() {
            [first] if first == "structuredContent" => Output::Structured,
            [first, member] if first == "structuredContent" => Output::Member(member.clone()),
            _ => {
                return Err(Beyond(
                    "an output from elsewhere than structuredContent or its members",
                ));
            }
        },
    };
    let task =
        agreed(&one.declaration, &tool, &request, &source).map_err(NotMounted::Contradicts)?;
    if !can_conform(&one.declaration, &output) {
        return Err(Beyond("an output that can never meet the outputSchema of the tool"));
    }
    let values = match output {
        Output::None => one.values,
        _ => Some(one.values.unwrap_or(Values::One)),
    };
    let own = binding.operation();
    let operation = interface
        .operation(one.operation.as_deref().unwrap_or(own.key()))
        .ok_or(Refusal::UnknownOperation)?;
    Ok(Exposed {
        tool,
        operation: operation.key().to_owned(),
        key: own.key().to_owned(),
        declaration: one.declaration.clone(),
        input,
        values: expected(&output, values)?,
        output,
        include_failure_data: one.include_failure_data,
        task,
    })
}

/// Whether the declaration describes what this binding calls. What it says about tasks, or the part
/// in which the two differ.
fn agreed(
    declaration: &JsonValue,
    tool: &str,
    request: &Request,
    source: &SourceData,
) -> Result<Option<TaskSupport>, &'static str> {
    if declaration.get("name").and_then(text).as_deref() != Some(tool) {
        return Err("the name of the tool");
    }
    let schema = declaration.get("inputSchema").filter(|schema| is_object(*schema));
    let schema = schema.ok_or("there is no inputSchema")?;
    // A field name means the same in any case.
    let folded = |fields: &[(String, String)]| -> BTreeSet<(String, String)> {
        fields.iter().map(|(name, at)| (name.to_ascii_lowercase(), at.clone())).collect()
    };
    // Over stdio a mark has no effect, and clients may ignore it there.
    let has_fields = source.revisions.contains(&Revision::Modern2026)
        && !matches!(source.server, Some(Server::Command { .. }));
    if has_fields
        && marks(schema).ok().map(|marks| folded(&marks))
            != Some(folded(&request.parameter_headers))
    {
        return Err("the x-mcp-header marks and parameterHeaders");
    }
    if !source.revisions.contains(&Revision::Legacy2025) {
        return Ok(None);
    }
    let support = declaration.at("/execution/taskSupport").map(|support| support.as_str());
    match (support.as_ref().map(|support| support.as_deref()), request.follows()) {
        // Such a tool gets an ordinary call, also from whoever would follow a task.
        (None | Some(Some("forbidden")), _) => Ok(None),
        (Some(Some("optional")), false) => Ok(Some(TaskSupport::Optional)),
        (Some(Some("optional")), true) => Ok(Some(TaskSupport::Followed)),
        (Some(Some("required")), true) => Ok(Some(TaskSupport::Required)),
        _ => Err("taskSupport and the task that the binding asks for"),
    }
}

/// Whether a result in this form could meet the `outputSchema` of the declaration, if it has one.
/// It looks at what the schema requires at its root. The rest is for the host's check.
fn can_conform(declaration: &JsonValue, output: &Output) -> bool {
    let Some(schema) = declaration.get("outputSchema") else {
        return true;
    };
    match output {
        Output::Text | Output::None => false,
        Output::Structured | Output::Result => true,
        Output::Member(member) => parts(schema, schema).iter().all(|part| {
            let required = part.get("required").and_then(|names| names.elements());
            required.into_iter().flatten().all(|name| name.as_str().as_deref() == Some(member))
        }),
    }
}

/// The input value that the binding turns into exactly these arguments. When none stands in its
/// place, the caller gave none, and the comparison is made without one. `None` when there is none,
/// so that no caller of the binding can have sent them.
pub(crate) fn turned_back(request: &Request, arguments: &JsonValue) -> Option<Option<JsonValue>> {
    let value = match &request.input {
        Some(Place::To(path)) => {
            let given = at(arguments.view(), path.get(1..)?);
            given.and_then(|given| match at(request.params.view(), path) {
                Some(fixed) => beside(fixed, given),
                None => Some(given.to_owned()),
            })
        }
        _ => None,
    };
    let made = request.place(value.as_ref()).ok()?;
    let made = made.get("arguments").map_or_else(nothing, |made| made.to_owned());
    (made.semantic_eq(arguments) == Some(true)).then_some(value)
}

/// The members of `value` that are not fixed.
fn beside(fixed: JsonRef<'_>, value: JsonRef<'_>) -> Option<JsonValue> {
    let mut members = owned(value)?;
    members.retain(|(name, _)| fixed.get(name).is_none());
    json::value(json::entries(&members))
}
