//! MCP structuredContent checks before projection. The host supplies the schema evaluator.
use crate::{JsonKind, JsonObject, JsonValue, Revision};
use std::fmt;
#[derive(Clone, Debug, Default)]
pub enum OutputSchema {
    #[default]
    Absent,
    Declared(JsonValue),
    Unreadable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Missing,
    Shape,
    Mismatch,
    Unchecked,
}
impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => "the tool declared an outputSchema but returned no structuredContent",
            Self::Shape => "the tool returned invalid structuredContent for this MCP revision",
            Self::Mismatch => "the tool's structuredContent does not satisfy its advertised outputSchema",
            Self::Unchecked => "the tool's structuredContent could not be checked against its advertised outputSchema",
        })
    }
}
impl std::error::Error for Problem {}
impl OutputSchema {
    pub fn from_tool(tool: &JsonValue) -> Self {
        match tool.as_object().and_then(|o| o.member("outputSchema")) {
            Ok(None) => Self::Absent,
            // A subtree shares its whole source. Detach the exact token here so a
            // long-running task holds neither other tools nor the listing envelope.
            Ok(Some(schema)) if schema.kind() == JsonKind::Object => {
                JsonValue::parse(schema.bytes()).map_or(Self::Unreadable, Self::Declared)
            }
            _ => Self::Unreadable,
        }
    }

    /// Check availability, shape and the host's verdict on the whole value.
    /// A host may stop work before reading untrusted content. Never equate an
    /// unavailable evaluator or an interrupted check with a schema mismatch.
    pub fn check_with(
        &self,
        result: &JsonObject,
        revision: Revision,
        continuing: impl FnOnce() -> Result<(), Problem>,
        evaluate: impl FnOnce(&JsonValue, &JsonValue) -> Result<(), Problem>,
    ) -> Result<(), Problem> {
        let schema = match self {
            Self::Absent => return Ok(()),
            Self::Unreadable => return Err(Problem::Unchecked),
            Self::Declared(schema) => schema,
        };
        continuing()?;
        let value = result
            .member("structuredContent")
            .map_err(|_| Problem::Shape)?
            .ok_or(Problem::Missing)?;
        if revision == Revision::Legacy2025 && value.kind() != JsonKind::Object {
            return Err(Problem::Shape);
        }

        evaluate(schema, &value)
    }
}
