//! A tool's structured success value, before any binding selects from it.
//! An invocation keeps only what it learned about that tool during its own lookup.
//! There is no discovery, persistent cache or external reference acquisition here.
use crate::Revision;
use openbindings::{
    ExternalSchema, ExternalSchemas, JsonObject, JsonValue, PreparationLimits, ValueOutcome,
    WorkControl,
};
use openbindings_json_schema_evaluator::{DefaultEvaluator, Limits};
use std::collections::BTreeSet;

pub(crate) use mcp_protocol::output::{OutputSchema, Problem};

// An embedded tool schema has no retrieval URI. Supply a private origin for
// local fragments, never an address an absolute reference in the schema can
// already name. An explicit $id remains authoritative. URI schemes are ASCII
// case-insensitive and may contain no escapes. Inspect decoded string values,
// including those inside extension schemas, without recursing on JSON depth.
// A fresh query keeps relative paths such as "." from naming this root too.
// Only an empty reference or fragment inherits that query (RFC 3986 §5.2).
// A literal '?' is reserved, so URI normalization cannot add one from %3F.
fn origin(schema: &JsonValue, control: &dyn WorkControl) -> Result<String, Problem> {
    fn unused(used: BTreeSet<usize>) -> usize {
        let mut n = 1;
        while used.contains(&n) {
            n += 1;
        }
        n
    }
    let mut schemes = BTreeSet::new();
    let mut queries = BTreeSet::new();
    let mut stack = vec![schema.view()];
    while let Some(value) = stack.pop() {
        control.check().map_err(|_| Problem::Unchecked)?;
        if let Some(members) = value.members() {
            stack.extend(members.map(|member| member.value));
        } else if let Some(elements) = value.elements() {
            stack.extend(elements);
        } else if let Some(text) = value.as_str() {
            if let Some((scheme, _)) = text.split_once(':')
                && scheme.get(..3).is_some_and(|prefix| prefix.eq_ignore_ascii_case("mcp"))
                && let Ok(n) = scheme[3..].parse::<usize>()
            {
                schemes.insert(n);
            }
            if let Some((_, query)) = text.split_once('?') {
                queries.insert(query.bytes().take_while(|byte| *byte == b'?').count());
            }
        }
    }
    Ok(format!("mcp{}:?{}", unused(schemes), "?".repeat(unused(queries))))
}

pub(crate) trait Check {
    fn check(
        &self,
        result: &JsonObject,
        revision: Revision,
        control: &dyn WorkControl,
    ) -> Result<(), Problem>;
}
impl Check for OutputSchema {
    fn check(
        &self,
        result: &JsonObject,
        revision: Revision,
        control: &dyn WorkControl,
    ) -> Result<(), Problem> {
        self.check_with(
            result,
            revision,
            || control.check().map_err(|_| Problem::Unchecked),
            |schema, value| {
                // A standalone schema resource. Keep its dialect, identifiers and exact numbers.
                // Use the SDK's suggested cooperative work ceiling per phase in addition to its
                // storage limits. Exhaustion is not proof that the tool returned a wrong value.
                let base = origin(schema, control)?;
                const WORK: usize = 250_000_000;
                let mut limits = PreparationLimits::default();
                limits.max_sdk_work_units = Some(WORK);
                let mut evaluation = Limits::default();
                evaluation.evaluation_sdk_work_units = Some(WORK);
                let evaluator = DefaultEvaluator::with_limits(evaluation);
                let resource = ExternalSchema { uri: base.clone(), document: schema.clone() };
                let resources = ExternalSchemas::new_with_limits([resource], &limits, control)
                    .map_err(|_| Problem::Unchecked)?;
                let prepared = resources
                    .prepare_with_control(&base, &evaluator, &limits, control)
                    .map_err(|_| Problem::Unchecked)?;
                match prepared.evaluate_with_control(value, control) {
                    ValueOutcome::Satisfies => Ok(()),
                    ValueOutcome::Fails { .. } => Err(Problem::Mismatch),
                    ValueOutcome::Undefined { .. } | ValueOutcome::NoVerdict { .. } => {
                        Err(Problem::Unchecked)
                    }
                }
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Deviation,
        decode::{Reading, read_checked_answer},
        request::{Bound, read_request},
    };
    use openbindings::NeverCancelled;
    use openbindings_invocation::CancellationToken;
    fn json(text: &str) -> JsonValue {
        JsonValue::parse(text).unwrap()
    }
    fn check(tool: &str, payload: &str, revision: Revision) -> Result<(), Problem> {
        let object = json(payload).as_object().unwrap();
        OutputSchema::from_tool(&json(tool)).check(&object, revision, &NeverCancelled)
    }
    const TOOL: &str = r#"{"outputSchema":{"type":"object","properties":{"id":{"const":18446744073709551617}},"required":["id"],"additionalProperties":false}}"#;
    const VALID: &str = r#"{"structuredContent":{"id":18446744073709551617}}"#;

    #[test]
    fn both_revisions_check_whole_exact_value_without_rewriting() {
        for revision in Revision::ALL {
            assert_eq!(check(TOOL, VALID, revision), Ok(()));
            for bad in [
                r#"{"structuredContent":{"id":18446744073709551616}}"#,
                r#"{"structuredContent":{"id":18446744073709551617,"hidden":true}}"#,
            ] {
                assert_eq!(check(TOOL, bad, revision), Err(Problem::Mismatch));
            }
            assert_eq!(check(TOOL, "{}", revision), Err(Problem::Missing));
            assert_eq!(check("{}", "{}", revision), Ok(()));
            assert_eq!(
                check(r#"{"outputSchema":{"$ref":"urn:missing"}}"#, VALID, revision),
                Err(Problem::Unchecked)
            );
            assert_eq!(
                check(r#"{"outputSchema":{},"outputSchema":{}}"#, VALID, revision),
                Err(Problem::Unchecked)
            );
            assert_eq!(
                check(TOOL, r#"{"structuredContent":{},"structuredContent":{}}"#, revision),
                Err(Problem::Shape)
            );
        }
    }
    #[test]
    fn schema_dialect_local_reference_and_present_null() {
        let null = r#"{"structuredContent":null}"#;
        let tool = r##"{"outputSchema":{"$defs":{"zero":{"type":"null"}},"$ref":"#/$defs/zero"}}"##;
        assert_eq!(check(tool, null, Revision::Modern2026), Ok(()));
        assert_eq!(check(tool, null, Revision::Legacy2025), Err(Problem::Shape));
        assert_eq!(check(tool, "{}", Revision::Modern2026), Err(Problem::Missing));
        let old = r##"{"outputSchema":{"$schema":"http://json-schema.org/draft-07/schema#","type":"object","properties":{"items":{"items":[{"type":"string"}]}}}}"##;
        assert_eq!(
            check(old, r#"{"structuredContent":{"items":["ok"]}}"#, Revision::Legacy2025),
            Ok(())
        );
        assert_eq!(
            check(old, r#"{"structuredContent":{"items":[5]}}"#, Revision::Legacy2025),
            Err(Problem::Mismatch)
        );
    }
    #[test]
    fn missing_selection_preserves_the_named_failure_despite_a_schema_problem() {
        let binding = json(r#"{"tool":"x","input":"none","output":{"member":"n"}}"#);
        let Bound::Request(request) = read_request(Some(&binding)).unwrap() else { panic!() };
        for revision in Revision::ALL {
            let result = json(r#"{"content":[],"structuredContent":{"other":1}}"#);
            let mut checked = false;
            let answer = read_checked_answer(&request, &result, revision, Deviation::None, |_| {
                checked = true;
                Err(())
            });
            assert!(checked);
            assert!(matches!(answer, Reading::Mismatch(_)));
        }
    }
    #[test]
    fn an_authored_absolute_reference_needs_a_real_identity() {
        let value = r#"{"structuredContent":true}"#;
        for address in [
            "urn:openbindings:mcp:tool-output",
            "MCP0:",
            "mcp1:",
            r"\u006dcp1:??",
            ".",
            "??",
            "mcp1:??",
        ] {
            let tool =
                r##"{"outputSchema":{"$defs":{"n":{"const":true}},"$ref":"ADDRESS#/$defs/n"}}"##
                    .replace("ADDRESS", address);
            assert_eq!(
                check(&tool, value, Revision::Modern2026),
                Err(Problem::Unchecked),
                "{address}"
            );
        }
        let tool = r##"{"outputSchema":{"$id":"urn:openbindings:mcp:tool-output","$defs":{"n":{"const":true}},"$ref":"urn:openbindings:mcp:tool-output#/$defs/n"}}"##;
        assert_eq!(check(tool, value, Revision::Modern2026), Ok(()));
        let unsupported =
            r#"{"outputSchema":{"$schema":"urn:mcp:unknown-dialect","type":"integer"}}"#;
        assert_eq!(check(unsupported, value, Revision::Modern2026), Err(Problem::Unchecked));
        assert_eq!(
            check(r#"{"outputSchema":true}"#, value, Revision::Modern2026),
            Err(Problem::Unchecked)
        );
    }
    #[test]
    fn the_schema_is_detached_from_its_listing_and_exact() {
        let page = json(r#"{"tools":[{"name":"other"},{"outputSchema":{"const":1.2300e5}}]}"#);
        let tool = page.at("/tools/1").unwrap().to_owned();
        let OutputSchema::Declared(schema) = OutputSchema::from_tool(&tool) else { panic!() };
        assert_eq!(schema.original_source().as_ref(), br#"{"const":1.2300e5}"#);
    }
    #[test]
    fn cancellation_does_not_judge_the_value() {
        let control = CancellationToken::new();
        control.cancel();
        let schema = OutputSchema::from_tool(&json(TOOL));
        let result = json(VALID).as_object().unwrap();
        let missing = json("{}").as_object().unwrap();
        assert_eq!(schema.check(&missing, Revision::Modern2026, &control), Err(Problem::Unchecked));
        assert_eq!(schema.check(&result, Revision::Modern2026, &control), Err(Problem::Unchecked));
    }
    #[test]
    fn errors_including_deliberate_output_and_intermediate_rounds_skip_the_success_check() {
        let binding = json(
            r#"{"request":"tools/call","params":{"name":"x"},"input":"none","output":{"from":""},"toolErrors":"output"}"#,
        );
        let Bound::Request(mut request) = read_request(Some(&binding)).unwrap() else { panic!() };
        let error = json(r#"{"content":[],"isError":true}"#);
        for revision in Revision::ALL {
            request.tool_errors_are_output = true;
            assert!(matches!(
                read_checked_answer(&request, &error, revision, Deviation::None, |_| panic!()),
                Reading::Success(Some(_))
            ));
            request.tool_errors_are_output = false;
            assert!(matches!(
                read_checked_answer(&request, &error, revision, Deviation::None, |_| panic!()),
                Reading::ToolError(_)
            ));
        }
        let interim = json(r#"{"resultType":"input_required","requestState":"next"}"#);
        assert!(matches!(
            read_checked_answer(
                &request,
                &interim,
                Revision::Modern2026,
                Deviation::None,
                |_| panic!()
            ),
            Reading::Interim { .. }
        ));
    }
}
