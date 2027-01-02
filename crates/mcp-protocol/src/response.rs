//! Classify an MCP result before any caller chooses what to expose.
use crate::{JsonObject, JsonValue, Revision, request::Method};

#[derive(Clone, Debug)]
pub enum Response {
    Result(JsonObject),
    ToolSuccess(JsonObject),
    ToolError(JsonObject),
    Interim { state: Option<JsonValue>, asks: Option<JsonValue> },
}

#[derive(Clone, Copy, Debug)]
pub struct Invalid;

/// Read a reply to the named method. Use GetTask for task handles. This client
/// asks a server for tasks/result only for a tool call.
pub fn classify(
    result: &JsonValue,
    revision: Revision,
    method: Method,
) -> Result<Response, Invalid> {
    let object = result.as_object().map_err(|_| Invalid)?;
    let once = |o: &JsonObject, key: &str| o.member(key).map_err(|_| Invalid);
    if revision == Revision::Modern2026
        && let Some(kind) = once(&object, "resultType")?
    {
        // This client declares no extension for tasks.
        match kind.view().as_str().as_deref() {
            Some("complete") => {}
            Some("input_required") if method.continues() => {
                // An empty object asks for nothing.
                let asks = once(&object, "inputRequests")?.filter(|asks| {
                    asks.view().members().is_none_or(|mut members| members.next().is_some())
                });
                return Ok(Response::Interim { state: once(&object, "requestState")?, asks });
            }
            _ => return Err(Invalid),
        }
    }
    // Only a tool result gives `isError` a meaning. What `tasks/result` returns is one, because
    // this implementation asks only servers for it.
    let call = matches!(method, Method::CallTool | Method::TaskResult);

    if !call {
        return Ok(Response::Result(object));
    }
    let failed = match once(&object, "isError")? {
        None => false,
        Some(flag) => flag.view().as_bool().ok_or(Invalid)?,
    };
    Ok(if failed { Response::ToolError(object) } else { Response::ToolSuccess(object) })
}
