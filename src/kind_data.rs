//! Descriptor data schemas are independent JSON Schema resources.
use openbindings::{
    ExternalSchema, ExternalSchemas, JsonValue, PreparedSchema, ValueProblem, ValueProblemDetails,
};
use openbindings_json_schema_evaluator::{DefaultEvaluator, DefaultValidator};

pub(crate) fn prepare(schema: JsonValue) -> Result<PreparedSchema<DefaultValidator>, &'static str> {
    const BASE: &str = "urn:openbindings:kind-data";
    let resources = ExternalSchemas::new([ExternalSchema {
        uri: BASE.into(),
        document: schema,
    }])
    .map_err(|_| "cannot admit the kind's data schema")?;
    resources
        .prepare(BASE, &DefaultEvaluator::new())
        .map_err(|_| "cannot prepare the kind's data schema")
}

pub(crate) fn detail(problem: &ValueProblem) -> String {
    match &problem.details {
        Some(ValueProblemDetails::Required { member }) => format!(
            "required property {} is missing",
            crate::json::quoted(member)
        ),
        _ => problem.message.clone(),
    }
}
