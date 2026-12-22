//! The cheap verdict on values, as facts: whether a value is established to
//! fail its side's schema, and which example values of a conformant document
//! are. Nothing is worded, placed or warned of here. ob's `values::Side`
//! holds a [Prepared] side and words a full check; ob validate counts the
//! failing examples and warns of them.
use openbindings::{
    ConformantDocument, Example, ExternalSchemas, JsonValue, Operation, PreparationFailure,
    PreparedSchema, Schema, ValueOutcome,
};
use openbindings_json_schema_evaluator::{DefaultEvaluator, DefaultValidator};

/// One side of an operation, prepared once for all its values; `None` when
/// the operation states no schema there.
pub type Prepared = Option<Result<PreparedSchema<DefaultValidator>, PreparationFailure>>;

/// Prepare one side's schema under ob's limits, with `resources` for the
/// schemas it references but does not contain.
pub fn prepare(schema: Option<Schema>, resources: &ExternalSchemas) -> Prepared {
    schema.map(|schema| {
        schema.prepare_with_control(
            &DefaultEvaluator::new(),
            resources,
            &crate::document_limits::preparation(),
            &openbindings::NeverCancelled,
        )
    })
}

/// Whether the value is established to fail; the cheap check.
pub fn fails(prepared: &Prepared, value: &JsonValue) -> bool {
    matches!(prepared, Some(Ok(prepared))
        if matches!(prepared.evaluate(value), ValueOutcome::Fails { .. }))
}

/// Each example value of a conformant document that fails its schema, given
/// to `failing` with its operation, its example and its side (`input` or
/// `output`), in the SDK's order: operations by key, an operation's inputs
/// before its outputs. A value with no verdict or an undefined result does
/// not fail. Each side is prepared once, and only when it has a value.
pub fn each_failing_example(
    document: &ConformantDocument,
    mut failing: impl FnMut(&Operation, &Example, &'static str),
) {
    for operation in document.operations() {
        let examples = operation.examples().unwrap_or_default();
        let inputs: Vec<_> = (examples.iter())
            .filter_map(|example| Some((example, example.input()?)))
            .collect();
        let outputs: Vec<_> = (examples.iter())
            .filter_map(|example| Some((example, example.output()?)))
            .collect();
        for (side, values) in [("input", inputs), ("output", outputs)] {
            if values.is_empty() {
                continue;
            }
            let schema = if side == "input" {
                operation.input()
            } else {
                operation.output()
            };
            let prepared = prepare(schema, &ExternalSchemas::default());
            for (example, value) in values {
                if fails(&prepared, &value) {
                    failing(&operation, example, side);
                }
            }
        }
    }
}
