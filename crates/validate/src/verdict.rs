//! The cheap verdict on values, as facts: whether a value is established to
//! fail its side's schema, and how many example values of a conformant
//! document are. Nothing is worded, placed or warned of here: ob's
//! `values::Side` words a full check.
use openbindings::{
    ConformantDocument, Example, ExternalSchemas, JsonValue, PreparationFailure, PreparedSchema,
    Schema, ValueOutcome,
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

/// How many example values of a conformant document fail their schemas. A
/// value with no verdict or an undefined result does not fail. Each side is
/// prepared once, and only when it has a value. `going_on` is asked before
/// each value, and its error ends the count.
pub fn failing_examples<E>(
    document: &ConformantDocument,
    mut going_on: impl FnMut() -> Result<(), E>,
) -> Result<usize, E> {
    let mut failing = 0;
    for operation in document.operations() {
        let examples = operation.examples().unwrap_or_default();
        let inputs: Vec<_> = examples.iter().filter_map(Example::input).collect();
        let outputs: Vec<_> = examples.iter().filter_map(Example::output).collect();
        for (is_input, values) in [(true, inputs), (false, outputs)] {
            if values.is_empty() {
                continue;
            }
            let schema = if is_input {
                operation.input()
            } else {
                operation.output()
            };
            going_on()?;
            let prepared = prepare(schema, &ExternalSchemas::default());
            for value in &values {
                going_on()?;
                failing += usize::from(fails(&prepared, value));
            }
        }
    }
    Ok(failing)
}
