//! Document findings as ob prints them (spine, R7): in document order, located
//! by line and character column, in the document's words where the SDK's
//! structured facts give them, and with the alias hint for OBI-06 and OBI-08.
use crate::{json::quoted, obi::Loaded, text};
use openbindings::{Document, Finding, Pointer, SourceLocation, ValueProblemDetails};

/// A location as ob shows it: the SDK's pointer, line and byte offset, with
/// the column counted in characters of the text the location refers to.
pub(crate) struct Place {
    pub(crate) pointer: Option<Pointer>,
    pub(crate) line: usize,
    pub(crate) column: usize,
    pub(crate) offset: usize,
}

impl Place {
    pub(crate) fn new(text: &[u8], at: &SourceLocation) -> Self {
        Self::with_columns(text, at, &mut text::Columns::default())
    }

    fn with_columns(text: &[u8], at: &SourceLocation, columns: &mut text::Columns) -> Self {
        Self {
            pointer: at.pointer.clone(),
            line: at.line,
            column: columns.column(text, at),
            offset: at.byte_offset,
        }
    }
}

pub(crate) struct Shown<'a> {
    pub(crate) finding: &'a Finding,
    pub(crate) place: Option<Place>,
    pub(crate) message: String,
    pub(crate) hint: Option<AliasHint>,
}

pub(crate) struct AliasHint {
    pub(crate) operation: String,
    pub(crate) message: String,
}

impl Shown<'_> {
    /// `<document>:<line>:<column>: <rule>: <message> (at <pointer>)`.
    pub(crate) fn line(&self, document: &str) -> String {
        let rule = self.finding.rule;
        let Some(place) = &self.place else {
            return format!("{document}: {rule}: {}", self.message);
        };
        let mut line = format!(
            "{document}:{}:{}: {rule}: {}",
            place.line, place.column, self.message
        );
        if let Some(pointer) = &place.pointer {
            line.push_str(&format!(" (at {})", text::at(pointer)));
        }
        line
    }
}

/// The report's findings, in document order.
pub(crate) fn shown(loaded: &Loaded) -> Vec<Shown<'_>> {
    let document = loaded.validation.document();
    let mut findings: Vec<_> = loaded.validation.report().findings.iter().collect();
    findings.sort_by_key(|f| {
        (
            f.location.as_ref().map_or(usize::MAX, |p| p.byte_offset),
            f.rule,
        )
    });
    let mut columns = text::Columns::default();
    findings
        .into_iter()
        .map(|finding| Shown {
            finding,
            place: finding
                .location
                .as_ref()
                .map(|at| Place::with_columns(&loaded.text, at, &mut columns)),
            message: document
                .and_then(|document| message(finding, document))
                .unwrap_or_else(|| finding.message.clone()),
            hint: document.and_then(|document| alias_hint(finding, document)),
        })
        .collect()
}

/// The finding in the document's words, from the SDK's code, keyword and
/// facts and the value at its pointer; `None` keeps the SDK's message.
fn message(finding: &Finding, document: &Document) -> Option<String> {
    let pointer = finding.location.as_ref()?.pointer.as_ref()?;
    let at = segments(pointer)?;
    let value = || document.value().at_pointer(pointer)?.as_str();
    // OBI-02's fixed schema is the document's own; its parts have names.
    let keyword = finding.keyword.filter(|_| finding.rule == "OBI-02");
    match (finding.code, keyword, &finding.details) {
        ("schema-mismatch", Some("additionalProperties"), _) => {
            let (field, parent) = at.split_last()?;
            Some(format!("{} has no field {}", part(parent)?, quoted(field)))
        }
        ("schema-mismatch", Some("type"), Some(ValueProblemDetails::Type { expected })) => {
            Some(format!("{} must be {}", subject(&at)?, types(expected)))
        }
        ("schema-mismatch", Some("required"), Some(ValueProblemDetails::Required { member })) => {
            Some(format!(
                "{} needs the field {}",
                subject(&at)?,
                quoted(member)
            ))
        }
        ("unknown-operation", ..) => {
            Some(format!("{} is not a key in operations", quoted(value()?)))
        }
        ("unknown-source", ..) => Some(format!("{} is not a key in sources", quoted(value()?))),
        ("reference-target", ..) => Some(format!("{} identifies no schema", quoted(value()?))),
        _ => None,
    }
}

/// For a binding or dependency that names its operation by an alias, the key
/// that alias identifies (spine, R3 and choice 31).
fn alias_hint(finding: &Finding, document: &Document) -> Option<AliasHint> {
    let parts = match (finding.rule, finding.code) {
        ("OBI-06", "unknown-operation") => "bindings",
        ("OBI-08", "unknown-operation") => "dependencies",
        _ => return None,
    };
    let pointer = finding.location.as_ref()?.pointer.as_ref()?;
    let alias = document.value().at_pointer(pointer)?.as_str()?;
    let mut keys = document
        .value()
        .get("operations")?
        .members()?
        .filter(|operation| {
            operation
                .value
                .get("aliases")
                .and_then(|aliases| aliases.elements())
                .is_some_and(|mut aliases| aliases.any(|a| a.as_str() == Some(alias)))
        })
        .filter_map(|operation| operation.name.as_str());
    let key = keys.next()?;
    if keys.next().is_some() {
        return None;
    }
    Some(AliasHint {
        operation: key.to_owned(),
        message: format!(
            "{} is an alias of {}; {parts} name operations by key",
            text::visible(alias),
            text::visible(key)
        ),
    })
}

/// A pointer's decoded segments, or `None` through an unpaired surrogate.
fn segments(pointer: &Pointer) -> Option<Vec<String>> {
    let text = pointer.as_str()?;
    Some(
        text.split('/')
            .skip(1)
            .map(|s| s.replace("~1", "/").replace("~0", "~"))
            .collect(),
    )
}

/// The part of the document a pointer names, in the specification's words.
fn part(at: &[String]) -> Option<&'static str> {
    match at {
        [] => Some("the document"),
        [map, _] => match map.as_str() {
            "operations" => Some("an operation"),
            "sources" => Some("a source"),
            "bindings" => Some("a binding"),
            "dependencies" => Some("a dependency"),
            _ => None,
        },
        [operations, _, examples, _] if operations == "operations" && examples == "examples" => {
            Some("an example")
        }
        _ => None,
    }
}

/// A part, or a field of one.
fn subject(at: &[String]) -> Option<String> {
    if let Some(part) = part(at) {
        return Some(part.to_owned());
    }
    let (field, parent) = at.split_last()?;
    Some(format!("{}'s field {}", part(parent)?, quoted(field)))
}

/// JSON Schema type names as a phrase: "an object", "a string or null".
pub(crate) fn types(expected: &[String]) -> String {
    expected
        .iter()
        .map(|name| match name.as_str() {
            "object" => "an object".to_owned(),
            "array" => "an array".to_owned(),
            "string" => "a string".to_owned(),
            "integer" => "an integer".to_owned(),
            "number" => "a number".to_owned(),
            "boolean" => "a boolean".to_owned(),
            "null" => "null".to_owned(),
            other => quoted(other),
        })
        .collect::<Vec<_>>()
        .join(" or ")
}
