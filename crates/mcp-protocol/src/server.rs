//! Incoming tool calls. Catalog owners decide application argument mapping and authorization.
use crate::{JsonValue, Revision, json, schema::is_object};
pub trait Tool {
    fn name(&self) -> &str;
    fn declaration(&self) -> &JsonValue;
    fn support(&self) -> Option<TaskSupport>;
}
pub trait Catalog {
    type Tool: Tool;
    type Input;
    fn tools(&self) -> &[Self::Tool];
    fn arguments<'a>(
        &'a self,
        exposed: &'a Self::Tool,
        arguments: Option<JsonValue>,
        revision: Revision,
    ) -> Decoded<'a, Self::Tool, Self::Input>;
    fn decode(
        &self,
        params: &JsonValue,
        revision: Revision,
    ) -> Decoded<'_, Self::Tool, Self::Input> {
        let unknown = Decoded::RpcError { code: -32602, message: "Unknown tool" };
        let Ok(params) = params.as_object() else {
            return unknown;
        };
        let name = params.member("name").ok().flatten();
        let name = name.as_ref().and_then(|name| name.view().as_str());
        let Some(exposed) = self.tools().iter().find(|tool| Some(tool.name()) == name.as_deref())
        else {
            return unknown;
        };
        let arguments = match params.member("arguments") {
            Ok(None) => None,
            Ok(Some(value)) if is_object(value.view()) => Some(value),
            // Not the shape of a call at all, so this is no tool result.
            _ => return Decoded::RpcError { code: -32602, message: "Invalid arguments" },
        };

        self.arguments(exposed, arguments, revision)
    }
}
/// A native declaration with no associated application mapping.
#[derive(Clone, Debug)]
pub struct Declaration {
    name: String,
    declaration: JsonValue,
    support: Option<TaskSupport>,
}
impl Declaration {
    /// Read a host-validated tool. Extract the task policy from the declaration itself.
    pub fn new(declaration: JsonValue) -> Option<Self> {
        let support = match declaration.at("/execution/taskSupport") {
            None => None,
            Some(policy) => match policy.as_str()?.as_ref() {
                "optional" => Some(TaskSupport::Optional),
                "required" => Some(TaskSupport::Required),
                "forbidden" => None,
                _ => return None,
            },
        };
        let name = declaration.get("name")?.as_str()?.into_owned();
        (!declaration.has_duplicate_names()).then_some(Self { name, declaration, support })
    }
}
impl Tool for Declaration {
    fn name(&self) -> &str {
        &self.name
    }
    fn declaration(&self) -> &JsonValue {
        &self.declaration
    }
    fn support(&self) -> Option<TaskSupport> {
        self.support
    }
}
impl Catalog for Vec<Declaration> {
    type Tool = Declaration;
    type Input = Option<JsonValue>;
    fn tools(&self) -> &[Declaration] {
        self
    }
    fn arguments<'a>(
        &'a self,
        exposed: &'a Declaration,
        input: Option<JsonValue>,
        _: Revision,
    ) -> Decoded<'a, Declaration, Option<JsonValue>> {
        Decoded::Invoke { exposed, input }
    }
}
/// Whether a 2025-11-25 tool allows or requires tasks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskSupport {
    Optional,
    Required,
}
/// What one incoming `tools/call` asks for.
#[derive(Clone, Debug)]
pub enum Decoded<'a, Exposed, Given> {
    /// The host may now check, authorize and invoke.
    Invoke { exposed: &'a Exposed, input: Given },
    /// Answer with this result. Nothing is invoked.
    Answer(JsonValue),
    /// Answer with a JSON-RPC error. Nothing is invoked.
    RpcError { code: i64, message: &'static str },
}

/// A tool result. Its text is composed from parts that already parsed.
pub fn result(
    revision: Revision,
    text: Option<&str>,
    structured: Option<&JsonValue>,
    failed: bool,
) -> JsonValue {
    let mut members = Vec::new();
    if revision == Revision::Modern2026 {
        members.push(("resultType", json::quote("complete")));
    }
    let block =
        text.map(|text| json::object([("type", json::quote("text")), ("text", json::quote(text))]));
    members.push(("content", json::array(block)));
    if let Some(value) = structured {
        members.push(("structuredContent", value.text().into_owned()));
    }
    if failed {
        members.push(("isError", "true".to_owned()));
    }
    json::value(json::object(members)).unwrap_or_else(|| {
        // Only size can cause this. The texts below are short, so this does not come back.
        failure(
            revision,
            if failed {
                FAILED
            } else {
                "The operation returned a result that is too large to pass on."
            },
        )
    })
}

pub fn failure(revision: Revision, text: &str) -> JsonValue {
    result(revision, Some(text), None, true)
}

/// The answer to a call that the host refuses, in its own words. It has invoked nothing, and the
/// text should say so.
pub fn refusal(revision: Revision, text: &str) -> JsonValue {
    failure(revision, text)
}

/// What reached a server while a call was running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// `notifications/cancelled` with the id of the call.
    CancelledNotification,
    /// The response stream closed over HTTP, or the connection ended over stdio.
    StreamClosed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Stdio,
    Http,
}

/// What the signal means for the operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterSignal {
    /// Cancel the invocation, for example by dropping the future of [`answer`].
    Cancel,
    /// The operation goes on. The signal says nothing about it.
    Continue,
    /// No answer can be delivered, and upstream does not say what becomes of the work.
    HostDecides,
}

/// Decide what a signal means. A 2025-11-25 client that loses its stream has not cancelled
/// (`basic/transports`).
///
/// The server loop calls this. The example `serve` does not, because it reads one request at a
/// time.
pub fn after_signal(revision: Revision, transport: Transport, signal: Signal) -> AfterSignal {
    match (transport, signal, revision) {
        (Transport::Stdio, Signal::StreamClosed, _) => AfterSignal::HostDecides,
        (Transport::Stdio, Signal::CancelledNotification, _)
        | (Transport::Http, Signal::CancelledNotification, Revision::Legacy2025)
        | (Transport::Http, Signal::StreamClosed, Revision::Modern2026) => AfterSignal::Cancel,
        (Transport::Http, Signal::StreamClosed, Revision::Legacy2025)
        | (Transport::Http, Signal::CancelledNotification, Revision::Modern2026) => {
            AfterSignal::Continue
        }
    }
}
/// Said for every unsuccessful end that does not itself promise that nothing was carried out.
pub const FAILED: &str = "The operation failed. It is not known whether it had any effect.";
