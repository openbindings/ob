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
/// whitespace-separated values of `@FILE` or `-`. `option` names the flag and
/// `position` its place among that flag's arguments, from 1, so messages say
/// `--input 2`; a value is never repeated back.
pub(crate) fn read(
    argument: &str,
    option: &str,
    position: usize,
) -> Result<Vec<JsonValue>, String> {
    if argument == "-" {
        return sequence(io::stdin().lock(), "standard input");
    }
    if let Some(path) = argument.strip_prefix('@').filter(|p| !p.is_empty()) {
        let file = std::fs::File::open(path).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => format!("{option} file {path} does not exist"),
            _ => format!("cannot read {path}: {}", obi::reason(&error)),
        })?;
        return sequence(file, path);
    }
    JsonValue::parse(argument)
        .map(|value| vec![value])
        .map_err(|error| admission(&format!("{option} {position}"), &error))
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
/// the SDK locates it, counts in the text the value was read from: the
/// argument or file for a value given to check, the document for an
/// example, where an editor or a CI annotation finds it.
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
                ValueOutcome::Fails { problems, .. } => Outcome::Fails(
                    problems
                        .iter()
                        .map(|p| problem(p, value, document))
                        .collect(),
                ),
                ValueOutcome::Undefined { detail } => undefined(detail),
                ValueOutcome::NoVerdict { detail } => no_verdict(&detail, document),
            },
        }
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
                    message: described(p, "the value".to_owned(), schemas(p, document))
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

fn problem(problem: &ValueProblem, value: &JsonValue, document: &ConformantDocument) -> Problem {
    let at = value.at_pointer(&problem.instance);
    Problem {
        pointer: problem.instance.clone(),
        place: value
            .locate(&problem.instance)
            .map(|at| Place::new(value.original_source(), &at)),
        code: problem.code.clone(),
        message: at
            .and_then(|at| explanation(problem, at, schemas(problem, document)))
            .unwrap_or_else(|| problem.message.clone()),
    }
}

/// The text the problem's schema location points into: the document, unless
/// the schema came from an external resource, which ob does not hold.
fn schemas<'a>(problem: &ValueProblem, document: &'a ConformantDocument) -> Option<JsonRef<'a>> {
    problem
        .schema
        .retrieval_uri
        .is_none()
        .then(|| document.document().value().view())
}

/// The problem in plain words, from the SDK's code and facts; `None` keeps
/// the SDK's message. Only numbers, booleans and null are repeated back.
/// `schemas` is the text the problem's schema location points into, when
/// ob holds it.
pub(crate) fn explanation(
    problem: &ValueProblem,
    at: JsonRef<'_>,
    schemas: Option<JsonRef<'_>>,
) -> Option<String> {
    let it = match at.kind() {
        JsonKind::Number | JsonKind::Boolean | JsonKind::Null => at.text().to_owned(),
        JsonKind::String => "the string".to_owned(),
        JsonKind::Array => "the array".to_owned(),
        _ => "the object".to_owned(),
    };
    described(problem, it, schemas)
}

/// The problem in plain words about `it`, the value or a name for it.
fn described(problem: &ValueProblem, it: String, schemas: Option<JsonRef<'_>>) -> Option<String> {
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
            format!("{it} is shorter than {}", count(bound, "character"))
        }
        ("maxLength", Some(D::SizeBound { bound })) => {
            format!("{it} is longer than {}", count(bound, "character"))
        }
        ("minItems", Some(D::SizeBound { bound })) => {
            format!("{it} has fewer than {}", count(bound, "item"))
        }
        ("maxItems", Some(D::SizeBound { bound })) => {
            format!("{it} has more than {}", count(bound, "item"))
        }
        ("minProperties", Some(D::SizeBound { bound })) => {
            format!("{it} has fewer than {}", count(bound, "member"))
        }
        ("maxProperties", Some(D::SizeBound { bound })) => {
            format!("{it} has more than {}", count(bound, "member"))
        }
        ("const", _) => format!("{it} is not the value the schema requires"),
        ("anyOf", _) => "the value satisfies none of the alternatives".to_owned(),
        ("oneOf", _) => "the value does not satisfy exactly one of the alternatives".to_owned(),
        ("not", _) => "the value satisfies a schema it must not".to_owned(),
        ("falseSchema", _) => disallowed_member(problem, schemas)
            .unwrap_or_else(|| "no value is allowed here".to_owned()),
        _ => return None,
    })
}

/// A size bound with its unit, agreeing in number: `1 character`,
/// `2 characters`. The bound is the schema's numeric token as spelled.
fn count(bound: &str, unit: &str) -> String {
    let one = bound.parse::<f64>().is_ok_and(|n| n == 1.0);
    format!("{bound} {unit}{}", if one { "" } else { "s" })
}

/// A member a false schema rules out: the evaluator locates the false schema
/// under one of the keywords that apply to an object's members, and the
/// value's pointer ends at the member. A close name the schema object
/// declares under properties is suggested.
fn disallowed_member(problem: &ValueProblem, schemas: Option<JsonRef<'_>>) -> Option<String> {
    let (_, name) = problem.instance.as_str()?.rsplit_once('/')?;
    let name = name.replace("~1", "/").replace("~0", "~");
    let at = problem.schema.pointer.as_str()?;
    let (parent, keyword) = at.rsplit_once('/')?;
    let object = match keyword {
        "additionalProperties" | "unevaluatedProperties" => parent,
        _ => match parent.rsplit_once('/')? {
            (object, "properties" | "patternProperties") => object,
            _ => return None,
        },
    };
    let declared = schemas
        .and_then(|text| text.at_pointer(&object.parse().ok()?))
        .and_then(|object| object.get("properties"))
        .and_then(JsonRef::members);
    let suggestion = declared.and_then(|members| {
        let allowed = members
            .filter(|m| m.value.as_bool() != Some(false))
            .filter_map(|m| m.name.as_str())
            .filter(|declared| *declared != name)
            .collect::<Vec<_>>();
        crate::validate::suggest_key(&name, allowed.into_iter())
            .map(|close| format!("; did you mean {close}?"))
    });
    Some(format!(
        "member {} is not allowed{}",
        quoted(&name),
        suggestion.unwrap_or_default()
    ))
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

    /// The messages for one value checked against an operation's input
    /// schema, by ob with the value at hand and as the SDK reports it
    /// during a call.
    fn messages(schema: &str, value: &str) -> (Vec<String>, Vec<String>) {
        let text = format!(
            r#"{{"openbindings":"0.2.0","operations":{{"o":{{"input":{schema}}}}},"schemas":{{"Never":false}}}}"#
        );
        let loaded = crate::obi::Versioned::from_bytes(text.into_bytes())
            .loaded("doc")
            .ok()
            .expect("a 0.2 document");
        let document = loaded.validation.conformant().expect("conformant");
        let side = Side::input(&document.operations()[0]);
        let value = JsonValue::parse(value).unwrap();
        let words = |outcome| match outcome {
            Outcome::Fails(problems) => problems.into_iter().map(|p| p.message).collect(),
            _ => panic!("the value fails"),
        };
        let Some(Ok(prepared)) = &side.0 else {
            panic!("prepared")
        };
        (
            words(side.check(&value, &document)),
            words(judged(&prepared.explain(&value), &document)),
        )
    }

    // e2e3 consumer F7: a member a false schema rules out is named, with a
    // close name the schema declares, with or without the value at hand.
    #[test]
    fn a_member_the_schema_rules_out_is_named_with_a_close_declared_name() {
        let object = |rest: &str| {
            format!(r#"{{"type":"object","properties":{{"status":{{}},"title":{{}}}},{rest}}}"#)
        };
        for (schema, value, message) in [
            (
                object(r#""additionalProperties":false"#),
                r#"{"stauts":1}"#,
                r#"member "stauts" is not allowed; did you mean status?"#,
            ),
            (
                object(r#""unevaluatedProperties":false"#),
                r#"{"titles":1}"#,
                r#"member "titles" is not allowed; did you mean title?"#,
            ),
            (
                object(r#""additionalProperties":false"#),
                r#"{"owner":1}"#,
                r#"member "owner" is not allowed"#,
            ),
            (
                r#"{"properties":{"a/b":false,"a/c":{}}}"#.to_owned(),
                r#"{"a/b":1}"#,
                r#"member "a/b" is not allowed; did you mean a/c?"#,
            ),
            (
                r#"{"patternProperties":{"^x":false}}"#.to_owned(),
                r#"{"xy":1}"#,
                r#"member "xy" is not allowed"#,
            ),
            // A false schema reached any other way is not a member's.
            (
                r#"{"prefixItems":[{}],"items":false}"#.to_owned(),
                "[1,2]",
                "no value is allowed here",
            ),
            (
                r##"{"$ref":"#/schemas/Never"}"##.to_owned(),
                "{}",
                "no value is allowed here",
            ),
        ] {
            let (at_hand, during_call) = messages(&schema, value);
            assert_eq!(
                (at_hand, during_call),
                (vec![message.to_owned()], vec![message.to_owned()]),
                "{schema}"
            );
        }
    }

    // e2e3 ci F14: a size bound agrees in number with its unit.
    #[test]
    fn a_size_bound_agrees_in_number() {
        for (schema, value, message) in [
            (
                r#"{"minLength":1}"#,
                r#""""#,
                "the string is shorter than 1 character",
            ),
            (
                r#"{"minLength":2}"#,
                r#""a""#,
                "the string is shorter than 2 characters",
            ),
            (
                r#"{"maxLength":1}"#,
                r#""ab""#,
                "the string is longer than 1 character",
            ),
            (r#"{"minItems":1}"#, "[]", "the array has fewer than 1 item"),
            (
                r#"{"maxItems":1.0}"#,
                "[1,2]",
                "the array has more than 1.0 item",
            ),
            (
                r#"{"minProperties":1}"#,
                "{}",
                "the object has fewer than 1 member",
            ),
            (
                r#"{"maxProperties":0}"#,
                r#"{"a":1}"#,
                "the object has more than 0 members",
            ),
        ] {
            let (at_hand, _) = messages(schema, value);
            assert_eq!(at_hand, [message], "{schema}");
        }
    }

    #[test]
    fn a_decisive_bad_value_does_not_wait_for_end_of_input() {
        let error = sequence(FirstChunk(Some(b"1 \n}")), "pipe").unwrap_err();
        assert!(error.starts_with("value 2 in pipe is not JSON"));
    }
}
