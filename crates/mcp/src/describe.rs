//! Describing this kind and checking a proposed source over the SDK's `KindDescriptor` and
//! `SourceChecker`. Nothing here uses the connector.
use crate::{
    KIND, SOURCE_DATA,
    data::{BadData, read_source},
    invoke::McpTools,
    json,
};
use openbindings::{Document, JsonValue};
use openbindings_invocation::INVOKE_BINDING;
use openbindings_kind_description::{
    CHECK_SOURCE, CancellationToken, CarrierError, CheckDescription, CheckFailure, CheckRejection,
    CheckResult, CheckSourceRequest, DescribeKindRequest, InvokeDescription, KindDescription,
    KindDescriptor, KindSummary, PullDescription, SourceChecker, SourceEntry,
};
use openbindings_source_pull::PULL_SOURCE;
use std::{
    fmt,
    future::{Ready, ready},
};

const SUPPORTS: [&str; 3] = [INVOKE_BINDING, PULL_SOURCE, CHECK_SOURCE];

/// The source data as a form. Three limits: `capabilities` admits the names of MCP's own, which
/// depend on the side. The rules on header names are in words only, because JSON Schema has no
/// comparison without case. And in the brackets of an address the patterns take any text of
/// hexadecimal digits, colons and dots, also when it is no IPv6 address. `read_source` decides. The
/// form shows what the kind defines, which is more than this implementation carries out.
const SOURCE_SCHEMA: &str = r##"{
  "type": "object",
  "patternProperties": {"^x-": true},
  "additionalProperties": false,
  "properties": {
    "describes": {
      "enum": ["server", "client"],
      "description": "The side that answers the requests of the bindings. Leave out for a server. A client has no server, env, headers or context here."
    },
    "session": {
      "const": "shared",
      "description": "The bindings rely on something that the server keeps between calls: in a 2025-11-25 session, or in the memory of a program started here."
    },
    "extensions": {
      "type": "object",
      "propertyNames": {"pattern": "^[A-Za-z]([A-Za-z0-9-]*[A-Za-z0-9])?([.][A-Za-z]([A-Za-z0-9-]*[A-Za-z0-9])?)*/([A-Za-z0-9]([A-Za-z0-9_.-]*[A-Za-z0-9])?)?$"},
      "additionalProperties": {"type": "object"},
      "description": "The extensions that there are here. Extension identifier to the settings that the described side announces. A binding that needs one says so in requires."
    },
    "experimental": {
      "type": "object",
      "additionalProperties": {"type": "object"},
      "description": "The experimental capabilities that there are here. A binding that needs one says so in requires."
    },
    "capabilities": {
      "type": "object",
      "description": "Capabilities that the described side defined itself, such as bookings, with what it announces under each. Not those that MCP defines, such as tools. A binding that needs one says so in requires."
    },
    "server": {
      "description": "Where the MCP server is. Without it the host has to name one, and a host that names none refuses the call.",
      "oneOf": [
        {
          "title": "A program started for each use",
          "type": "object",
          "required": ["command"],
          "patternProperties": {"^x-": true},
          "additionalProperties": false,
          "properties": {
            "command": {"type": "string", "minLength": 1, "description": "Program name or path."},
            "args": {"type": "array", "items": {"type": "string"}, "description": "Literal arguments. No shell reads them."}
          }
        },
        {
          "title": "A server at an address",
          "type": "object",
          "required": ["url"],
          "patternProperties": {"^x-": true},
          "additionalProperties": false,
          "properties": {
            "url": {"type": "string", "pattern": "^[Hh][Tt][Tt][Pp][Ss]?://(\\[[0-9A-Fa-f:.]+\\]|([A-Za-z0-9._~!$&'()*+,;=-]|%[0-9A-Fa-f]{2})+)(:[0-9]*)?([/?]([A-Za-z0-9._~!$&'()*+,;=:@/?-]|%[0-9A-Fa-f]{2})*)?$", "description": "The MCP endpoint, an http or https URI without user information or a fragment. Characters that no URI holds, such as braces, are percent-encoded."}
          }
        },
        {
          "title": "A server behind a custom transport",
          "type": "object",
          "required": ["transport"],
          "patternProperties": {"^x-": true},
          "additionalProperties": false,
          "properties": {
            "transport": {"type": "string", "pattern": "^[A-Za-z][A-Za-z0-9+.-]*:(//(([A-Za-z0-9._~!$&'()*+,;=:-]|%[0-9A-Fa-f]{2})*@)?(\\[[0-9A-Fa-f:.]+\\]|([A-Za-z0-9._~!$&'()*+,;=-]|%[0-9A-Fa-f]{2})*)(:[0-9]*)?(/([A-Za-z0-9._~!$&'()*+,;=:@/-]|%[0-9A-Fa-f]{2})*)?|/?(([A-Za-z0-9._~!$&'()*+,;=:@-]|%[0-9A-Fa-f]{2})([A-Za-z0-9._~!$&'()*+,;=:@/-]|%[0-9A-Fa-f]{2})*)?)(\\?([A-Za-z0-9._~!$&'()*+,;=:@/?-]|%[0-9A-Fa-f]{2})*)?(#([A-Za-z0-9._~!$&'()*+,;=:@/?-]|%[0-9A-Fa-f]{2})*)?$", "description": "The absolute URI of the transport's definition. It is compared exactly and never opened."},
            "details": {"description": "What the transport's own definition asks for."}
          }
        }
      ]
    },
    "revisions": {
      "type": "array",
      "minItems": 1,
      "uniqueItems": true,
      "items": {"enum": ["2025-11-25", "2026-07-28"]},
      "description": "The MCP revisions under which the bindings hold. Leave out for both."
    },
    "env": {
      "type": "object",
      "propertyNames": {"minLength": 1, "pattern": "^[^=\\u0000]+$"},
      "additionalProperties": {
        "type": ["string", "object"],
        "required": ["value"],
        "patternProperties": {"^x-": true},
        "additionalProperties": false,
        "properties": {"value": {"type": "string", "pattern": "^[^\\u0000]*$"}}
      },
      "description": "Environment variable to the name of the context member that supplies it, or to {\"value\": \"...\"}, a fixed value that everyone who can read the document can read. A login belongs in context."
    },
    "headers": {
      "type": "object",
      "propertyNames": {"pattern": "^[!#$%&'*+.^_`|~0-9A-Za-z-]+$"},
      "additionalProperties": {
        "type": ["string", "object"],
        "required": ["value"],
        "patternProperties": {"^x-": true},
        "additionalProperties": false,
        "properties": {"value": {"type": "string", "pattern": "^([!-~]([\\t -~]*[!-~])?)?$"}}
      },
      "description": "HTTP field to the name of the context member that supplies it, or to {\"value\": \"...\"}, a fixed value that everyone who can read the document can read. A login belongs in context. Names differ without regard to case. Fields that the exchange controls, such as Accept, Content-Type, Host and any beginning with Mcp-, are not accepted."
    },
    "context": {
      "type": "object",
      "additionalProperties": {"type": "string"},
      "description": "For a custom transport: a name that its definition uses, to the name of the context member that supplies it. Never a value."
    }
  },
  "dependentSchemas": {
    "context": {"required": ["server"], "properties": {"server": {"required": ["transport"]}}},
    "env": {"required": ["server"], "properties": {"server": {"required": ["command"]}}},
    "headers": {"required": ["server"], "properties": {"server": {"required": ["url"]}}},
    "server": {"properties": {"describes": {"const": "server"}}}
  }
}"##;

/// The binding data as a form. It admits some data that the kind does not define. These rules are
/// not in it: the names in `parameterHeaders` differ without regard to case, that member needs
/// `tools/call`, `"text"`, `"result"` and `toolErrors` need `tools/call` or `tasks/result`,
/// `toolErrors` needs output from the whole result, a template pointer must lead to a string in
/// `params`, some parameters belong to the exchange, and `emit` names each notification once.
/// `read_request` decides.
const BINDING_SCHEMA: &str = r##"{
  "type": "object",
  "patternProperties": {"^x-": true},
  "additionalProperties": false,
  "oneOf": [
    {
      "title": "One tool",
      "required": ["tool", "input", "output"],
      "properties": {
        "tool": true, "parameterHeaders": true, "errors": true, "emit": true, "task": true,
        "requires": true,
        "input": {
          "oneOf": [
            {"title": "The whole arguments object", "const": "arguments"},
            {
              "title": "One member of the arguments",
              "type": "object",
              "required": ["member"],
              "patternProperties": {"^x-": true},
              "additionalProperties": false,
              "properties": {"member": {"type": "string"}}
            },
            {"title": "The operation takes no input", "const": "none"}
          ]
        },
        "output": {
          "oneOf": [
            {"title": "The whole structuredContent", "const": "structured"},
            {
              "title": "One member of structuredContent",
              "type": "object",
              "required": ["member"],
              "patternProperties": {"^x-": true},
              "additionalProperties": false,
              "properties": {"member": {"type": "string"}}
            },
            {"title": "The text of the only content block", "const": "text"},
            {"title": "The tool's result, with content and structuredContent", "const": "result"},
            {"title": "The operation returns nothing", "const": "none"}
          ]
        }
      },
      "patternProperties": {"^x-": true},
      "additionalProperties": false
    },
    {
      "title": "Any MCP request",
      "required": ["request", "input", "output"],
      "properties": {
        "request": true, "params": true, "errors": true, "emit": true, "task": true,
        "parameterHeaders": true, "toolErrors": true, "requires": true,
        "input": {
          "oneOf": [
            {"title": "The operation takes no input", "const": "none"},
            {
              "title": "At one place in the parameters",
              "type": "object",
              "required": ["to"],
              "patternProperties": {"^x-": true},
              "additionalProperties": false,
              "properties": {"to": {"type": "string", "pattern": "^(/([^~/]|~[01])*)*$"}}
            },
            {
              "title": "As the variables of a URI Template",
              "type": "object",
              "required": ["template"],
              "patternProperties": {"^x-": true},
              "additionalProperties": false,
              "properties": {"template": {"type": "string", "pattern": "^(/([^~/]|~[01])*)+$"}}
            }
          ]
        },
        "output": {
          "oneOf": [
            {"title": "The operation returns nothing", "const": "none"},
            {
              "title": "From one place in the result, or all of it",
              "type": "object",
              "required": ["from"],
              "patternProperties": {"^x-": true},
              "additionalProperties": false,
              "properties": {"from": {"type": "string", "pattern": "^(/([^~/]|~[01])*)*$"}}
            },
            {"title": "For tools/call and tasks/result: the text of the only content block", "const": "text"},
            {"title": "For tools/call and tasks/result: content and structuredContent", "const": "result"}
          ]
        }
      },
      "patternProperties": {"^x-": true},
      "additionalProperties": false,
      "if": {"properties": {"request": {"const": "initialize"}}},
      "then": {"properties": {"input": {"const": "none"}, "params": false, "emit": false, "task": false}}
    },
    {
      "title": "One notification sent",
      "required": ["notify", "input", "output"],
      "properties": {
        "notify": true, "params": true, "requires": true,
        "input": {
          "oneOf": [
            {"const": "none"},
            {
              "type": "object",
              "required": ["to"],
              "patternProperties": {"^x-": true},
              "additionalProperties": false,
              "properties": {"to": {"type": "string", "pattern": "^(/([^~/]|~[01])*)*$"}}
            }
          ]
        },
        "output": {"const": "none"}
      },
      "patternProperties": {"^x-": true},
      "additionalProperties": false
    },
    {
      "title": "Notifications of an open 2025-11-25 session",
      "required": ["emit"],
      "properties": {
        "requires": true,
        "emit": {"items": {"properties": {"notification": {"not": {"const": "notifications/progress"}}}}}
      },
      "patternProperties": {"^x-": true},
      "additionalProperties": false
    }
  ],
  "properties": {
    "tool": {"type": "string", "minLength": 1, "description": "The tool's exact name."},
    "request": {"type": "string", "minLength": 1, "not": {"enum": ["notifications/cancelled", "notifications/initialized", "notifications/tasks/status", "notifications/message", "notifications/progress", "notifications/prompts/list_changed", "notifications/resources/list_changed", "notifications/resources/updated", "notifications/roots/list_changed", "notifications/tools/list_changed", "notifications/elicitation/complete", "notifications/subscriptions/acknowledged"]}, "description": "The exact method of an MCP request. initialize reads the result of opening the exchange and takes no input."},
    "notify": {"type": "string", "minLength": 1, "not": {"enum": ["notifications/cancelled", "notifications/initialized"]}, "description": "The exact method of an MCP notification."},
    "params": {"type": "object", "description": "Fixed parameters. No secret belongs here."},
    "input": {"description": "Where the operation's input value goes."},
    "output": {"description": "Where the operation's output value is read."},
    "toolErrors": {"const": "output", "description": "A result with isError true is an output. Needs output from the whole result."},
    "errors": {"const": "include", "description": "A JSON-RPC error reaches the caller with its code, message and data."},
    "emit": {
      "type": "array",
      "minItems": 1,
      "description": "Notifications that are output values. Progress is one only when it is named here.",
      "items": {
        "type": "object",
        "required": ["notification", "from"],
        "patternProperties": {"^x-": true},
        "additionalProperties": false,
        "properties": {
          "notification": {
            "type": "string",
            "minLength": 1,
            "not": {"enum": ["notifications/cancelled", "notifications/initialized"]}
          },
          "from": {"type": "string", "pattern": "^(/([^~/]|~[01])*)*$"}
        }
      }
    },
    "task": {
      "type": "object",
      "required": ["as"],
      "patternProperties": {"^x-": true},
      "additionalProperties": false,
      "description": "Wait for a task to end, or return its handle. Where the tool runs as no task, follow makes an ordinary call, and handle is refused.",
      "properties": {
        "as": {"enum": ["follow", "handle"]},
        "ttl": {"type": "number", "description": "How long to keep the task, in milliseconds. Under 2025-11-25 only."}
      }
    },
    "requires": {
      "type": "object",
      "anyOf": [{"required": ["extensions"]}, {"required": ["experimental"]}, {"required": ["capabilities"]}],
      "patternProperties": {"^x-": true},
      "additionalProperties": false,
      "description": "What the operation cannot do without. The source need not list it. Leave out when nothing is needed.",
      "properties": {
        "extensions": {
          "type": "array",
          "minItems": 1,
          "uniqueItems": true,
          "items": {"type": "string", "pattern": "^[A-Za-z]([A-Za-z0-9-]*[A-Za-z0-9])?([.][A-Za-z]([A-Za-z0-9-]*[A-Za-z0-9])?)*/([A-Za-z0-9]([A-Za-z0-9_.-]*[A-Za-z0-9])?)?$"},
          "description": "Extension identifiers"
        },
        "experimental": {
          "type": "array",
          "minItems": 1,
          "uniqueItems": true,
          "items": {"type": "string"},
          "description": "Names of experimental capabilities."
        },
        "capabilities": {
          "type": "array",
          "minItems": 1,
          "uniqueItems": true,
          "items": {"type": "string"},
          "description": "Names of capabilities that the described side defined itself."
        }
      }
    },
    "parameterHeaders": {
      "type": "object",
      "propertyNames": {"pattern": "^[!#$%&'*+.^_`|~0-9A-Za-z-]+$"},
      "additionalProperties": {"type": "string", "pattern": "^(/([^~/]|~[01])*)+$"},
      "description": "An x-mcp-header name to a JSON Pointer into the arguments. Projection writes it. Names differ without regard to case."
    }
  }
}"##;

/// Why a question about a kind has no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DescribeTrouble {
    /// This implementation reads one kind, and the question names another.
    UnknownKind,
    /// The answer exceeded the SDK's limits.
    Carrier,
}
impl fmt::Display for DescribeTrouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnknownKind => "this implementation does not read that kind",
            Self::Carrier => "the answer exceeds the limits",
        })
    }
}
impl std::error::Error for DescribeTrouble {}
impl From<CarrierError> for DescribeTrouble {
    fn from(_: CarrierError) -> Self {
        Self::Carrier
    }
}

fn schema(text: &str) -> Result<JsonValue, DescribeTrouble> {
    json::value(text.to_owned()).ok_or(DescribeTrouble::Carrier)
}

fn summary() -> Result<KindSummary, DescribeTrouble> {
    Ok(KindSummary::builder(KIND)
        .description("Requests to an MCP server or client. This draft carries out some of them. Private draft.")
        .supports(SUPPORTS)
        .build()?)
}

fn description() -> Result<KindDescription, DescribeTrouble> {
    let check = CheckDescription::new(
        "Reads the source data only. Starts nothing and contacts nothing.",
        false,
    )?;
    let pull = PullDescription::new(
        "Starts the command that the source names, or contacts its address, and lists the tools. Calls no tool. Reads no other list. The server may ask something meanwhile. Whether a person or a model is there to answer depends on the host.",
        true,
    )?;
    let invoke = InvokeDescription::new(
        "Starts the command that the source names, or contacts its address, and makes the bound request, such as a tool call. A source that describes a client works only in a host that a client has connected to, and any other host refuses it. Checks a successful tool's structuredContent against its outputSchema before selecting output when this invocation has already listed the tool under the same authorization for task negotiation or HTTP header correction. No extra listing is made. Without that schema, success does not establish that the tool met its advertised output contract. Checking the operation's output after projection can miss invalid tool data. Unless the host keeps a session, a program is started for each call and ended afterwards. Refuses whatever a binding names in requires, methods that MCP does not define, the tasks extension, tasks at a client and custom transports. Of URI Templates it refuses a list with a length and, after + or #, a value that holds an escape already.",
        true,
    )?;
    Ok(KindDescription::builder(
        KIND,
        "One operation is one MCP request, such as a tool call, under the revisions 2025-11-25 and 2026-07-28. Private draft.",
    )
    .supports(SUPPORTS)
    .check(check)
    .pull(pull)
    .invoke(invoke)
    .source_data(schema(SOURCE_SCHEMA)?)
    .binding_data(schema(BINDING_SCHEMA)?)
    .build()?)
}

/// Whether a document could hold this source. A proposal may still repeat a member name or hold an
/// unpaired surrogate, and `read_source` relies on neither occurring.
fn recordable(data: &JsonValue) -> bool {
    let source = json::object([("kind", json::quote(KIND)), ("data", data.text().into_owned())]);
    let document = json::object([
        ("openbindings", json::quote("0.2.0")),
        ("operations", json::object([])),
        ("sources", json::object([("mcp", source)])),
    ]);
    json::value(document)
        .and_then(|value| Document::from_json(value).validate().ok()?.conformant())
        .is_some()
}

fn check(request: &CheckSourceRequest) -> Result<CheckResult, DescribeTrouble> {
    if request.kind().as_str().as_deref() != Some(KIND) {
        return Err(DescribeTrouble::UnknownKind);
    }
    let data = request.data();
    // Valid data that this implementation cannot use is still valid data.
    let defined = !matches!(read_source(data.as_ref()), Err(BadData::Source | BadData::Binding));
    if data.as_ref().is_some_and(recordable) && defined {
        return Ok(CheckResult::Checked(SourceEntry::new(KIND, data)?));
    }
    let message = "The source data has a member or value that this kind does not define.";
    Ok(CheckResult::Rejected(CheckRejection::new(SOURCE_DATA, message, None)?))
}

impl<C> KindDescriptor for McpTools<C> {
    type Error = DescribeTrouble;
    type List<'a>
        = Ready<Result<Vec<KindSummary>, DescribeTrouble>>
    where
        Self: 'a;
    type Describe<'a>
        = Ready<Result<KindDescription, DescribeTrouble>>
    where
        Self: 'a;

    fn handle_list_kinds(&self, _control: CancellationToken) -> Self::List<'_> {
        ready(summary().map(|summary| vec![summary]))
    }

    fn handle_describe_kind(
        &self,
        request: DescribeKindRequest,
        _control: CancellationToken,
    ) -> Self::Describe<'_> {
        ready(if request.kind().as_str().as_deref() == Some(KIND) {
            description()
        } else {
            Err(DescribeTrouble::UnknownKind)
        })
    }
}

impl<C> SourceChecker for McpTools<C> {
    type Error = DescribeTrouble;
    type Check<'a>
        = Ready<Result<CheckResult, CheckFailure<DescribeTrouble>>>
    where
        Self: 'a;

    fn handle_check_source(
        &self,
        request: CheckSourceRequest,
        _control: CancellationToken,
    ) -> Self::Check<'_> {
        ready(check(&request).map_err(CheckFailure::Operational))
    }
}
