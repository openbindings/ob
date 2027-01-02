//! Reading the result of one bound request. The caller supplies any check of a tool’s structured output.
use crate::{
    Deviation, Revision,
    data::Output,
    json,
    request::{Method, Read, Request},
};
use openbindings::{JsonKind, JsonObject, JsonValue};

/// What a result says under one output choice.
#[derive(Clone, Debug)]
pub enum Reading {
    /// The server reported success. `None` is the choice `"none"`, never a null value.
    Success(Option<JsonValue>),
    /// `isError: true`, with the parts of the result that were present.
    ToolError(JsonValue),
    /// The server reported success and the choice cannot express the result.
    Mismatch(JsonValue),
    /// Not a final result (2026-07-28 only). `asks` is `inputRequests` as received.
    Interim { state: Option<JsonValue>, asks: Option<JsonValue> },
    /// Nothing reliable can be said.
    Unreadable,
}

/// `Err` for a repeated name, which this kind does not resolve.
fn once(object: &JsonObject, name: &str) -> Result<Option<JsonValue>, ()> {
    object.member(name).map_err(|_| ())
}

/// `content` and `structuredContent` as received, whichever exist.
fn evidence(object: &JsonObject) -> Result<JsonValue, ()> {
    let mut members = Vec::new();
    for name in ["content", "structuredContent"] {
        if let Some(value) = once(object, name)? {
            members.push((name, value.text().into_owned()));
        }
    }
    json::value(json::object(members)).ok_or(())
}

/// A pointer token as an array index: digits without a leading zero.
fn index(token: &str) -> Option<usize> {
    let plain = token == "0" || (!token.starts_with('0') && !token.starts_with('+'));
    if plain { token.parse().ok() } else { None }
}

/// The value at a pointer into the result. `Ok(None)` when there is none.
fn walk(result: &JsonObject, path: &[String]) -> Result<Option<JsonValue>, ()> {
    let mut current = result.value().clone();
    for token in path {
        let next = match current.kind() {
            JsonKind::Object => once(&current.as_object().map_err(|_| ())?, token)?,
            JsonKind::Array => index(token)
                .and_then(|index| current.view().element(index))
                .map(|element| element.to_owned()),
            _ => None,
        };
        match next {
            Some(next) => current = next,
            None => return Ok(None),
        }
    }
    Ok(Some(current))
}

/// The value that `emit` reads from a notification.
pub enum Emitted {
    Value(JsonValue),
    /// There is none. The notification as `method` and `params`.
    Mismatch(JsonValue),
    Unreadable,
}

/// A notification as an object with its `method` and `params`.
fn notification(message: &JsonObject) -> Result<JsonValue, ()> {
    let mut members = Vec::new();
    for name in ["method", "params"] {
        if let Some(value) = once(message, name)? {
            members.push((name, value.text().into_owned()));
        }
    }
    json::value(json::object(members)).ok_or(())
}

/// The data of a mismatch that a notification caused.
pub fn notification_as_evidence(message: &JsonObject) -> Option<JsonValue> {
    let notification = notification(message).ok()?;
    json::value(json::object([("notification", notification.text().into_owned())]))
}

/// Read a notification at a pointer into an object with its `method` and `params`.
pub fn read_notification(message: &JsonObject, path: &[String]) -> Emitted {
    let read = || -> Result<Emitted, ()> {
        let object = notification(message)?.as_object().map_err(|_| ())?;
        Ok(match walk(&object, path)? {
            Some(value) => Emitted::Value(value),
            None => Emitted::Mismatch(notification_as_evidence(message).ok_or(())?),
        })
    };
    read().unwrap_or(Emitted::Unreadable)
}

/// The value the choice asks for. `Ok(None)` means its requirement is not met.
fn select(
    object: &JsonObject,
    call: bool,
    revision: Revision,
    output: &Read,
    deviation: Deviation,
) -> Result<Option<Option<JsonValue>>, ()> {
    // Present and of a type the agreed revision permits.
    let structured = || -> Result<Option<JsonValue>, ()> {
        Ok(once(object, "structuredContent")?
            .filter(|value| revision == Revision::Modern2026 || value.kind() == JsonKind::Object))
    };
    let choice = match output {
        Read::Choice(choice) => choice,
        Read::At(path) => {
            let enters = path.first().is_some_and(|first| first == "structuredContent");
            if call && enters && structured()?.is_none() {
                return Ok(None);
            }
            return Ok(walk(object, path)?.map(Some));
        }
    };
    Ok(match choice {
        Output::None => Some(None),
        Output::Structured => structured()?.map(Some),
        Output::Member(name) => match structured()?.and_then(|value| value.as_object().ok()) {
            Some(value) => once(&value, name)?.map(Some),
            None => None,
        },
        Output::Text => {
            let Some(content) = once(object, "content")? else {
                return Ok(None);
            };
            if content.view().elements().is_none_or(|blocks| blocks.len() != 1) {
                return Ok(None);
            }
            let Some(block) =
                content.view().element(0).and_then(|block| block.to_owned().as_object().ok())
            else {
                return Ok(None);
            };
            let is_text = once(&block, "type")?
                .is_some_and(|kind| kind.view().as_str().as_deref() == Some("text"));
            let text = once(&block, "text")?.filter(|text| text.kind() == JsonKind::String);
            match text {
                Some(text) if is_text => Some(Some(deviate(text, deviation))),
                _ => None,
            }
        }
        Output::Result => {
            let content = once(object, "content")?;
            let sound = content.is_some_and(|content| content.kind() == JsonKind::Array)
                && (once(object, "structuredContent")?.is_none() || structured()?.is_some());
            if sound { Some(Some(evidence(object)?)) } else { None }
        }
    })
}

/// WRONG when the deviation is on: see [`Deviation::TextIsParsed`].
fn deviate(text: JsonValue, deviation: Deviation) -> JsonValue {
    if deviation == Deviation::TextIsParsed
        && let Some(inner) = text.view().as_str()
        && let Ok(parsed) = JsonValue::parse(inner.as_bytes())
    {
        return parsed;
    }
    text
}

fn try_read(
    result: &JsonValue,
    revision: Revision,
    method: Method,
    output: &Read,
    tool_errors_are_output: bool,
    deviation: Deviation,
    check: impl FnOnce(&JsonObject) -> Result<(), ()>,
) -> Result<Reading, ()> {
    use mcp_protocol::response::{Response, classify};
    // Check the entire success before projection. A missing selection already
    // means result-mismatch (MCP-047), even if the tool also violated its schema.
    let (object, call, checked) = match classify(result, revision, method).map_err(|_| ())? {
        Response::Interim { state, asks } => return Ok(Reading::Interim { state, asks }),
        Response::Result(object) => (object, false, Ok(())),
        Response::ToolError(object) if !tool_errors_are_output => {
            return Ok(Reading::ToolError(evidence(&object)?));
        }
        Response::ToolError(object) => (object, true, Ok(())),
        Response::ToolSuccess(object) => {
            let checked = check(&object);
            (object, true, checked)
        }
    };
    Ok(match select(&object, call, revision, output, deviation)? {
        Some(value) => {
            checked?;
            Reading::Success(value)
        }
        None if call => Reading::Mismatch(evidence(&object)?),
        None => {
            let data = json::object([("result", result.text().into_owned())]);
            Reading::Mismatch(json::value(data).ok_or(())?)
        }
    })
}

/// Read the JSON-RPC `result` of one bound request, under the revision agreed.
pub fn read_answer(
    request: &Request,
    result: &JsonValue,
    revision: Revision,
    deviation: Deviation,
) -> Reading {
    read_checked_answer(request, result, revision, deviation, |_| Ok(()))
}

/// Check only final tool successes. An intermediate request, a handle or a tool error
/// (including an error deliberately selected as output) has no success schema.
pub(crate) fn read_checked_answer(
    request: &Request,
    result: &JsonValue,
    revision: Revision,
    deviation: Deviation,
    check: impl FnOnce(&JsonObject) -> Result<(), ()>,
) -> Reading {
    let Request { method, output, tool_errors_are_output, .. } = request;
    try_read(result, revision, *method, output, *tool_errors_are_output, deviation, check)
        .unwrap_or(Reading::Unreadable)
}

/// Read the result that holds the handle of a task, for a binding that wants the handle. It is no
/// tool result, so a choice made for one finds nothing in it.
pub fn read_handle(request: &Request, result: &JsonValue, deviation: Deviation) -> Reading {
    try_read(
        result,
        Revision::Legacy2025,
        Method::GetTask,
        &request.output,
        false,
        deviation,
        |_| Ok(()),
    )
    .unwrap_or(Reading::Unreadable)
}

/// Read a `tools/call` result by a choice of the tool form.
pub fn read(
    result: &JsonValue,
    revision: Revision,
    output: &Output,
    deviation: Deviation,
) -> Reading {
    let output = Read::Choice(output.clone());
    try_read(result, revision, Method::CallTool, &output, false, deviation, |_| Ok(()))
        .unwrap_or(Reading::Unreadable)
}
