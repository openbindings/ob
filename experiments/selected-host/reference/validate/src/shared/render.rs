//! [SHARED] Conversions out of the native outcome, each made once at a host
//! edge, directly from the native values (never through JSON text): `text`
//! for the CLI, in `ob validate`'s line shapes, and `json` for HTTP, in the
//! shape of an `ob validate -F json` document entry without `document`.
use crate::{
    native::{Diagnostic, Judged, Part, Place, Validation},
    shared::Failure,
};
use openbindings::{Conformance, Evidence};
use serde_json::{Map, Value, json};

pub const UNSUPPORTED: &str = "ERR_UNSUPPORTED_VERSION";

/// ob's exit statuses (reference src/exit.rs) for an outcome; a host failure
/// is 2 ([`crate::shared::cli::FAILED`]).
pub fn exit_code(validation: &Validation) -> u8 {
    match validation {
        Validation::Judged(judged) => match judged.conclusion {
            Conformance::Conformant => 0,
            Conformance::NonConformant => 1,
            Conformance::Undetermined => 4,
        },
        Validation::Unsupported { .. } => 3,
    }
}

pub struct Printed {
    pub stdout: String,
    pub stderr: String,
}

/// The lines ob prints for one document: each finding, then the result.
pub fn text(validation: &Validation, name: &str) -> Printed {
    let judged = match validation {
        Validation::Judged(judged) => judged,
        Validation::Unsupported {
            declared,
            supported_line,
        } => {
            let failure = Failure::new(UNSUPPORTED, unsupported(name, declared, supported_line));
            return Printed {
                stdout: String::new(),
                stderr: error_line(&failure),
            };
        }
    };
    let mut stdout = String::new();
    for finding in &judged.findings {
        stdout.push_str(&finding_line(name, finding));
        stdout.push('\n');
    }
    for observation in &judged.observations {
        stdout.push_str(&observation_line(name, observation));
        stdout.push('\n');
    }
    let count = judged.findings.len() + judged.observations.len();
    stdout.push_str(&result_line(name, judged, count));
    stdout.push('\n');
    Printed {
        stdout,
        stderr: String::new(),
    }
}

pub fn error_line(failure: &Failure) -> String {
    format!("error: {} ({})\n", failure.message, failure.code)
}

pub fn failure_json(failure: &Failure) -> Value {
    json!({ "error": { "code": failure.code, "message": failure.message } })
}

pub fn json(validation: &Validation) -> Value {
    let judged = match validation {
        Validation::Judged(judged) => judged,
        Validation::Unsupported {
            declared,
            supported_line,
        } => {
            return json!({
                "conclusion": "not-checked",
                "error": {
                    "code": UNSUPPORTED,
                    "message": unsupported("the document", declared, supported_line),
                    "details": []
                }
            });
        }
    };
    let rules: Map<String, Value> = judged
        .evidence
        .iter()
        .map(|(rule, status)| ((*rule).to_owned(), evidence(*status).into()))
        .collect();
    let mut entry = Map::new();
    entry.insert(
        "specification".into(),
        json!({ "release": judged.release, "revision": short(judged.revision) }),
    );
    entry.insert("conclusion".into(), conclusion(judged.conclusion).into());
    entry.insert("rules".into(), Value::Object(rules));
    entry.insert(
        "findings".into(),
        judged.findings.iter().map(diagnostic_json).collect(),
    );
    if !judged.observations.is_empty() {
        entry.insert(
            "observations".into(),
            judged.observations.iter().map(diagnostic_json).collect(),
        );
    }
    entry.insert("findingsTruncated".into(), judged.findings_truncated.into());
    Value::Object(entry)
}

pub fn conclusion(conclusion: Conformance) -> &'static str {
    match conclusion {
        Conformance::Conformant => "conformant",
        Conformance::NonConformant => "non-conformant",
        Conformance::Undetermined => "undetermined",
    }
}

pub fn evidence(status: Evidence) -> &'static str {
    match status {
        Evidence::Met => "met",
        Evidence::Violated => "violated",
        Evidence::Inconclusive => "inconclusive",
        Evidence::NotApplicable => "not-applicable",
    }
}

/// The revision as ob names it: its first seven characters.
pub fn short(revision: &str) -> &str {
    revision.get(..7).unwrap_or(revision)
}

fn unsupported(name: &str, declared: &str, line: &str) -> String {
    format!(
        "{name} declares OpenBindings {declared}, outside the {line} line this host reads, so it is not checked"
    )
}

/// `<document>:<line>:<column>: <rules>: <message> (at <pointer>)`.
fn finding_line(name: &str, finding: &Diagnostic) -> String {
    let rules = rule_list(&finding.rules);
    match &finding.location {
        None => format!("{name}: {rules}: {}", finding.message),
        Some(at) => format!(
            "{name}:{}:{}: {rules}: {}{}",
            at.line,
            at.column,
            finding.message,
            pointer_suffix(at)
        ),
    }
}

fn observation_line(name: &str, observation: &Diagnostic) -> String {
    let status = if observation.status == Evidence::Inconclusive {
        "incomplete"
    } else {
        "contradiction"
    };
    let position = observation
        .location
        .as_ref()
        .map_or_else(String::new, |at| format!(":{}:{}", at.line, at.column));
    let pointer = observation
        .location
        .as_ref()
        .map_or_else(String::new, pointer_suffix);
    format!(
        "{name}{position}: {status} [{}] {}{pointer}",
        observation.code, observation.message
    )
}

/// ` (at <pointer>)`, the root shown as `/` as ob shows it.
fn pointer_suffix(at: &Place) -> String {
    match at.pointer.as_deref() {
        None => String::new(),
        Some("") => " (at /)".to_owned(),
        Some(pointer) => format!(" (at {pointer})"),
    }
}

/// Rules as ob lists them: three or more consecutive rules as their ends.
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

fn result_line(name: &str, judged: &Judged, count: usize) -> String {
    let applied = format!(
        "OpenBindings {}, revision {}",
        judged.release,
        short(judged.revision)
    );
    let findings = format!(
        "{count} finding{}{}",
        if count == 1 { "" } else { "s" },
        if judged.findings_truncated {
            ", more not shown"
        } else {
            ""
        }
    );
    let state = match judged.conclusion {
        Conformance::Conformant => "conformant".to_owned(),
        Conformance::NonConformant => format!("non-conformant, {findings}"),
        Conformance::Undetermined => format!("conformance undetermined, {findings}"),
    };
    format!("{name}: {state} ({applied})")
}

fn diagnostic_json(diagnostic: &Diagnostic) -> Value {
    let mut members = Map::new();
    if let Some(rule) = diagnostic.rules.first() {
        members.insert("rule".into(), (*rule).into());
    }
    members.insert("status".into(), evidence(diagnostic.status).into());
    members.insert("code".into(), diagnostic.code.into());
    if let Some(at) = &diagnostic.location {
        members.insert("location".into(), location_json(at));
    }
    members.insert("message".into(), diagnostic.message.clone().into());
    // Not in ob's entry: a run of several SDK findings keeps each of them.
    if diagnostic.parts.len() > 1 {
        members.insert(
            "parts".into(),
            diagnostic.parts.iter().map(part_json).collect(),
        );
    }
    Value::Object(members)
}

fn part_json(part: &Part) -> Value {
    let mut members = Map::new();
    members.insert("rule".into(), part.rule.into());
    members.insert("message".into(), part.message.clone().into());
    if let Some(keyword) = part.keyword {
        members.insert("keyword".into(), keyword.into());
    }
    if let Some(details) = part
        .details
        .as_ref()
        .and_then(|details| serde_json::to_value(details).ok())
    {
        members.insert("details".into(), details);
    }
    Value::Object(members)
}

fn location_json(at: &Place) -> Value {
    let mut members = Map::new();
    if let Some(pointer) = &at.pointer {
        members.insert("pointer".into(), pointer.clone().into());
    }
    members.insert("line".into(), at.line.into());
    members.insert("column".into(), at.column.into());
    members.insert("offset".into(), at.offset.into());
    Value::Object(members)
}
