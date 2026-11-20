//! Values to check (spine, R9) and their results against an operation's
//! schemas (choice 29), through the SDK's default evaluator.
use crate::{
    findings::{Place, types},
    json::quoted,
    obi,
};
use openbindings::{
    ConformantDocument, Example, ExternalSchemas, InputError, InputErrorKind, JsonKind, JsonLimits,
    JsonPrefixError, JsonRef, JsonValue, NoVerdict, Operation, Pointer, PreparationFailure,
    PreparationFailureKind, PreparedSchema, ResolutionFailureKind, Schema, UndefinedResult,
    ValueOutcome, ValueProblem, ValueProblemDetails,
};
use openbindings_json_schema_evaluator::{DefaultEvaluator, DefaultValidator};
use std::io::{self, Read};

/// The values one `--input` or `--output` argument gives: inline JSON, or the
/// whitespace-separated values of `@FILE` or `-`. `option` names the argument
/// in messages, as `--input 2`; a value is never repeated back.
pub(crate) fn read(argument: &str, option: &str) -> Result<Vec<JsonValue>, String> {
    if argument == "-" {
        return sequence(io::stdin().lock(), "standard input");
    }
    if let Some(path) = argument.strip_prefix('@').filter(|p| !p.is_empty()) {
        let file = std::fs::File::open(path)
            .map_err(|error| format!("cannot read {path}: {}", obi::reason(&error)))?;
        return sequence(file, path);
    }
    JsonValue::parse(argument)
        .map(|value| vec![value])
        .map_err(|error| admission(option, &error))
}

/// Frame input with a per-value byte allowance. Completed values own their
/// individual bytes. Geometric retries keep prefix parsing linear per value.
fn sequence(mut reader: impl Read, source: &str) -> Result<Vec<JsonValue>, String> {
    let limit = JsonLimits::default().max_bytes;
    let read_error = |error| format!("cannot read {source}: {}", obi::reason(&error));
    let mut buffer = Vec::new();
    let mut values = Vec::new();
    let mut start = 0;
    let mut eof = false;
    let mut needs_separator = false;
    loop {
        let spaces = buffer[start..]
            .iter()
            .take_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
            .count();
        start += spaces;
        needs_separator &= spaces == 0;
        if start == buffer.len() {
            if eof {
                break;
            }
            buffer.clear();
            start = 0;
            eof = read_more(&mut reader, &mut buffer, limit + 1, 1).map_err(read_error)?;
            continue;
        }
        if needs_separator {
            return Err(format!(
                "the values in {source} need whitespace between them, after value {}",
                values.len()
            ));
        }

        let label = || format!("value {} in {source}", values.len() + 1);
        match JsonValue::parse_prefix(&buffer[start..]) {
            Ok((value, end)) => {
                values.push(value);
                start += end;
                needs_separator = true;
            }
            Err(JsonPrefixError::Incomplete) if eof => {
                let value = JsonValue::parse(&buffer[start..])
                    .map_err(|error| admission(&label(), &error))?;
                values.push(value);
                break;
            }
            Err(JsonPrefixError::Incomplete) => {
                buffer.drain(..start);
                start = 0;
                let minimum = buffer.len();
                if minimum > limit {
                    return Err(format!(
                        "{} exceeds the JSON admission limit (byte-limit)",
                        label()
                    ));
                }
                eof =
                    read_more(&mut reader, &mut buffer, limit + 1, minimum).map_err(read_error)?;
            }
            Err(JsonPrefixError::Invalid(error)) => return Err(admission(&label(), &error)),
            Err(error) => return Err(format!("{} is not JSON: {error}", label())),
        }
    }
    if values.is_empty() {
        return Err(format!("{source} holds no JSON value"));
    }
    Ok(values)
}

fn read_more(
    reader: &mut impl Read,
    buffer: &mut Vec<u8>,
    cap: usize,
    minimum: usize,
) -> io::Result<bool> {
    let mut chunk = [0; 8192];
    let target = cap.min(buffer.len() + minimum);
    while buffer.len() < target {
        let size = chunk.len().min(cap - buffer.len());
        match reader.read(&mut chunk[..size]) {
            Ok(0) => return Ok(true),
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

fn admission(label: &str, error: &InputError) -> String {
    match error.kind() {
        InputErrorKind::Limit => format!(
            "{label} exceeds the JSON admission limit ({})",
            error.code()
        ),
        _ => format!("{label} is not JSON: {error}"),
    }
}

/// One value's result, in the words of the page.
pub(crate) enum Outcome {
    Satisfies,
    Fails(Vec<Problem>),
    Undefined {
        code: String,
        message: String,
    },
    NoVerdict {
        reason: String,
        code: String,
        message: String,
        /// The external reference the answer rests on, for the bundle hint.
        reference: Option<String>,
    },
    NoSchema,
}

impl Outcome {
    pub(crate) fn word(&self) -> &'static str {
        match self {
            Self::Satisfies => "satisfies",
            Self::Fails(_) => "fails",
            Self::Undefined { .. } => "undefined",
            Self::NoVerdict { .. } => "no-verdict",
            Self::NoSchema => "no-schema",
        }
    }
}

/// A failing value's problem, at a pointer into the value; its place, when
/// the SDK locates it, counts in the text the value was read from.
pub(crate) struct Problem {
    pub(crate) pointer: Pointer,
    pub(crate) place: Option<Place>,
    pub(crate) code: String,
    pub(crate) message: String,
}

/// One side of an operation, prepared once for all its values; `None` when
/// the operation states no schema there.
pub(crate) struct Side(Option<Result<PreparedSchema<DefaultValidator>, PreparationFailure>>);

impl Side {
    fn new(schema: Option<Schema>) -> Self {
        Self(
            schema.map(|schema| {
                schema.prepare(&DefaultEvaluator::new(), &ExternalSchemas::default())
            }),
        )
    }

    pub(crate) fn input(operation: &Operation) -> Self {
        Self::new(operation.input())
    }

    pub(crate) fn output(operation: &Operation) -> Self {
        Self::new(operation.output())
    }

    pub(crate) fn check(&self, value: &JsonValue, document: &ConformantDocument) -> Outcome {
        match &self.0 {
            None => Outcome::NoSchema,
            Some(Err(failure)) => unprepared(failure),
            Some(Ok(prepared)) => match prepared.explain(value) {
                ValueOutcome::Satisfies => Outcome::Satisfies,
                ValueOutcome::Fails { problems, .. } => {
                    Outcome::Fails(problems.iter().map(|p| problem(p, value)).collect())
                }
                ValueOutcome::Undefined { detail } => undefined(detail),
                ValueOutcome::NoVerdict { detail } => no_verdict(&detail, document),
            },
        }
    }

    /// Example locations refer to the example value rather than its containing OBI.
    pub(crate) fn check_example(
        &self,
        value: &JsonValue,
        document: &ConformantDocument,
    ) -> Outcome {
        let mut outcome = self.check(value, document);
        if let Outcome::Fails(problems) = &mut outcome {
            let start = Place::new(value.original_source(), &value.location());
            for place in problems.iter_mut().filter_map(|p| p.place.as_mut()) {
                place.offset -= start.offset;
                place.line -= start.line - 1;
                if place.line == 1 {
                    place.column -= start.column - 1;
                }
            }
        }
        outcome
    }

    /// Whether the value is established to fail; the cheap check.
    pub(crate) fn fails(&self, value: &JsonValue) -> bool {
        matches!(&self.0, Some(Ok(prepared))
            if matches!(prepared.evaluate(value), ValueOutcome::Fails { .. }))
    }
}

/// The SDK's verdict on a value it checked during a call. The value itself
/// is not at hand, so a problem names it only as "the value".
pub(crate) fn judged(outcome: &ValueOutcome, document: &ConformantDocument) -> Outcome {
    match outcome {
        ValueOutcome::Satisfies => Outcome::Satisfies,
        ValueOutcome::Fails { problems, .. } => Outcome::Fails(
            problems
                .iter()
                .map(|p| Problem {
                    pointer: p.instance.clone(),
                    place: None,
                    code: p.code.clone(),
                    message: described(p, "the value".to_owned())
                        .unwrap_or_else(|| p.message.clone()),
                })
                .collect(),
        ),
        ValueOutcome::Undefined { detail } => undefined(detail.clone()),
        ValueOutcome::NoVerdict { detail } => no_verdict(detail, document),
    }
}

/// How many example values of a conformant document fail their schemas.
pub(crate) fn failing_examples(document: &ConformantDocument) -> usize {
    let mut failing = 0;
    for operation in document.operations() {
        let examples = operation.examples().unwrap_or_default();
        let inputs: Vec<_> = examples.iter().filter_map(Example::input).collect();
        let outputs: Vec<_> = examples.iter().filter_map(Example::output).collect();
        if !inputs.is_empty() {
            let side = Side::input(&operation);
            failing += inputs.iter().filter(|value| side.fails(value)).count();
        }
        if !outputs.is_empty() {
            let side = Side::output(&operation);
            failing += outputs.iter().filter(|value| side.fails(value)).count();
        }
    }
    failing
}

fn problem(problem: &ValueProblem, value: &JsonValue) -> Problem {
    let at = value.at_pointer(&problem.instance);
    Problem {
        pointer: problem.instance.clone(),
        place: value
            .locate(&problem.instance)
            .map(|at| Place::new(value.original_source(), &at)),
        code: problem.code.clone(),
        message: at
            .and_then(|at| explanation(problem, at))
            .unwrap_or_else(|| problem.message.clone()),
    }
}

/// The problem in plain words, from the SDK's code and facts; `None` keeps
/// the SDK's message. Only numbers, booleans and null are repeated back.
fn explanation(problem: &ValueProblem, at: JsonRef<'_>) -> Option<String> {
    let it = match at.kind() {
        JsonKind::Number | JsonKind::Boolean | JsonKind::Null => at.text().to_owned(),
        JsonKind::String => "the string".to_owned(),
        JsonKind::Array => "the array".to_owned(),
        _ => "the object".to_owned(),
    };
    described(problem, it)
}

/// The problem in plain words about `it`, the value or a name for it.
fn described(problem: &ValueProblem, it: String) -> Option<String> {
    use ValueProblemDetails as D;
    Some(match (problem.code.as_str(), &problem.details) {
        ("type", Some(D::Type { expected })) => format!("{it} is not {}", types(expected)),
        ("required", Some(D::Required { member })) => format!("{} is missing", quoted(member)),
        ("enum", Some(D::Enum { choices })) => format!("{it} is not one of {}", choices.join(", ")),
        ("minimum", Some(D::NumericBound { bound })) => format!("{it} is less than {bound}"),
        ("maximum", Some(D::NumericBound { bound })) => format!("{it} is greater than {bound}"),
        ("exclusiveMinimum", Some(D::NumericBound { bound })) => {
            format!("{it} is not greater than {bound}")
        }
        ("exclusiveMaximum", Some(D::NumericBound { bound })) => {
            format!("{it} is not less than {bound}")
        }
        ("minLength", Some(D::SizeBound { bound })) => {
            format!("{it} is shorter than {bound} characters")
        }
        ("maxLength", Some(D::SizeBound { bound })) => {
            format!("{it} is longer than {bound} characters")
        }
        ("minItems", Some(D::SizeBound { bound })) => format!("{it} has fewer than {bound} items"),
        ("maxItems", Some(D::SizeBound { bound })) => format!("{it} has more than {bound} items"),
        ("minProperties", Some(D::SizeBound { bound })) => {
            format!("{it} has fewer than {bound} members")
        }
        ("maxProperties", Some(D::SizeBound { bound })) => {
            format!("{it} has more than {bound} members")
        }
        ("const", _) => format!("{it} is not the value the schema requires"),
        ("anyOf", _) => "the value satisfies none of the alternatives".to_owned(),
        ("oneOf", _) => "the value does not satisfy exactly one of the alternatives".to_owned(),
        ("not", _) => "the value satisfies a schema it must not".to_owned(),
        ("falseSchema", _) => "no value is allowed here".to_owned(),
        _ => return None,
    })
}

fn undefined(detail: UndefinedResult) -> Outcome {
    let mut message = detail.message;
    if let Some(origin) = detail
        .location
        .filter(|origin| origin.retrieval_uri.is_none())
    {
        message.push_str(&format!(
            " (schema at {})",
            crate::text::at(&origin.pointer)
        ));
    }
    Outcome::Undefined {
        code: detail.code,
        message,
    }
}

fn no_verdict(detail: &NoVerdict, document: &ConformantDocument) -> Outcome {
    // An absent resource is named by the reference that reaches it.
    let reference = detail
        .location
        .as_ref()
        .filter(|at| {
            at.retrieval_uri.is_none()
                && at
                    .pointer
                    .as_str()
                    .is_some_and(|p| p.ends_with("/$ref") || p.ends_with("/$dynamicRef"))
        })
        .and_then(|at| {
            document
                .document()
                .value()
                .at_pointer(&at.pointer)?
                .as_str()
        })
        .filter(|_| detail.code == "resource-unavailable")
        .map(str::to_owned);
    // The reason set is open (non-exhaustive), so take the SDK's own spelling.
    let reason = match serde_json::to_value(detail.reason) {
        Ok(serde_json::Value::String(reason)) => reason,
        _ => "unknown".to_owned(),
    };
    Outcome::NoVerdict {
        reason,
        code: detail.code.to_string(),
        message: match &reference {
            Some(uri) => format!("the answer rests on {uri}, which the document does not contain"),
            None => detail.message.to_string(),
        },
        reference,
    }
}

/// A schema the evaluator could not prepare gives each value no verdict, under
/// the no-verdict reason closest to the preparation failure's kind.
pub(crate) fn unprepared(failure: &PreparationFailure) -> Outcome {
    use PreparationFailureKind as K;
    let (reason, code) = match &failure.kind {
        K::UnsupportedCapability { capability } => ("unsupported-capability", capability.clone()),
        K::Limit { resource } => ("limit-exceeded", resource.clone()),
        K::Cancelled => ("cancelled", "cancelled".to_owned()),
        K::Resolution {
            cause: ResolutionFailureKind::ResourceUnavailable { .. },
        } => ("resource-unavailable", "resource-unavailable".to_owned()),
        _ => ("evaluator-failure", "preparation-failure".to_owned()),
    };
    Outcome::NoVerdict {
        reason: reason.to_owned(),
        code,
        message: failure.to_string(),
        reference: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second read stands for waiting on a producer that is still connected.
    struct FirstChunk(Option<&'static [u8]>);

    impl Read for FirstChunk {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            self.0
                .take()
                .expect("the bad value was already received")
                .read(bytes)
        }
    }

    #[test]
    fn a_decisive_bad_value_does_not_wait_for_end_of_input() {
        let error = sequence(FirstChunk(Some(b"1 \n}")), "pipe").unwrap_err();
        assert!(error.starts_with("value 2 in pipe is not JSON"));
    }
}
