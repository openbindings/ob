//! The cheap verdict on values, as facts: whether a value is established to
//! fail its side's schema, and how many example values of a conformant
//! document are. Nothing is worded, placed or warned of here: ob's
//! `values::Side` words a full check.
use openbindings::{
    ConformantDocument, Example, ExternalSchemas, JsonValue, Operation, PreparationFailure,
    PreparationFailureKind, PreparedSchema, Schema, ValueOutcome,
};
use openbindings_json_schema_evaluator::{DefaultEvaluator, DefaultValidator, Limits};

/// One side of an operation, prepared once for all its values; `None` when
/// the operation states no schema there.
pub type Prepared = Option<Result<PreparedSchema<DefaultValidator>, PreparationFailure>>;

/// Prepare one side's schema under ob's limits, with `resources` for the
/// schemas it references but does not contain. Preparing it, and then judging
/// each value, may take `work` units ([crate::document_limits::value_work]).
pub fn prepare(schema: Option<Schema>, resources: &ExternalSchemas, work: usize) -> Prepared {
    let mut limits = Limits::default();
    limits.evaluation_sdk_work_units = Some(work);
    let mut preparation = crate::document_limits::preparation();
    preparation.max_sdk_work_units = Some(work);
    schema.map(|schema| {
        schema.prepare_with_control(
            &DefaultEvaluator::with_limits(limits),
            resources,
            &preparation,
            &openbindings::NeverCancelled,
        )
    })
}

/// Whether the value is established to fail; the cheap check.
pub fn fails(prepared: &Prepared, value: &JsonValue) -> bool {
    matches!(prepared, Some(Ok(prepared))
        if matches!(prepared.evaluate(value), ValueOutcome::Fails { .. }))
}

/// How many example values `operations` have.
pub fn example_values(operations: &[Operation]) -> usize {
    (operations.iter())
        .flat_map(|operation| operation.examples().unwrap_or_default())
        .map(|example| {
            usize::from(example.input().is_some()) + usize::from(example.output().is_some())
        })
        .sum()
}

/// What the cheap check of a document's example values came to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Examples {
    /// Values established to fail their schemas.
    pub failing: usize,
    /// Values with no verdict because the work of `failing_examples` ran out.
    pub out_of_work: usize,
}

/// Whether the limit on the work, and nothing else, kept the value without a
/// verdict.
fn out_of_work(prepared: &Prepared, outcome: Option<&ValueOutcome>) -> bool {
    match (prepared, outcome) {
        (Some(Err(failure)), _) => matches!(&failure.kind,
            PreparationFailureKind::LimitExceeded { resource }
                if resource == "preparation-sdk-work-units"),
        (_, Some(ValueOutcome::NoVerdict { detail })) => detail.code == "evaluation-work-limit",
        _ => false,
    }
}

/// How many example values of a conformant document fail their schemas, and
/// how many `work` units ([crate::document_limits::value_work]) for each did
/// not settle. A value with no verdict or an undefined result does not fail.
/// Each side is prepared once, and only when it has a value. `going_on` is
/// asked before each value, and its error ends the count.
pub fn failing_examples<E>(
    document: &ConformantDocument,
    work: usize,
    mut going_on: impl FnMut() -> Result<(), E>,
) -> Result<Examples, E> {
    let mut found = Examples::default();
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
            let prepared = prepare(schema, &ExternalSchemas::default(), work);
            for value in &values {
                going_on()?;
                let outcome = match &prepared {
                    Some(Ok(prepared)) => Some(prepared.evaluate(value)),
                    _ => None,
                };
                found.failing += usize::from(matches!(outcome, Some(ValueOutcome::Fails { .. })));
                found.out_of_work += usize::from(out_of_work(&prepared, outcome.as_ref()));
            }
        }
    }
    Ok(found)
}
