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
        self.line_for(document, self.finding.rule)
    }

    /// The finding's line, naming `rule`: one rule, or several that report
    /// the same thing at the same place.
    fn line_for(&self, document: &str, rule: &str) -> String {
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

/// A document's findings as ob counts them: a run of findings that differ
/// only in their rule, as when a document past an admission limit is
/// inconclusive under every rule for one reason, is one finding (e2e2-ci saw
/// fourteen identical lines, e2e3-ci fourteen identical JSON findings). The
/// report's rule evidence still gives each rule.
pub(crate) fn runs<'a>(shown: &'a [Shown<'a>]) -> impl Iterator<Item = &'a [Shown<'a>]> {
    let same = |a: &Shown<'_>, b: &Shown<'_>| {
        a.finding.status == b.finding.status
            && a.finding.code == b.finding.code
            && a.message == b.message
            && a.hint.as_ref().map(|h| &h.message) == b.hint.as_ref().map(|h| &h.message)
            && match (&a.place, &b.place) {
                (Some(x), Some(y)) => x.offset == y.offset && x.pointer == y.pointer,
                (None, None) => true,
                _ => false,
            }
    };
    shown.chunk_by(move |a, b| same(a, b))
}

/// The lines for a document's findings, with the hint each carries: one line
/// for each run, naming each of its rules, `OBI-01 to OBI-14` for
/// consecutive rules.
pub(crate) fn lines<'a>(
    shown: &'a [Shown<'a>],
    document: &str,
) -> Vec<(String, Option<&'a AliasHint>)> {
    runs(shown)
        .map(|run| {
            let rules: Vec<&str> = run.iter().map(|s| s.finding.rule).collect();
            (
                run[0].line_for(document, &rule_list(&rules)),
                run[0].hint.as_ref(),
            )
        })
        .collect()
}

/// The refusal of a text that is not a JSON object meeting OBI-01, in one
/// sentence for every command that needs one (e2e3-ci C7): its first
/// findings, a line for each run, and the command that lists them all.
/// `operand` is the document as a copyable command names it.
pub(crate) fn unreadable(loaded: &Loaded, operand: &str) -> String {
    let mut message = format!(
        "cannot read {} as an OpenBindings document",
        text::visible(&loaded.name)
    );
    let shown = shown(loaded);
    for (line, _) in lines(&shown, &loaded.name).into_iter().take(3) {
        message.push_str("\n  ");
        message.push_str(&line);
    }
    message.push_str(&format!("\nhint: ob validate {operand} lists the findings"));
    message
}

/// Rules as a list: a run of three or more consecutive rules as its ends.
fn rule_list(rules: &[&str]) -> String {
    let numbers: Option<Vec<u32>> = rules
        .iter()
        .map(|rule| rule.strip_prefix("OBI-")?.parse().ok())
        .collect();
    match numbers {
        Some(n) if n.len() >= 3 && n.windows(2).all(|w| w[0].checked_add(1) == Some(w[1])) => {
            format!("{} to {}", rules[0], rules[rules.len() - 1])
        }
        _ => rules.join(", "),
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
                .or_else(|| unadmitted(finding))
                .or_else(|| (finding.rule == "OBI-02").then(|| fixed_schema(finding, &[], None)))
                .unwrap_or_else(|| finding.message.clone()),
            hint: document.and_then(|document| alias_hint(finding, document)),
        })
        .collect()
}

/// A text the SDK could not admit as JSON. A syntax error says first, in
/// plain words, that the text is not JSON, then where the parser stopped
/// (e2e3-newcomer #35, F13). An admission limit reads in the words and
/// figures ob help documents gives (e2e3-ci C11): ob admits every document
/// under the SDK's default limits.
fn unadmitted(finding: &Finding) -> Option<String> {
    const SYNTAX: [&str; 13] = [
        "colon",
        "comma-or-close",
        "escape",
        "exponent",
        "fraction",
        "literal",
        "number",
        "object-key",
        "string-control",
        "trailing-token",
        "unicode-escape",
        "unterminated-string",
        "value",
    ];
    if finding.rule == "OBI-01" && SYNTAX.contains(&finding.code) {
        return Some(format!("the text is not JSON: {}", finding.message));
    }
    let limits = openbindings::JsonLimits::default();
    Some(match finding.code {
        "byte-limit" => format!(
            "the document exceeds the admission limit of {} MiB ({} bytes)",
            limits.max_bytes >> 20,
            grouped(limits.max_bytes)
        ),
        "node-limit" => format!(
            "the document exceeds the admission limit of {} JSON values",
            grouped(limits.max_nodes)
        ),
        "depth-limit" => format!(
            "the document nests deeper than the admission limit of {} levels",
            grouped(limits.max_depth)
        ),
        _ => return None,
    })
}

/// A count with its thousands grouped: 1,000,000.
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// The finding in the document's words, from the SDK's code, keyword and
/// facts and the value at its pointer; `None` keeps the SDK's message.
fn message(finding: &Finding, document: &Document) -> Option<String> {
    let pointer = finding.location.as_ref()?.pointer.as_ref()?;
    let at = segments(pointer)?;
    let found = document.value().at_pointer(pointer);
    let value = || found?.as_str();
    if finding.rule == "OBI-02" {
        return Some(fixed_schema(finding, &at, found));
    }
    match finding.code {
        // OBI-02 words the same absence through the schema's required.
        "missing-version" => Some(format!(
            "the document has no field {}, which declares its version",
            quoted("openbindings")
        )),
        "duplicate-operation-name" => Some(repeated_identifier(document, &at, value()?)),
        "unknown-operation" => Some(format!("{} is not a key in operations", quoted(value()?))),
        "unknown-source" => Some(format!("{} is not a key in sources", quoted(value()?))),
        "reference-target" => Some(format!("{} identifies no schema", quoted(value()?))),
        _ => None,
    }
}

/// An OBI-02 finding: the derived JSON Schema (§10) is the document's own,
/// so its parts have names. Where ob has no words for the keyword, the
/// finding names it and the schema.
fn fixed_schema(
    finding: &Finding,
    at: &[String],
    found: Option<openbindings::JsonRef<'_>>,
) -> String {
    let named = || subject(at).unwrap_or_else(|| "the value".to_owned());
    let fallback = || match finding.keyword {
        Some(keyword) => format!(
            "{} does not satisfy the derived JSON Schema's {keyword}",
            named()
        ),
        None => format!("{} does not satisfy the derived JSON Schema", named()),
    };
    let worded = match (finding.keyword, &finding.details) {
        (Some("additionalProperties"), _) => at.split_last().and_then(|(field, parent)| {
            Some(format!("{} has no field {}", part(parent)?, quoted(field)))
        }),
        (Some("type"), Some(ValueProblemDetails::Type { expected })) => {
            subject(at).map(|subject| format!("{subject} must be {}", types(expected)))
        }
        (Some("required"), Some(ValueProblemDetails::Required { member })) => {
            subject(at).map(|subject| format!("{subject} needs the field {}", quoted(member)))
        }
        // A map key: the schema's pattern for names, which OBI-04 states.
        (Some("pattern"), _) if part(at).is_some() => at.last().map(|key| {
            format!(
                "the key {} does not match the derived JSON Schema's pattern for names",
                quoted(key)
            )
        }),
        (Some("uniqueItems"), _) => found
            .and_then(repeat)
            .map(|item| format!("{} repeats {item}", named())),
        _ => None,
    };
    worded.unwrap_or_else(fallback)
}

/// The first item of an array that repeats an earlier one, as written. Two
/// strings compare by their text, other items by their tokens.
fn repeat(array: openbindings::JsonRef<'_>) -> Option<String> {
    let items: Vec<_> = array.elements()?.collect();
    let same = |a: &openbindings::JsonRef<'_>, b: &openbindings::JsonRef<'_>| match (
        a.as_str(),
        b.as_str(),
    ) {
        (Some(x), Some(y)) => x == y,
        _ => a.text() == b.text(),
    };
    items
        .iter()
        .enumerate()
        .find(|(index, item)| items[..*index].iter().any(|earlier| same(earlier, item)))
        .map(|(_, item)| match item.as_str() {
            Some(text) => quoted(text),
            None => item.text().to_owned(),
        })
}

/// OBI-05 at an alias: the operation whose key, or whose earlier alias, the
/// alias repeats.
fn repeated_identifier(document: &Document, at: &[String], alias: &str) -> String {
    let operations = document.value().get("operations").and_then(|o| o.members());
    let mut earlier = None;
    for operation in operations.into_iter().flatten() {
        let Some(key) = operation.name.as_str() else {
            continue;
        };
        if key == alias {
            return format!("{} is also the key of operation {key}", quoted(alias));
        }
        let aliases = operation.value.get("aliases").and_then(|a| a.elements());
        for (index, other) in aliases.into_iter().flatten().enumerate() {
            let here =
                at.len() == 4 && at[1] == key && at[3].parse::<usize>().is_ok_and(|i| i == index);
            if here {
                break;
            }
            if earlier.is_none() && other.as_str() == Some(alias) {
                earlier = Some(key.to_owned());
            }
        }
    }
    match earlier {
        Some(key) => format!("{} is also an alias of operation {key}", quoted(alias)),
        None => format!("{} identifies more than one operation", quoted(alias)),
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
