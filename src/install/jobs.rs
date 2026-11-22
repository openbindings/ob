use super::{Result, refused, trouble};
use crate::{json::Json, text::visible};
use openbindings::{ConformantDocument, validate_document};
use openbindings_schema_comparison::{
    ComparisonContext, ComparisonLimits, Direction, Verdict, compare,
};

const RULE: &str = include_str!("rule.txt");
const JOBS: [(&str, &str, &str); 2] = [
    ("pull", "Source Puller", include_str!("contracts/pull.json")),
    (
        "invoke",
        "Binding Invoker",
        include_str!("contracts/invoke.json"),
    ),
];

pub(super) fn text() -> String {
    format!(
        "JOB      ACCEPTS\npull     Source Puller 0.1.0, with Kind Descriptor 0.1.0\ninvoke   Binding Invoker 0.1.0, with Kind Descriptor 0.1.0\n\nThe rule, the same for every job:\n{RULE}"
    )
}
/// The rule for a program to read: one line per part, "eligible: ...",
/// without the text output's columns and wrapping.
fn rule_prose() -> String {
    let mut parts: Vec<String> = Vec::new();
    for line in RULE.lines() {
        let words = line.split_whitespace().collect::<Vec<_>>().join(" ");
        match parts.last_mut() {
            Some(part) if line.starts_with("   ") => {
                part.push(' ');
                part.push_str(&words);
            }
            _ => {
                let (label, rest) = words.split_once(' ').unwrap_or((&words, ""));
                parts.push(format!("{label}: {rest}"));
            }
        }
    }
    parts.join("\n")
}
pub(super) fn report() -> Json {
    let rule = rule_prose();
    Json::Array(
        JOBS.iter()
            .map(|(id, role, contract)| {
                Json::Object(vec![
                    ("id", Json::string(*id)),
                    (
                        "description",
                        Json::string(format!(
                            "{role} 0.1.0, with Kind Descriptor 0.1.0's listKinds and \
                             describeKind; checkSource is optional. The rule, the same \
                             for every job:\n{rule}"
                        )),
                    ),
                    (
                        "acceptedInterfaces",
                        Json::Array(vec![Json::Indented(
                            openbindings::JsonValue::parse(contract).expect("embedded contract"),
                        )]),
                    ),
                ])
            })
            .collect(),
    )
}

/// Refuse a delegate ob could never call for `job`: one whose operation that
/// exchanges a stream of frames (Binding Invoker's invokeBinding: an open
/// frame, then input frames and a close) is bound only through kinds ob
/// knows carry one value each way per call, so even a call with no input
/// is two values too many for them. A binding through a kind ob cannot
/// judge, such as another delegate's, is not refused. Registering calls
/// nothing: this reads the OBI and ob's own built-in support.
pub(super) fn carriage(document: &ConformantDocument, job: &str) -> Result<()> {
    use openbindings_invocation::INVOKE_BINDING;
    if job != "invoke" {
        return Ok(());
    }
    let Some(operation) = document.resolve_operation(INVOKE_BINDING) else {
        return Ok(());
    };
    let builtins = crate::kinds::registry();
    let bindings = operation.bindings();
    if bindings.is_empty()
        || !bindings
            .iter()
            .all(|b| builtins.carries_one_value(b.source().kind()))
    {
        return Ok(());
    }
    let key = visible(operation.key());
    let named = if operation.key() == INVOKE_BINDING {
        key.into_owned()
    } else {
        format!("{key} ({INVOKE_BINDING})")
    };
    let keys = bindings
        .iter()
        .map(|b| visible(b.key()).into_owned())
        .collect::<Vec<_>>();
    let mut kinds: Vec<String> = Vec::new();
    for b in &bindings {
        let kind = visible(b.source().kind()).into_owned();
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    let (binding, verb, carries) = match (keys.len(), kinds.len()) {
        (1, _) => ("binding", "uses", "carries"),
        (_, 1) => ("bindings", "use", "carries"),
        _ => ("bindings", "use", "carry"),
    };
    Err(refused(format!(
        "cannot register for invoke: {named} exchanges a stream of frames, but its {binding} {} \
         {verb} {}, which {carries} one value each way per call",
        and(&keys),
        and(&kinds)
    )))
}
/// Names joined as prose: `a`, `a and b`, `a, b and c`.
fn and(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

pub(super) fn admit(document: &ConformantDocument, job: &str) -> Result<Vec<String>> {
    let (_, _, contract) = JOBS
        .iter()
        .find(|(id, _, _)| *id == job)
        .ok_or_else(|| trouble("unknown delegate job"))?;
    let required = validate_document(contract.as_bytes())
        .ok()
        .and_then(|v| v.conformant())
        .ok_or_else(|| trouble("the built-in delegate job interface is invalid"))?;
    let target = ComparisonContext::new(required.value().to_owned());
    let candidate = ComparisonContext::new(document.value().to_owned());
    // Admission matches precisely each key, including aliases on the
    // provider only, and names every one the OBI lacks.
    let missing = required
        .operations()
        .into_iter()
        .filter(|expected| document.resolve_operation(expected.key()).is_none())
        .map(|expected| expected.key().to_owned())
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        let noun = if missing.len() == 1 {
            "operation"
        } else {
            "operations"
        };
        return Err(refused(format!(
            "cannot register for {job}: missing {noun} {}",
            and(&missing)
        )));
    }
    let mut warnings = Vec::new();
    for expected in required.operations() {
        let Some(actual) = document.resolve_operation(expected.key()) else {
            continue;
        };
        for (direction, left, right) in [
            (Direction::Input, expected.input(), actual.input()),
            (Direction::Output, expected.output(), actual.output()),
        ] {
            let slot = if direction == Direction::Input {
                "input"
            } else {
                "output"
            };
            let verdict = match (left, right) {
                (Some(left), Some(right)) => compare(
                    direction,
                    &target.schema(left.json()),
                    &candidate.schema(right.json()),
                    &ComparisonLimits::default(),
                )
                .map_or(Verdict::Indeterminate, |c| c.verdict()),
                (None, None) => continue,
                _ => Verdict::Indeterminate,
            };
            match verdict {
                Verdict::Incompatible => return Err(refused(format!("cannot register for {job}: the {slot} of {} is incompatible", expected.key()))),
                Verdict::Indeterminate => warnings.push(format!("could not establish compatibility of the {slot} of {} for {job}; accepting the delegate's correspondence claim", expected.key())),
                Verdict::Compatible => (),
            }
        }
    }
    Ok(warnings)
}
