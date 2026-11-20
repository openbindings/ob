use super::{Result, refused, trouble};
use crate::json::Json;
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
pub(super) fn report() -> Json {
    Json::Array(
        JOBS.iter()
            .map(|(id, role, contract)| {
                Json::Object(vec![
                    ("id", Json::string(*id)),
                    (
                        "description",
                        Json::string(format!(
                            "{role} 0.1.0 with Kind Descriptor 0.1.0.\n{}",
                            RULE.trim_end()
                        )),
                    ),
                    (
                        "acceptedInterfaces",
                        Json::Array(vec![Json::Exact(
                            openbindings::JsonValue::parse(contract).expect("embedded contract"),
                        )]),
                    ),
                ])
            })
            .collect(),
    )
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
    let mut warnings = Vec::new();
    for expected in required.operations() {
        // Admission matches precisely this key, including aliases on the provider only.
        let actual = document.resolve_operation(expected.key()).ok_or_else(|| {
            refused(format!(
                "cannot register for {job}: missing operation {}",
                expected.key()
            ))
        })?;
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
