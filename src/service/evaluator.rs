//! The SDK withholds a rejected output at the operation boundary. Word
//! its enum, type and const problems and choose the closest alternative while the value is
//! available. Retain only the display facts for the failed output.
use crate::{json::quoted, kinds::field_display, output};
use openbindings::{
    Detail, EvaluationRequest, JsonRef, JsonValue, Operation, PreparationFailure,
    PreparationLimits, SchemaEvaluator, SchemaOrigin, SchemaRoot, SchemaValidator, ValueOutcome,
    ValueProblem, ValueProblemDetails, WorkControl,
};
use openbindings_json_schema_evaluator::{DefaultEvaluator, DefaultValidator};

use std::{cell::Cell, rc::Rc};

pub(super) type OutputProblems = Rc<Cell<Option<crate::values::Outcome>>>;

pub(super) struct Evaluator {
    problems: OutputProblems,
    output: Option<SchemaOrigin>,
}

impl Evaluator {
    pub fn new(op: &Operation, problems: OutputProblems) -> Self {
        Self {
            problems,
            output: op.output().map(|schema| schema.location()),
        }
    }
}

impl SchemaEvaluator for Evaluator {
    type Validator = Validator;
    fn prepare(
        &self,
        request: EvaluationRequest<'_>,
        limits: &PreparationLimits,
        control: &dyn WorkControl,
    ) -> Result<Validator, PreparationFailure> {
        let output = match request.root {
            SchemaRoot::Contained(schema) if Some(schema.location()) == self.output => Some((
                schema.document().clone(),
                schema.location().pointer,
                self.problems.clone(),
            )),
            _ => None,
        };
        Ok(Validator {
            inner: DefaultEvaluator::new().prepare(request, limits, control)?,
            output,
        })
    }
}

pub(super) struct Validator {
    inner: DefaultValidator,
    output: Option<(
        openbindings::ConformantDocument,
        openbindings::Pointer,
        OutputProblems,
    )>,
}

impl SchemaValidator for Validator {
    fn retained_bytes(&self) -> Option<usize> {
        self.inner.retained_bytes()
    }
    fn evaluate(
        &self,
        value: &JsonValue,
        detail: Detail,
        control: &dyn WorkControl,
    ) -> ValueOutcome {
        let mut result = self.inner.evaluate(value, detail, control);
        if let Some((document, root, display)) = &self.output
            && let ValueOutcome::Fails { problems, .. } = &mut result
        {
            let show = std::cell::OnceCell::new();
            describe_values(problems, value, &|s| show.get_or_init(field_display)(s));
            display.set(Some(crate::values::judged_output(
                &result,
                Some(value),
                document,
                Some(root),
            )));
        }
        result
    }
}

fn describe_values(
    problems: &mut [ValueProblem],
    value: &JsonValue,
    show: &impl Fn(&str) -> String,
) {
    for problem in problems {
        if let Some(ValueProblemDetails::Alternatives { problems }) = &mut problem.details {
            for branch in problems {
                describe_values(branch, value, show);
            }
        } else if matches!(problem.code.as_str(), "type" | "const")
            && let Some(at) = value.at_pointer(&problem.instance)
            && let Some(message) = crate::values::described(problem, display_value(at, show), None)
        {
            problem.message = message;
        } else if problem.code == "enum"
            && let Some(at) = value.at_pointer(&problem.instance)
        {
            let actual = display_value(at, show);
            problem.message = match &problem.details {
                Some(ValueProblemDetails::Enum { choices }) => {
                    let (shown, left) = output::shown_items(choices);
                    let mut choices: Vec<_> = shown
                        .iter()
                        .map(|token| {
                            JsonValue::parse(token).map_or_else(
                                |_| show(token),
                                |choice| display_value(choice.view(), show),
                            )
                        })
                        .collect();
                    if left != 0 {
                        choices.push(format!("and {left} more"));
                    }
                    format!("{actual} is not one of {}", choices.join(", "))
                }
                _ => format!("{actual} is not one of the allowed values"),
            };
        }
    }
}

/// Mask decoded strings, including member names and strings nested in a
/// compound value. Unusual JSON escapes must not disclose a credential.
fn display_value(value: JsonRef<'_>, show: &impl Fn(&str) -> String) -> String {
    if let Some(text) = value.as_string() {
        return match text.as_str() {
            Some(text) => quoted(&show(text)),
            None => {
                let units: Vec<_> = text.utf16_units().collect();
                quoted(&show(&String::from_utf16_lossy(&units)))
            }
        };
    }
    let mut text = String::new();
    if let Some(members) = value.members() {
        text.push('{');
        for member in members {
            if text.len() > crate::kinds::FIELD_SHOWN {
                break;
            }
            if text.len() > 1 {
                text.push(',');
            }
            text.push_str(&display_value(member.name, show));
            text.push(':');
            text.push_str(&display_value(member.value, show));
        }
        text.push('}');
    } else if let Some(items) = value.elements() {
        text.push('[');
        for item in items {
            if text.len() > crate::kinds::FIELD_SHOWN {
                break;
            }
            if text.len() > 1 {
                text.push(',');
            }
            text.push_str(&display_value(item, show));
        }
        text.push(']');
    } else {
        return show(value.text());
    }
    show(&text)
}
