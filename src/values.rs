//! Values to check (spine, R9) and their results against an operation's
//! schemas (choice 29), through the SDK's default evaluator.
use crate::{
    findings::{Limit, Place, admission_limit_for, types},
    json::quoted,
    obi,
};
use openbindings::{
    ConformantDocument, Example, ExternalSchemas, InputError, JsonKind, JsonLimits,
    JsonPrefixError, JsonRef, JsonValue, NoVerdict, Operation, Pointer, PreparationFailure,
    PreparationFailureKind, PreparedSchema, ResolutionFailureKind, Schema, UndefinedResult,
    ValueOutcome, ValueProblem, ValueProblemDetails,
};
use openbindings_json_schema_evaluator::{DefaultEvaluator, DefaultValidator};
use std::{
    borrow::Cow,
    io::{self, Read},
};

/// A value argument ob could not read: why, in the words every value
/// option uses (STYLE S4), and the hint that follows the error, if any.
#[derive(Debug)]
pub(crate) struct Unread {
    pub(crate) message: String,
    pub(crate) hint: Option<String>,
}

impl Unread {
    pub(crate) fn with_hint(message: String, hint: impl Into<String>) -> Self {
        Self {
            message,
            hint: Some(hint.into()),
        }
    }
}

impl From<String> for Unread {
    fn from(message: String) -> Self {
        Self {
            message,
            hint: None,
        }
    }
}

/// The values one `--input` or `--output` argument gives: inline JSON, or the
/// whitespace-separated values of `@FILE` or `-`. `option` names the flag and
/// `position` its place among that flag's arguments, from 1, when the flag
/// repeats, so messages say `--input 2`; a value is never repeated back.
pub(crate) fn read(
    argument: &str,
    option: &str,
    position: Option<usize>,
) -> Result<Vec<JsonValue>, Unread> {
    let label = label(option, position, argument);
    if argument == "-" {
        return sequence(io::stdin().lock(), "standard input", &label);
    }
    if let Some(path) = file(argument) {
        let opened = obi::open(path).map_err(|error| unreadable(option, path, &error))?;
        return sequence(opened, &crate::text::visible(path), &label);
    }
    Ok(vec![inline(
        argument,
        option,
        position,
        Takes::Value,
        JsonLimits::default(),
    )?])
}

/// The one value an argument gives, for an option that takes one: inline
/// JSON, or what `@FILE` or `-` holds.
pub(crate) fn one(argument: &str, option: &str, takes: Takes) -> Result<JsonValue, Unread> {
    let limits = crate::document_limits::json();
    let label = label(option, None, argument);
    match referenced(argument, option, limits.max_bytes)? {
        Some(text) => parse_with_limits(text, &label, limits),
        None => inline(argument, option, None, takes, limits),
    }
}

/// The text of the `@FILE` or `-` an argument gives, as far as the admission
/// limit's size and one byte more; none for inline text.
pub(crate) fn referenced(
    argument: &str,
    option: &str,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, Unread> {
    let limit = max_bytes as u64 + 1;
    let mut text = Vec::new();
    if argument == "-" {
        let read = io::stdin().lock().take(limit).read_to_end(&mut text);
        read.map_err(|error| {
            Unread::with_hint(
                format!("cannot read standard input: {}", obi::reason(&error)),
                "supply a readable stream or a JSON file",
            )
        })?;
    } else if let Some(path) = file(argument) {
        let read = obi::open(path).and_then(|file| file.take(limit).read_to_end(&mut text));
        read.map_err(|error| unreadable(option, path, &error))?;
    } else {
        return Ok(None);
    }
    Ok(Some(text))
}

/// The value inline text gives, or why it gives none, with the hint that
/// follows, if any.
pub(crate) fn inline(
    argument: &str,
    option: &str,
    position: Option<usize>,
    takes: Takes,
    limits: JsonLimits,
) -> Result<JsonValue, Unread> {
    let label = label(option, position, argument);
    parse_with_limits(argument.into(), &label, limits).map_err(|mut unread| {
        if let Some(specific) = hint(option, argument, takes) {
            unread.hint = Some(specific);
        }
        unread
    })
}

/// The one JSON value `text` holds, or why it holds none (STYLE S4).
pub(crate) fn parse(text: Vec<u8>, label: &str) -> Result<JsonValue, Unread> {
    parse_with_limits(text, label, JsonLimits::default())
}

fn parse_with_limits(text: Vec<u8>, label: &str, limits: JsonLimits) -> Result<JsonValue, Unread> {
    if text.iter().all(|byte| space(*byte)) {
        return Err(Unread::with_hint(empty(label), "supply a JSON value"));
    }
    if text.len() > limits.max_bytes {
        return Err(too_large_with_limits(label, limits));
    }
    JsonValue::parse_owned_with_limits(text, limits)
        .map_err(|error| not_json_with_limits(label, &error, 0, limits))
}

/// The path of an argument that names a file, `@FILE`.
pub(crate) fn file(argument: &str) -> Option<&str> {
    argument.strip_prefix('@').filter(|path| !path.is_empty())
}

/// Why the file an option names cannot be read (STYLE S4).
pub(crate) fn unreadable(option: &str, path: &str, error: &io::Error) -> Unread {
    let path = crate::text::visible(path);
    match error.kind() {
        io::ErrorKind::NotFound => Unread::with_hint(
            format!("{option} file {path} does not exist"),
            "give the path of an existing file",
        ),
        _ => Unread::with_hint(
            format!("cannot read {path}: {}", obi::reason(error)),
            "give the path of a readable file",
        ),
    }
}

/// How a message names a value argument (STYLE S4): the option, with its
/// place among that option's arguments when it repeats (`--input 2`), for
/// inline text and standard input; for `@FILE`, the option and the file
/// (`--input file tasks.json`), as a missing file is named. Given once, the
/// option alone: `--input 1` would read as the value 1 (newcomer F11).
/// [`position`] gives the place when it is needed.
pub(crate) fn label(option: &str, position: Option<usize>, argument: &str) -> String {
    match (file(argument), position) {
        (Some(path), _) => format!("{option} file {}", crate::text::visible(path)),
        (None, Some(position)) => format!("{option} {position}"),
        (None, None) => option.to_owned(),
    }
}

/// An argument's place among `count` arguments of one option, from 1, for
/// [`label`]: none when the option is given once.
pub(crate) fn position(index: usize, count: usize) -> Option<usize> {
    (count > 1).then_some(index + 1)
}

/// Why a value argument's text is not JSON (STYLE S4), its byte counted from
/// the start of that text: `start` is where the value began in it, as in a
/// file or stream that holds several values.
pub(crate) fn not_json(label: &str, error: &InputError, start: usize) -> Unread {
    not_json_with_limits(label, error, start, JsonLimits::default())
}

fn not_json_with_limits(
    label: &str,
    error: &InputError,
    start: usize,
    limits: JsonLimits,
) -> Unread {
    if let Some(limit) = admission_limit_for(error.code(), limits) {
        return Unread::with_hint(
            over(label, &limit),
            openbindings_cli::text::DOCUMENT_LIMIT_HINT,
        );
    }
    let reason = error.to_string();
    let reason = match reason.strip_suffix(&format!(" at byte {}", error.byte_offset())) {
        Some(what) => format!("{what} at byte {}", start + error.byte_offset()),
        None => reason,
    };
    Unread::with_hint(
        format!("{label} is not JSON: {reason}"),
        "correct the JSON at the reported byte",
    )
}

/// A value past an admission limit, in the words a document past it is
/// refused in (STYLE S4).
fn over(label: &str, limit: &Limit) -> String {
    format!("{label} {} {}", limit.passes, limit.limit)
}

/// A value past the size ob admits.
pub(crate) fn too_large(label: &str) -> Unread {
    too_large_with_limits(label, JsonLimits::default())
}

fn too_large_with_limits(label: &str, limits: JsonLimits) -> Unread {
    let limit = admission_limit_for("byte-limit", limits).expect("the byte limit's code");
    Unread::with_hint(
        over(label, &limit),
        openbindings_cli::text::DOCUMENT_LIMIT_HINT,
    )
}

/// Text with no value in it.
fn empty(label: &str) -> String {
    format!("{label} holds no JSON value")
}

/// Whether the byte is JSON whitespace.
fn space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

/// Two values in a file or stream with nothing between them; `at` is the
/// byte, from the start of the text, where the second begins.
pub(crate) fn unseparated(label: &str, at: usize) -> Unread {
    Unread::with_hint(
        format!("{label} needs whitespace between its values, at byte {at}"),
        "separate the JSON values with whitespace",
    )
}

/// What a value option takes, which decides the hint after inline text that
/// is not JSON.
#[derive(Clone, Copy)]
pub(crate) enum Takes {
    /// An operation's input or output value, which may be a string.
    Value,
    /// A schema, kind data or a context object, which a string never is.
    Object,
}

/// The hint after inline text that is not JSON: when a file of that name
/// exists, the argument that reads it; otherwise, for an option that takes
/// a value, how a JSON string is written, when the text does not begin as an
/// object, an array or a string would. The text itself is never repeated: a
/// value can be a secret. A positional argument is shown alone.
fn hint(option: &str, argument: &str, takes: Takes) -> Option<String> {
    let flag = if option.starts_with("--") {
        format!("{option} ")
    } else {
        String::new()
    };
    if std::path::Path::new(argument).is_file() {
        let file = crate::text::shell(&format!("@{argument}")).into_owned();
        return Some(format!("{flag}{file} reads the file"));
    }
    let begun = argument.trim_start().starts_with(['{', '[', '"']);
    (matches!(takes, Takes::Value) && !begun).then(|| {
        let string = crate::text::shell("\"<text>\"").into_owned();
        format!("{flag}{string} gives a JSON string")
    })
}

/// Frame input with a per-value byte allowance. Completed values own their
/// individual bytes. Geometric retries keep prefix parsing linear per value.
/// `source` names the text for a read failure, `label` the argument for a
/// value that is not JSON, whose byte counts from the start of the text.
fn sequence(mut reader: impl Read, source: &str, label: &str) -> Result<Vec<JsonValue>, Unread> {
    let limit = JsonLimits::default().max_bytes;
    let step = if source == "standard input" {
        "supply a readable stream or a JSON file"
    } else {
        "give the path of a readable file"
    };
    let read_error = |error| {
        Unread::with_hint(
            format!("cannot read {source}: {}", obi::reason(&error)),
            step,
        )
    };
    let mut buffer = Vec::new();
    let mut values = Vec::new();
    // The bytes of the text dropped from the front of the buffer.
    let mut dropped = 0;
    let mut start = 0;
    let mut eof = false;
    let mut needs_separator = false;
    loop {
        let spaces = buffer[start..]
            .iter()
            .take_while(|byte| space(**byte))
            .count();
        start += spaces;
        needs_separator &= spaces == 0;
        if start == buffer.len() {
            if eof {
                break;
            }
            dropped += buffer.len();
            buffer.clear();
            start = 0;
            eof = read_more(&mut reader, &mut buffer, limit + 1, 1).map_err(read_error)?;
            continue;
        }
        if needs_separator {
            return Err(unseparated(label, dropped + start));
        }

        match JsonValue::parse_prefix(&buffer[start..]) {
            Ok((value, end)) => {
                values.push(value);
                start += end;
                needs_separator = true;
            }
            Err(JsonPrefixError::Incomplete) if eof => {
                let value = JsonValue::parse(&buffer[start..])
                    .map_err(|error| not_json(label, &error, dropped + start))?;
                values.push(value);
                break;
            }
            Err(JsonPrefixError::Incomplete) => {
                buffer.drain(..start);
                dropped += start;
                start = 0;
                let minimum = buffer.len();
                if minimum > limit {
                    return Err(too_large(label));
                }
                eof =
                    read_more(&mut reader, &mut buffer, limit + 1, minimum).map_err(read_error)?;
            }
            Err(JsonPrefixError::Invalid(error)) => {
                return Err(not_json(label, &error, dropped + start));
            }
            Err(error) => {
                return Err(Unread::with_hint(
                    format!("{label} is not JSON: {error}"),
                    "correct the JSON at the reported byte",
                ));
            }
        }
    }
    if values.is_empty() {
        return Err(Unread::with_hint(empty(label), "supply a JSON value"));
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

/// One value's result, in the words of the page.
pub(crate) enum Outcome {
    Satisfies,
    Fails {
        problems: Vec<Problem>,
        complete: bool,
    },
    Undefined(UndefinedResult),
    NoVerdict {
        reason: String,
        code: String,
        message: String,
        /// The external reference the evaluator could not reach, for the bundle hint.
        reference: Option<String>,
    },
    NoSchema,
}

impl Outcome {
    pub(crate) fn word(&self) -> &'static str {
        match self {
            Self::Satisfies => "satisfies",
            Self::Fails { .. } => "fails",
            Self::Undefined(_) => "undefined",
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
    /// The code JSON gives, using the keyword for an extra object member.
    pub(crate) code: String,
    /// The JSON Schema keyword text gives in place of the rule ([keyword]).
    pub(crate) keyword: String,
    /// A single member forbidden by not: {required: [name]}. Its problem
    /// points to the containing object.
    pub(crate) forbidden_member: Option<String>,
    /// The named schema containing the failed output keyword.
    pub(crate) output_schema: Option<String>,
    /// The consuming reference's pointer within that schema.
    pub(crate) output_reference: Option<String>,
    /// The schema-relative pointer to a type that rejected an actual null output.
    pub(crate) null_type_at: Option<String>,
    pub(crate) message: String,
    /// The one scalar type the schema takes for the whole value, when the
    /// evaluator reports that type problem at the root of an object.
    scalar: Option<&'static str>,
    /// Failed alternatives from the outermost to the innermost keyword.
    alternatives: Vec<(Pointer, usize)>,
    pub(crate) secondary: bool,
}

impl Problem {
    pub(crate) fn mask_enum_value(&mut self, value: Option<JsonRef<'_>>, credential: bool) {
        if self.code == "enum"
            && let Some(value) = value
            && let Some(rule) = self.message.strip_prefix(&preview_enum(value.text()))
        {
            let shown = if credential {
                "<masked>".into()
            } else {
                preview_enum(&crate::kinds::Exchange::mask_credential_text(value.text()))
            };
            self.message = format!("{shown}{rule}");
        }
    }

    pub(crate) fn withhold_credential(&mut self, slot: &str) {
        self.pointer = slot.parse().expect("the input location is a JSON pointer");
        self.place = None;
        self.forbidden_member = None;
        self.alternatives.clear();
        self.scalar = None;
    }

    pub(crate) fn mask_credentials(&mut self) {
        if let Cow::Owned(masked) = masked_pointer(&self.pointer) {
            self.pointer = masked;
            self.place = None;
        }
        self.message = crate::kinds::Exchange::mask_credential_text(&self.message);
    }

    pub(crate) fn report(&self) -> crate::json::Json {
        use crate::json::Json;
        let location = match &self.place {
            Some(place) => crate::validate::location(place),
            None => Json::Line(vec![("pointer", Json::Pointer(self.pointer.clone()))]),
        };
        let mut members = vec![
            ("location", location),
            ("code", Json::string(&self.code)),
            ("message", Json::string(&self.message)),
        ];
        if !self.alternatives.is_empty() {
            let path = self
                .alternatives
                .iter()
                .map(|(schema, index)| {
                    Json::Line(vec![
                        ("schema", Json::Pointer(schema.clone())),
                        ("index", Json::Number(*index)),
                    ])
                })
                .collect();
            members.push(("alternatives", Json::Array(path)));
        }
        Json::Object(members)
    }

    /// The problem's line, at a JSON Pointer into the value (J6); for a
    /// value `document` holds, such as an example, at its line and column
    /// there first, in the finding form (STYLE S3), so an editor or a CI
    /// annotation finds it as it finds a finding. ob validate and the edit
    /// guard both print it, so one example reads the same in each.
    pub(crate) fn line(&self, document: Option<&str>) -> String {
        let (at, code) = (
            crate::text::at(&self.pointer),
            crate::text::visible(&self.keyword),
        );
        match (document, &self.place) {
            (Some(document), Some(place)) => format!(
                "{document}:{}:{}: {code}: {} (at {at})",
                place.line, place.column, self.message
            ),
            _ => format!("at {at}: {code}: {}", self.message),
        }
    }
}

/// One side of an operation, prepared once for all its values; `None` when
/// the operation states no schema there.
pub(crate) struct Side(Option<Result<PreparedSchema<DefaultValidator>, PreparationFailure>>);

impl Side {
    fn new(schema: Option<Schema>) -> Self {
        Self::with_resources(schema, &ExternalSchemas::default())
    }

    pub(crate) fn with_resources(schema: Option<Schema>, resources: &ExternalSchemas) -> Self {
        Self(schema.map(|schema| {
            schema.prepare_with_control(
                &DefaultEvaluator::new(),
                resources,
                &crate::document_limits::preparation(),
                &openbindings::NeverCancelled,
            )
        }))
    }

    pub(crate) fn input(operation: &Operation) -> Self {
        Self::new(operation.input())
    }

    pub(crate) fn output(operation: &Operation) -> Self {
        Self::new(operation.output())
    }

    pub(crate) fn check(&self, value: &JsonValue, document: &ConformantDocument) -> Outcome {
        self.evaluate(value).map_or_else(
            |outcome| outcome,
            |result| judged(&result, Some(value), document),
        )
    }

    /// Preserve the evaluator's evidence until the caller has selected the report.
    pub(crate) fn evaluate(&self, value: &JsonValue) -> Result<ValueOutcome, Outcome> {
        match &self.0 {
            None => Err(Outcome::NoSchema),
            Some(Err(failure)) => Err(unprepared(failure)),
            Some(Ok(prepared)) => Ok(prepared.explain(value)),
        }
    }

    /// Whether the value is established to fail; the cheap check.
    pub(crate) fn fails(&self, value: &JsonValue) -> bool {
        matches!(&self.0, Some(Ok(prepared))
            if matches!(prepared.evaluate(value), ValueOutcome::Fails { .. }))
    }
}

/// The SDK's verdict on a value, in one wording for one situation (STYLE
/// S4): each problem worded from `value`, the value checked, when ob holds
/// it; otherwise a problem names it only as "the value". A failed `anyOf`, or a `oneOf`
/// no alternative satisfied, is followed down to the problems of the
/// alternative that came closest ([reached]), each saying where it was
/// reached. Problems are in [pointer_order].
pub(crate) fn judged(
    outcome: &ValueOutcome,
    value: Option<&JsonValue>,
    document: &ConformantDocument,
) -> Outcome {
    judged_with(outcome, value, document, ProblemView::Closest)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProblemView {
    Closest,
    InvokeInput,
    /// Output enum messages already include the masked failing value.
    InvokeOutput,
}

pub(crate) fn judged_with(
    outcome: &ValueOutcome,
    value: Option<&JsonValue>,
    document: &ConformantDocument,
    view: ProblemView,
) -> Outcome {
    judged_at(outcome, value, document, view, None)
}

pub(crate) fn judged_output(
    outcome: &ValueOutcome,
    value: Option<&JsonValue>,
    document: &ConformantDocument,
    output: Option<&Pointer>,
) -> Outcome {
    judged_at(outcome, value, document, ProblemView::InvokeOutput, output)
}

fn judged_at(
    outcome: &ValueOutcome,
    value: Option<&JsonValue>,
    document: &ConformantDocument,
    view: ProblemView,
    output: Option<&Pointer>,
) -> Outcome {
    match outcome {
        ValueOutcome::Satisfies => Outcome::Satisfies,
        ValueOutcome::Fails {
            problems,
            problems_complete,
            ..
        } => {
            let mut leaves = Vec::new();
            let branches = Branches {
                document,
                value,
                references: Default::default(),
                view,
            };
            for p in problems {
                reached(
                    p,
                    &branches,
                    *problems_complete,
                    &mut Vec::new(),
                    &mut leaves,
                );
            }
            let mut problems: Vec<Problem> = leaves
                .iter()
                .map(|(p, through)| {
                    let undecided = through.iter().find(|step| !step.decided);
                    let target = undecided.map_or(*p, |step| step.applicator);
                    let schema = if view == ProblemView::InvokeOutput {
                        output_location(target)
                    } else {
                        None
                    };
                    let site = schema
                        .and_then(|(name, _)| name)
                        .and_then(|_| branches.consuming_reference(output?, target));
                    let output_schema = site.or(schema);
                    let mut worded = match value.filter(|_| view != ProblemView::InvokeOutput) {
                        Some(value) => problem(p, value, document, view),
                        None => Problem {
                            pointer: p.instance.clone(),
                            place: None,
                            code: p.code.clone(),
                            keyword: keyword(p).to_owned(),
                            forbidden_member: None,
                            output_schema: output_schema
                                .and_then(|(name, _)| name)
                                .map(|name| name.replace("~1", "/").replace("~0", "~")),
                            output_reference: site.map(|(_, at)| at.to_owned()),
                            null_type_at: schema.and_then(|(_, at)| {
                                if undecided.is_some()
                                    || p.code != "type"
                                    || value?.at_pointer(&p.instance)?.kind() != JsonKind::Null
                                {
                                    return None;
                                }
                                Some(
                                    crate::text::pointer_text(at.strip_suffix("/type")?).to_owned(),
                                )
                            }),
                            message: if view == ProblemView::InvokeOutput
                                && value.is_some()
                                && matches!(p.code.as_str(), "enum" | "type" | "const")
                            {
                                p.message.clone()
                            } else {
                                described(p, "the value".to_owned(), schemas(p, document))
                                    .unwrap_or_else(|| p.message.clone())
                            },
                            // The value is not at hand to tell an object.
                            scalar: None,
                            secondary: false,
                            alternatives: vec![],
                        },
                    };
                    if matches!(
                        worded.keyword.as_str(),
                        "additionalProperties" | "properties"
                    ) {
                        worded.code.clone_from(&worded.keyword);
                    }
                    worded
                        .message
                        .push_str(&within(p, through, *problems_complete));
                    // One alternative's type is not what the whole value
                    // must be, which the hint after a scalar says.
                    if !through.is_empty() {
                        worded.scalar = None;
                        if view != ProblemView::Closest {
                            worded.secondary = through.iter().any(|t| !t.closest);
                            worded.alternatives = through
                                .iter()
                                .map(|t| (t.applicator.schema.pointer.clone(), t.index))
                                .collect();
                        }
                    }
                    worded
                })
                .collect();
            // Stable, so problems at one place keep the SDK's order.
            problems.sort_by(|a, b| match (a.secondary, b.secondary) {
                (false, false) => pointer_order(&a.pointer, &b.pointer),
                // Keep the remaining alternatives grouped in their ranked order.
                _ => a.secondary.cmp(&b.secondary),
            });
            Outcome::Fails {
                problems,
                complete: *problems_complete,
            }
        }
        ValueOutcome::Undefined { detail } => Outcome::Undefined(detail.clone()),
        ValueOutcome::NoVerdict { detail } => no_verdict(detail, document),
    }
}

/// The schema key (absent for an inline output) and the pointer within it.
fn output_location(problem: &ValueProblem) -> Option<(Option<&str>, &str)> {
    if problem.schema.retrieval_uri.is_some() {
        return None;
    }
    output_site(problem.schema.pointer.as_str()?)
}

fn output_site(pointer: &str) -> Option<(Option<&str>, &str)> {
    if let Some(entry) = pointer.strip_prefix("/schemas/") {
        let end = entry.find('/').unwrap_or(entry.len());
        let (key, at) = entry.split_at(end);
        return Some((Some(key), at));
    }
    let (_, output) = pointer.strip_prefix("/operations/")?.split_once('/')?;
    let at = output.strip_prefix("output")?;
    at.starts_with('/').then_some((None, at))
}

/// An alternative a problem was reached through: the failed `anyOf` or
/// `oneOf`, the index of the alternative followed, and how many it has.
#[derive(Clone, Copy)]
struct Through<'a> {
    applicator: &'a ValueProblem,
    index: usize,
    of: usize,
    closest: bool,
    decided: bool,
}

/// Schema and value evidence used only to break a tie between branches.
struct Branches<'a> {
    view: ProblemView,
    document: &'a ConformantDocument,
    value: Option<&'a JsonValue>,
    references: std::cell::OnceCell<std::collections::HashMap<Pointer, Pointer>>,
}

impl Branches<'_> {
    /// Find the reference that consumed this part of the response. Walk
    /// the instance path through the output schema to distinguish different
    /// uses of the same named schema.
    fn consuming_reference(
        &self,
        output: &Pointer,
        problem: &ValueProblem,
    ) -> Option<(Option<&str>, &str)> {
        if self.document.uses_native_references() {
            return None;
        }
        let instance = problem.instance.as_str()?;
        // A false additionalProperties reports the extra member's pointer,
        // but it is the containing object's shape that the rule rejects.
        let instance =
            if problem.code == "falseSchema" && keyword(problem) == "additionalProperties" {
                instance
                    .rsplit_once('/')
                    .map_or(instance, |(parent, _)| parent)
            } else {
                instance
            };
        let path: Vec<_> = instance
            .strip_prefix('/')
            .into_iter()
            .flat_map(|path| path.split('/'))
            .map(|part| part.replace("~1", "/").replace("~0", "~"))
            .collect();
        let value = self.value?.view();
        let failed = problem.schema.pointer.as_str()?;
        let document = self.document.document().value();
        let refs = self
            .references
            .get_or_init(|| contained_refs(self.document));
        let mut pending = vec![(document.at_pointer(output)?, value, 0, None::<&str>)];
        let mut seen = std::collections::HashSet::new();
        let mut sites = std::collections::BTreeSet::new();
        while let Some((schema, value, depth, reference)) = pending.pop() {
            let Some(pointer) = schema
                .location()
                .pointer
                .and_then(|p| p.as_str().map(str::to_owned))
            else {
                continue;
            };
            if !seen.insert((pointer.clone(), depth, reference)) {
                continue;
            }
            if depth == path.len()
                && (failed == pointer
                    || failed
                        .strip_prefix(&pointer)
                        .and_then(|rest| rest.strip_prefix('/'))
                        .is_some_and(|suffix| {
                            !suffix.contains('/') && schema.get(suffix).is_some()
                        }))
            {
                sites.insert(reference);
            }
            if let Some(site) = schema.get("$ref").and_then(|r| r.location().pointer)
                && let Some((target, resolved)) = refs.get_key_value(&site)
                && let Some(next) = document.at_pointer(resolved)
            {
                let site = target.as_str().and_then(|s| s.strip_suffix("/$ref"));
                // A whole-output reference names the operation's contract.
                // A nested use within it identifies the narrower edit site.
                let reference = site.filter(|_| depth > 0).or(reference);
                pending.push((next, value, depth, reference));
            }
            for keyword in ["allOf", "anyOf", "oneOf"] {
                pending.extend(
                    schema
                        .get(keyword)
                        .and_then(JsonRef::elements)
                        .into_iter()
                        .flatten()
                        .map(|branch| (branch, value, depth, reference)),
                );
            }
            let Some(part) = path.get(depth) else {
                continue;
            };
            let child = if let Some(actual) = value.get(part) {
                schema
                    .get("properties")
                    .and_then(|properties| properties.get(part))
                    .or_else(|| schema.get("additionalProperties"))
                    .map(|next| (next, actual))
            } else if let Ok(index) = part.parse::<usize>() {
                value.element(index).and_then(|actual| {
                    schema
                        .get("prefixItems")
                        .and_then(|items| items.element(index))
                        .or_else(|| {
                            schema
                                .get("items")
                                .and_then(|items| items.element(index).or(Some(items)))
                        })
                        .map(|next| (next, actual))
                })
            } else {
                None
            };
            if let Some((next, actual)) = child {
                // The reference applies to the current value, not its child.
                pending.push((next, actual, depth + 1, None));
            }
        }
        if sites.len() != 1 {
            return None;
        }
        sites.into_iter().next().flatten().and_then(output_site)
    }

    fn matches_member(&self, problem: &ValueProblem, index: usize) -> bool {
        let Some(value) = self.value.and_then(|v| v.at_pointer(&problem.instance)) else {
            return false;
        };
        let Some(mut branch) = operand(problem, schemas(problem, self.document))
            .and_then(|branches| branches.element(index))
        else {
            return false;
        };
        let mut visited = std::collections::HashSet::new();
        loop {
            if branch
                .get("properties")
                .and_then(JsonRef::members)
                .is_some_and(|mut properties| {
                    properties.any(|p| {
                        p.name
                            .as_str()
                            .and_then(|name| value.get(name))
                            .is_some_and(|actual| matches_fixed(p.value, actual))
                    })
                })
            {
                return true;
            }
            let Some(site) = branch.get("$ref").and_then(|r| r.location().pointer) else {
                return false;
            };
            let refs = self
                .references
                .get_or_init(|| contained_refs(self.document));
            if !visited.insert(site.clone()) {
                return false;
            }
            let Some(target) = refs
                .get(&site)
                .and_then(|at| self.document.document().value().at_pointer(at))
            else {
                return false;
            };
            branch = target;
        }
    }
}

fn matches_fixed(schema: JsonRef<'_>, actual: JsonRef<'_>) -> bool {
    let fixed = schema.get("const").or_else(|| {
        let mut choices = schema.get("enum")?.elements()?;
        if choices.len() == 1 {
            choices.next()
        } else {
            None
        }
    });
    fixed.is_some_and(|fixed| actual.to_owned().semantic_eq(&fixed.to_owned()) == Some(true))
}

/// Follow the SDK's resolved references, including resource bases and anchors.
fn contained_refs(document: &ConformantDocument) -> std::collections::HashMap<Pointer, Pointer> {
    use openbindings::{ReferenceReport, ReferenceResolution};
    let refs = match document
        .document()
        .references_with_limits(crate::document_limits::references())
    {
        ReferenceReport::Complete { references } => references,
        ReferenceReport::Incomplete { retained, .. } => retained,
    };
    refs.into_iter()
        .filter_map(|r| match r.resolution {
            ReferenceResolution::Located { target, .. }
                if r.location.retrieval_uri.is_none() && target.retrieval_uri.is_none() =>
            {
                Some((r.location.pointer, target.pointer))
            }
            _ => None,
        })
        .collect()
}

/// Follow failing alternatives outermost first. Text uses the closest
/// branch at each level. Invoke reports can also retain the other branches.
/// The evaluator nests at most 30 lists.
fn reached<'a>(
    problem: &'a ValueProblem,
    branches: &Branches<'_>,
    complete: bool,
    through: &mut Vec<Through<'a>>,
    out: &mut Vec<(&'a ValueProblem, Vec<Through<'a>>)>,
) {
    if let Some(ValueProblemDetails::Alternatives { problems }) = &problem.details {
        // Only ties need the schema lookup for a matching fixed member.
        // Stable sorting leaves equally close alternatives in declaration order.
        let mut ranked: Vec<_> = problems
            .iter()
            .enumerate()
            .filter(|(_, list)| !list.is_empty())
            .collect();
        let compare = |(i, a): &(usize, &Vec<ValueProblem>),
                       (j, b): &(usize, &Vec<ValueProblem>)| {
            reach(b)
                .cmp(&reach(a))
                .then_with(|| {
                    branches
                        .matches_member(problem, *j)
                        .cmp(&branches.matches_member(problem, *i))
                })
                .then_with(|| {
                    if complete {
                        a.len().cmp(&b.len())
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
        };
        ranked.sort_by(compare);
        if !ranked.is_empty() {
            let decided = complete
                && ranked
                    .get(1)
                    .is_none_or(|next| !compare(&ranked[0], next).is_eq());
            if branches.view == ProblemView::Closest {
                ranked.truncate(1);
            }
            for (rank, (index, list)) in ranked.into_iter().enumerate() {
                through.push(Through {
                    applicator: problem,
                    index,
                    of: problems.len(),
                    closest: rank == 0,
                    decided,
                });
                for nested in list {
                    reached(nested, branches, complete, through, out);
                }
                through.pop();
            }
            return;
        }
    }
    out.push((problem, through.clone()));
}

/// How deep in the value `problems` and the problems nested in their
/// alternatives reach: the most reference tokens in a location, where a
/// missing member's location is the one it would have, one below the
/// object `required` is reported at, so an alternative the value lacks a
/// member of reaches as deep as one that rejects a member it has.
fn reach(problems: &[ValueProblem]) -> usize {
    let slash = u16::from(b'/');
    let reached = |p: &ValueProblem| {
        let missing = usize::from(p.code == "required");
        let own = missing + p.instance.utf16_units().filter(|u| *u == slash).count();
        let nested = match &p.details {
            Some(ValueProblemDetails::Alternatives { problems }) => {
                problems.iter().map(|list| reach(list)).max().unwrap_or(0)
            }
            _ => 0,
        };
        own.max(nested)
    };
    problems.iter().map(reached).max().unwrap_or(0)
}

/// A pointer into a call's value with the call's credentials masked in its
/// tokens: a member's name is the service's or the caller's to choose.
fn masked_pointer(pointer: &Pointer) -> Cow<'_, Pointer> {
    let text = pointer.to_string();
    let masked: Vec<String> = text
        .split('/')
        .map(|token| {
            let name = token.replace("~1", "/").replace("~0", "~");
            let shown = crate::kinds::Exchange::mask_credential_text(&name);
            if shown == name {
                token.to_owned()
            } else {
                shown.replace('~', "~0").replace('/', "~1")
            }
        })
        .collect();
    let masked = masked.join("/");
    if masked == text {
        Cow::Borrowed(pointer)
    } else {
        Cow::Owned(masked.parse().expect("each token is escaped"))
    }
}

/// What a problem's message says after its own words of where it was
/// reached ([reached]), each alternative outermost first, by its keyword
/// and zero-based index as the schema's pointer names it: `; in anyOf/0 at
/// /, the closest of 2 failing alternatives`. When the evaluator's detail
/// is incomplete, it says so: for an `anyOf` or `oneOf` it gave no
/// alternatives of, that it gave none; for a problem reached through
/// alternatives, that another may be closer.
fn within(problem: &ValueProblem, through: &[Through<'_>], complete: bool) -> String {
    let mut said: Vec<String> = through
        .iter()
        .map(|t| {
            let which = match t.of {
                of if !complete => format!("one of the {of} reported alternatives"),
                1 => "its only alternative".to_owned(),
                of if t.closest && t.decided => format!("the closest of {of} failing alternatives"),
                of => format!("one of {of} failing alternatives"),
            };
            format!(
                "in {}/{} at {}, {which}",
                crate::text::visible(&t.applicator.code),
                t.index,
                crate::text::at(&masked_pointer(&t.applicator.instance))
            )
        })
        .collect();
    let applicator = matches!(problem.code.as_str(), "anyOf" | "oneOf");
    if !complete && applicator && problem.details.is_none() {
        said.push("the evaluator gave no detail of its alternatives within its limits".into());
    } else if !complete && !through.is_empty() {
        said.push(
            "the evaluator's detail is incomplete, so another alternative may be closer".into(),
        );
    }
    said.iter().map(|s| format!("; {s}")).collect()
}

/// Pointers in the order a reader looks for them: token by token, array
/// indexes as numbers, so `/items/2` comes before `/items/10`, and other
/// tokens by their UTF-16 units, as the SDK orders whole pointers; a
/// pointer before the pointers within it. The SDK orders pointers as text,
/// which puts `/items/10` first.
fn pointer_order(a: &Pointer, b: &Pointer) -> std::cmp::Ordering {
    let (a, b): (Vec<u16>, Vec<u16>) = (a.utf16_units().collect(), b.utf16_units().collect());
    let slash = u16::from(b'/');
    let index = |token: &[u16]| {
        token
            .iter()
            .all(|u| (u16::from(b'0')..=u16::from(b'9')).contains(u))
            && (token.len() == 1 || token.first() != Some(&u16::from(b'0')))
    };
    let mut tokens = a.split(|u| *u == slash).zip(b.split(|u| *u == slash));
    let unequal = tokens.find_map(|(a, b)| {
        let order = if !a.is_empty() && !b.is_empty() && index(a) && index(b) {
            a.len().cmp(&b.len()).then_with(|| a.cmp(b))
        } else {
            a.cmp(b)
        };
        order.is_ne().then_some(order)
    });
    unequal.unwrap_or_else(|| {
        let count = |units: &[u16]| units.iter().filter(|u| **u == slash).count();
        count(&a).cmp(&count(&b))
    })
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

fn problem(
    problem: &ValueProblem,
    value: &JsonValue,
    document: &ConformantDocument,
    view: ProblemView,
) -> Problem {
    let at = value.at_pointer(&problem.instance);
    let keyword = keyword(problem);
    Problem {
        pointer: problem.instance.clone(),
        place: value
            .locate(&problem.instance)
            .map(|at| Place::new(value.original_source(), &at)),
        code: problem.code.clone(),
        output_schema: None,
        output_reference: None,
        null_type_at: None,
        forbidden_member: (problem.code == "not")
            .then(|| {
                let rule = operand(problem, schemas(problem, document))?;
                if rule.members()?.count() != 1 {
                    return None;
                }
                let mut required = rule.get("required")?.elements()?;
                let name = required.next()?.as_str()?;
                required.next().is_none().then(|| name.to_owned())
            })
            .flatten(),
        keyword: keyword.to_owned(),
        message: at
            .and_then(|at| {
                let schemas = schemas(problem, document);
                if view == ProblemView::InvokeInput
                    && let Some(ValueProblemDetails::Enum { choices }) = &problem.details
                {
                    let shown = preview_enum(at.text());
                    let (shown_choices, left) = crate::output::shown_items(choices);
                    let choices: Vec<_> = shown_choices
                        .iter()
                        .map(|choice| preview_enum(choice))
                        .collect();
                    let more = if left == 0 {
                        String::new()
                    } else {
                        format!(", and {left} more")
                    };
                    return Some(format!(
                        "{shown} is not one of {}{more}",
                        choices.join(", ")
                    ));
                }
                explanation(problem, at, schemas)
            })
            .unwrap_or_else(|| problem.message.clone()),
        scalar: at.and_then(|at| scalar_in_place_of(problem, at)),
        secondary: false,
        alternatives: vec![],
    }
}

fn preview_enum(value: &str) -> String {
    let value = crate::text::compact(value);
    let end = value.char_indices().nth(64);
    let shown = end.map_or(value.as_ref(), |(end, _)| &value[..end]);
    let more = if end.is_some() { "..." } else { "" };
    format!("{}{more}", crate::text::visible(shown))
}

/// The one scalar type the evaluator says the whole value must be, when the
/// value is an object: a type problem at the root naming a single scalar.
fn scalar_in_place_of(problem: &ValueProblem, at: JsonRef<'_>) -> Option<&'static str> {
    let Some(ValueProblemDetails::Type { expected }) = &problem.details else {
        return None;
    };
    if problem.instance.as_str() != Some("") || at.kind() != JsonKind::Object {
        return None;
    }
    match expected.as_slice() {
        [one] => ["string", "integer", "number", "boolean"]
            .into_iter()
            .find(|scalar| one == scalar),
        _ => None,
    }
}

/// The hint after a value that fails only because it is an object where the
/// operation's `side` takes one scalar, the value itself (provider F8, ci
/// F18): the option again, with a placeholder for that value. The value
/// typed is never repeated, since a value can be a secret.
pub(crate) fn scalar_hint(outcome: &Outcome, side: &str, operation: &str) -> Option<String> {
    let Outcome::Fails { problems, .. } = outcome else {
        return None;
    };
    let [only] = problems.as_slice() else {
        return None;
    };
    let (noun, placeholder) = match only.scalar? {
        "string" => ("the string", crate::text::shell("\"<text>\"").into_owned()),
        "integer" => ("the integer", "'<integer>'".to_owned()),
        "number" => ("the number", "'<number>'".to_owned()),
        _ => ("the boolean", "'<boolean>'".to_owned()),
    };
    Some(format!(
        "the {side} of {} is {noun} itself, not an object holding it: --{side} {placeholder}",
        crate::text::visible(operation)
    ))
}

/// The text the problem's schema location points into: the document, unless
/// the schema came from an external resource, which ob does not hold.
fn schemas<'a>(problem: &ValueProblem, document: &'a ConformantDocument) -> Option<JsonRef<'a>> {
    // Diagnostic pointers may be relative to a different physical owner.
    (!document.uses_native_references() && problem.schema.retrieval_uri.is_none())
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
pub(crate) fn described(
    problem: &ValueProblem,
    it: String,
    schemas: Option<JsonRef<'_>>,
) -> Option<String> {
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
        ("pattern", _) => {
            let pattern = operand(problem, schemas)?.as_str()?;
            format!(
                "{it} does not match the pattern {}",
                crate::text::visible(pattern)
            )
        }
        ("multipleOf", _) => {
            let of = operand(problem, schemas)?;
            format!("{it} is not a multiple of {}", of.text())
        }
        ("uniqueItems", _) => format!("{it} has repeated items"),
        ("anyOf", _) => "the value satisfies none of the alternatives".to_owned(),
        ("oneOf", Some(D::Matched { alternatives })) => {
            let named: Vec<String> = alternatives.iter().map(|i| format!("oneOf/{i}")).collect();
            format!(
                "the value satisfies {}, and must satisfy only one",
                crate::text::series(&named, "and")
            )
        }
        ("oneOf", _) => "the value does not satisfy exactly one of the alternatives".to_owned(),
        ("not", _) => "the value satisfies a schema it must not".to_owned(),
        ("falseSchema", _) => disallowed_member(problem, schemas)
            .unwrap_or_else(|| "no value is allowed here".to_owned()),
        _ => return None,
    })
}

/// The value of the keyword a problem reports, in the schema's text, when ob
/// holds it: the SDK gives no fact for some keywords, and says only that the
/// assertion fails (choice 77). Schema text alone, never the value checked.
fn operand<'a>(problem: &ValueProblem, schemas: Option<JsonRef<'a>>) -> Option<JsonRef<'a>> {
    schemas?.at_pointer(&problem.schema.pointer)
}

/// A size bound with its unit, agreeing in number: `1 character`,
/// `2 characters`. The bound is the schema's numeric token as spelled.
fn count(bound: &str, unit: &str) -> String {
    let one = bound.parse::<f64>().is_ok_and(|n| n == 1.0);
    format!("{bound} {unit}{}", if one { "" } else { "s" })
}

/// The JSON Schema keyword a problem is labelled with in text, in place of
/// the rule ('ob validate --help'): the SDK's code, which names the keyword
/// that failed, except for a false schema, where it is the keyword whose
/// subschema is false, or `false` itself for a whole schema that is.
fn keyword(problem: &ValueProblem) -> &str {
    match problem.code.as_str() {
        "falseSchema" => false_schema(problem).map_or("false", |(keyword, _)| keyword),
        code => code,
    }
}

/// Keywords whose value is one subschema, and those whose value is a map or
/// a list of them.
const ONE: [&str; 12] = [
    "additionalProperties",
    "unevaluatedProperties",
    "items",
    "additionalItems",
    "unevaluatedItems",
    "contains",
    "propertyNames",
    "not",
    "if",
    "then",
    "else",
    "contentSchema",
];
const MANY: [&str; 8] = [
    "properties",
    "patternProperties",
    "dependentSchemas",
    "dependencies",
    "prefixItems",
    "allOf",
    "anyOf",
    "oneOf",
];

/// Where the false schema a problem names sits: the keyword whose subschema
/// it is, such as additionalProperties, or properties for a member's, and
/// the JSON Pointer of the schema object holding that keyword. The pointer
/// is read from the root of the schema it is in: an operation's input or
/// output, or a schemas entry, in the document. `None` when the false
/// schema is a whole schema (that root, or one a reference reaches through
/// $defs), or sits where no schema root is known.
fn false_schema(problem: &ValueProblem) -> Option<(&'static str, String)> {
    let pointer = problem.schema.pointer.as_str()?;
    let tokens: Vec<&str> = pointer.split('/').skip(1).collect();
    let mut i = match (problem.schema.retrieval_uri.is_some(), tokens.as_slice()) {
        // A resource of its own, such as a challenge's schema, is one schema.
        (true, _) => 0,
        (false, ["schemas", _, ..]) => 2,
        (false, ["operations", _, "input" | "output", ..]) => 3,
        _ => return None,
    };
    let mut found = None;
    while let Some(&token) = tokens.get(i) {
        let object = || tokens[..i].iter().map(|t| format!("/{t}")).collect();
        if let Some(keyword) = ONE.into_iter().find(|k| *k == token) {
            found = Some((keyword, object()));
            i += 1;
        } else if let Some(keyword) = MANY.into_iter().find(|k| *k == token)
            && i + 1 < tokens.len()
        {
            found = Some((keyword, object()));
            i += 2;
        } else if matches!(token, "$defs" | "definitions") && i + 1 < tokens.len() {
            found = None;
            i += 2;
        } else {
            return None;
        }
    }
    found
}

/// A member a false schema rules out: the evaluator locates the false schema
/// under one of the keywords that apply to an object's members, and the
/// value's pointer ends at the member. A close name the schema object
/// declares under properties is suggested.
fn disallowed_member(problem: &ValueProblem, schemas: Option<JsonRef<'_>>) -> Option<String> {
    let (_, name) = problem.instance.as_str()?.rsplit_once('/')?;
    let name = name.replace("~1", "/").replace("~0", "~");
    let (keyword, object) = false_schema(problem)?;
    if !matches!(
        keyword,
        "additionalProperties" | "unevaluatedProperties" | "properties" | "patternProperties"
    ) {
        return None;
    }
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

pub(crate) fn undefined_message(detail: &UndefinedResult) -> String {
    match detail.location.as_ref() {
        Some(origin) if origin.retrieval_uri.is_none() => format!(
            "{} (schema at {})",
            detail.message,
            crate::text::at(&origin.pointer)
        ),
        _ => detail.message.clone(),
    }
}

fn no_verdict(detail: &NoVerdict, document: &ConformantDocument) -> Outcome {
    // An absent resource is named by the reference that reaches it.
    let reference = detail
        .location
        .as_ref()
        .filter(|at| {
            !document.uses_native_references()
                && at.retrieval_uri.is_none()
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
            Some(uri) => {
                format!("the evaluator could not reach {uri}, which the document does not contain")
            }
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
        K::LimitExceeded { resource } => ("limit-exceeded", resource.clone()),
        K::Cancelled => ("cancelled", "cancelled".to_owned()),
        K::Resolution {
            cause: ResolutionFailureKind::ResourceUnavailable { .. },
        } => ("resource-unavailable", "resource-unavailable".to_owned()),
        _ => ("evaluator-failure", "preparation-failure".to_owned()),
    };
    // The SDK's text for a limit tells an SDK caller which field to raise;
    // a CLI user can raise nothing, so a limit reads in ob's words, from the
    // structured failure (e2e5-ci F1).
    let message = match &failure.kind {
        K::LimitExceeded { resource } => format!(
            "{}, so ob cannot check the value; {}",
            crate::schema::limit_reached(resource).unwrap_or_else(|| {
                "preparing the schema reached a fixed limit of ob's schema evaluator".to_owned()
            }),
            crate::schema::LIMIT_NOT_AT_FAULT
        ),
        _ => failure.to_string(),
    };
    Outcome::NoVerdict {
        reason: reason.to_owned(),
        code,
        message,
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
            .expect("a 0.2 document");
        let document = loaded.validation.conformant().expect("conformant");
        let side = Side::input(&document.operations()[0]);
        let value = JsonValue::parse(value).unwrap();
        let words = |outcome| match outcome {
            Outcome::Fails { problems, .. } => problems.into_iter().map(|p| p.message).collect(),
            _ => panic!("the value fails"),
        };
        let Some(Ok(prepared)) = &side.0 else {
            panic!("prepared")
        };
        (
            words(side.check(&value, &document)),
            words(judged(&prepared.explain(&value), None, &document)),
        )
    }

    /// Problems in an array come in the order of its indexes, as numbers,
    /// each before the problems within it; with the value at hand or not.
    #[test]
    fn problems_follow_array_indexes_as_numbers() {
        let schema = r#"{"type":"array","items":{"type":"object","required":["a"],"properties":{"b":{"type":"string"}}}}"#;
        let items: Vec<String> = (0..12).map(|_| r#"{"b":1}"#.to_owned()).collect();
        let value = format!("[{}]", items.join(","));
        let text =
            format!(r#"{{"openbindings":"0.2.0","operations":{{"o":{{"input":{schema}}}}}}}"#);
        let loaded = crate::obi::Versioned::from_bytes(text.into_bytes())
            .loaded("doc")
            .expect("a 0.2 document");
        let document = loaded.validation.conformant().expect("conformant");
        let side = Side::input(&document.operations()[0]);
        let value = JsonValue::parse(&value).unwrap();
        let Some(Ok(prepared)) = &side.0 else {
            panic!("prepared")
        };
        let pointers = |outcome| match outcome {
            Outcome::Fails { problems, .. } => problems
                .into_iter()
                .map(|p: Problem| crate::text::at(&p.pointer))
                .collect::<Vec<_>>(),
            _ => panic!("the value fails"),
        };
        let mut expected = Vec::new();
        for i in 0..12 {
            expected.push(format!("/{i}"));
            expected.push(format!("/{i}/b"));
        }
        assert_eq!(pointers(side.check(&value, &document)), expected);
        assert_eq!(
            pointers(judged(&prepared.explain(&value), None, &document)),
            expected
        );
        let order = |a: &str, b: &str| {
            let pointer =
                |text: &str| Pointer::from_utf16(&text.encode_utf16().collect::<Vec<_>>()).unwrap();
            pointer_order(&pointer(a), &pointer(b))
        };
        assert!(order("/2", "/10").is_lt());
        assert!(order("", "/0").is_lt());
        assert!(order("/a/9", "/a/10/x").is_lt());
        // A token that is no index, such as one with a leading zero or a
        // member name, keeps the SDK's order.
        assert!(order("/01", "/1").is_lt());
        assert!(order("/b", "/a").is_gt());
        assert!(order("/10", "/a").is_lt());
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

    // provider F9, contracts F10, dogfood C2: a false schema's problem is
    // labelled in text by the keyword whose subschema is false, `false` for
    // a whole schema. AL-206 uses the keyword in JSON for an extra member.
    #[test]
    fn a_false_schema_is_labelled_by_the_keyword_that_holds_it() {
        for (schema, value, label) in [
            (
                r#"{"additionalProperties":false}"#,
                r#"{"a":1}"#,
                "additionalProperties",
            ),
            (
                r#"{"unevaluatedProperties":false}"#,
                r#"{"a":1}"#,
                "unevaluatedProperties",
            ),
            (
                r#"{"properties":{"items":false}}"#,
                r#"{"items":1}"#,
                "properties",
            ),
            (
                r#"{"patternProperties":{"^x":false}}"#,
                r#"{"xy":1}"#,
                "patternProperties",
            ),
            (r#"{"items":false}"#, "[1]", "items"),
            (r#"{"prefixItems":[false]}"#, "[1]", "prefixItems"),
            (
                r#"{"properties":{"a":{"properties":{"b":{"items":false}}}}}"#,
                r#"{"a":{"b":[1]}}"#,
                "items",
            ),
            (r##"{"$ref":"#/schemas/Never"}"##, "{}", "false"),
            (
                r##"{"$defs":{"no":false},"properties":{"a":{"$ref":"#/operations/o/input/$defs/no"}}}"##,
                r#"{"a":1}"#,
                "false",
            ),
            ("false", "1", "false"),
        ] {
            let text = format!(
                r#"{{"openbindings":"0.2.0","operations":{{"o":{{"input":{schema}}}}},"schemas":{{"Never":false}}}}"#
            );
            let loaded = crate::obi::Versioned::from_bytes(text.into_bytes())
                .loaded("doc")
                .expect("a 0.2 document");
            let document = loaded.validation.conformant().expect("conformant");
            let side = Side::input(&document.operations()[0]);
            let value = JsonValue::parse(value).unwrap();
            let Outcome::Fails { problems, .. } = side.check(&value, &document) else {
                panic!("{schema} fails");
            };
            let labels: Vec<_> = problems
                .iter()
                .map(|p| (p.code.as_str(), p.keyword.as_str()))
                .collect();
            let code = match label {
                "additionalProperties" | "properties" => label,
                _ => "falseSchema",
            };
            assert_eq!(labels, [(code, label)], "{schema}");
        }
    }

    // provider F8, ci F18: an object given where the schema takes one scalar
    // for the whole value gets a hint with a placeholder, never the value.
    #[test]
    fn an_object_in_place_of_a_whole_scalar_hints_the_value_itself() {
        let hint = |schema: &str, value: &str| {
            let text = format!(
                r#"{{"openbindings":"0.2.0","operations":{{"get":{{"input":{schema}}}}}}}"#
            );
            let loaded = crate::obi::Versioned::from_bytes(text.into_bytes())
                .loaded("doc")
                .expect("a 0.2 document");
            let document = loaded.validation.conformant().expect("conformant");
            let side = Side::input(&document.operations()[0]);
            let value = JsonValue::parse(value).unwrap();
            scalar_hint(&side.check(&value, &document), "input", "get")
        };
        assert_eq!(
            hint(r#"{"type":"string"}"#, r#"{"taskId":"private-t1"}"#).as_deref(),
            Some(
                r#"the input of get is the string itself, not an object holding it: --input '"<text>"'"#
            )
        );
        assert_eq!(
            hint(r#"{"type":"integer"}"#, "{}").as_deref(),
            Some(
                "the input of get is the integer itself, not an object holding it: --input '<integer>'"
            )
        );
        for (schema, value) in [
            // Not an object, more than one type, or a problem below the root.
            (r#"{"type":"string"}"#, "[1]"),
            (r#"{"type":["string","number"]}"#, "{}"),
            (r#"{"type":"object"}"#, "1"),
            (r#"{"properties":{"id":{"type":"string"}}}"#, r#"{"id":{}}"#),
            (r#"{"type":"string","minLength":1}"#, r#""""#),
        ] {
            assert_eq!(hint(schema, value), None, "{schema} {value}");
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

    // e2e3 consumer F6, newcomer F10: inline text that is not JSON gets a
    // hint: @ before a file of that name, or the text as a JSON string for an
    // option that takes a value; text begun as JSON gets none.
    #[test]
    fn inline_text_that_is_not_json_hints_a_file_or_a_string() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("schema.json");
        std::fs::write(&file, "{}").unwrap();
        let file = file.to_str().unwrap();
        // A temporary directory's name may need quoting, as one on Windows
        // does for its leading `@`.
        let reads = crate::text::shell(&format!("@{file}")).into_owned();
        let unread = |argument: &str| {
            let error = read(argument, "--input", Some(2)).expect_err("not JSON");
            (error.message, error.hint)
        };
        assert_eq!(
            unread("t1"),
            (
                "--input 2 is not JSON: expected true, false or null at byte 1".to_owned(),
                Some(r#"--input '"<text>"' gives a JSON string"#.to_owned())
            )
        );
        assert_eq!(
            unread(file).1,
            Some(format!("--input {reads} reads the file"))
        );
        for begun in ["{type:string}", "[1,", r#""t1"#, " {"] {
            assert_eq!(
                unread(begun).1.as_deref(),
                Some("correct the JSON at the reported byte"),
                "{begun}"
            );
        }
        // A schema or kind data is never a string; a positional is shown alone.
        assert_eq!(hint("--data", "target", Takes::Object), None);
        assert_eq!(
            hint("<schema>", file, Takes::Object),
            Some(format!("{reads} reads the file"))
        );
    }

    // e2e3 consumer C3: a value that is not JSON is named by its argument
    // (STYLE S4), `--input 2` or `--input file <path>`, its byte counted from
    // the start of the argument's text, as ob invoke counts it.
    #[test]
    fn a_value_that_is_not_json_is_named_by_its_argument() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("values.json");
        let argument = format!("@{}", path.to_str().unwrap());
        let label = format!("--input file {}", path.to_str().unwrap());
        for (text, message) in [
            (
                "{} {",
                format!("{label} is not JSON: expected a quoted object member name at byte 4"),
            ),
            (
                "1 [2,,3]",
                format!("{label} is not JSON: expected a JSON value at byte 5"),
            ),
            (
                "[1][2]",
                format!("{label} needs whitespace between its values, at byte 3"),
            ),
            (" ", format!("{label} holds no JSON value")),
        ] {
            std::fs::write(&path, text).unwrap();
            let error = read(&argument, "--input", None).expect_err("unread");
            assert_eq!(error.message, message, "{text:?}");
            assert_eq!(
                error.hint.as_deref(),
                Some(match text {
                    "[1][2]" => "separate the JSON values with whitespace",
                    " " => "supply a JSON value",
                    _ => "correct the JSON at the reported byte",
                })
            );
        }
        let error = sequence(&b"1 2 {x"[..], "standard input", "--input 3").unwrap_err();
        assert_eq!(
            error.message,
            "--input 3 is not JSON: expected a quoted object member name at byte 5"
        );
    }

    #[test]
    fn a_decisive_bad_value_does_not_wait_for_end_of_input() {
        let error = sequence(FirstChunk(Some(b"1 \n}")), "pipe", "--input 1").unwrap_err();
        assert_eq!(
            error.message,
            "--input 1 is not JSON: expected a JSON value at byte 3"
        );
    }

    /// Each problem's line for one value checked against an operation's
    /// output schema in a document with `schemas`, by ob with the value at
    /// hand and as the SDK reports it during a call.
    fn lines(output: &str, schemas: &str, value: &str) -> (Vec<String>, Vec<String>) {
        let text = format!(
            r#"{{"openbindings":"0.2.0","operations":{{"o":{{"output":{output}}}}},"schemas":{schemas}}}"#
        );
        let loaded = crate::obi::Versioned::from_bytes(text.into_bytes())
            .loaded("doc")
            .expect("a 0.2 document");
        let document = loaded.validation.conformant().expect("conformant");
        let side = Side::output(&document.operations()[0]);
        let value = JsonValue::parse(value).unwrap();
        let lines = |outcome| match outcome {
            Outcome::Fails { problems, .. } => problems.iter().map(|p| p.line(None)).collect(),
            _ => panic!("the value fails"),
        };
        let Some(Ok(prepared)) = &side.0 else {
            panic!("prepared")
        };
        (
            lines(side.check(&value, &document)),
            lines(judged(&prepared.explain(&value), None, &document)),
        )
    }

    /// AL-006, AL-042: an output that fails a failed anyOf, or a oneOf no
    /// alternative satisfied, is named at its deepest failing location, in
    /// the alternative that came closest, which is said with the others'
    /// failing, with the value at hand or not. The shapes are adoption
    /// round 2's: Galaxy's planet, GitHub's archived_by beside type null,
    /// GitHub's contents in another representation, and NWS's forecast.
    #[test]
    fn a_failed_alternative_is_named_at_its_deepest_failing_location() {
        let galaxy = r##"{"anyOf":[{"type":"object","required":["satellites"],"properties":{"satellites":{"type":"array","items":{"$ref":"#/schemas/satellite"}}}},{"type":"string"}]}"##;
        let satellite = r#"{"satellite":{"type":"object","properties":{"orbit":{"type":"object","properties":{"planet":{"type":"object"}}}}}}"#;
        let (at_hand, during_call) = lines(
            galaxy,
            satellite,
            r#"{"satellites":[{"orbit":{"planet":null}}]}"#,
        );
        let within = "; in anyOf/0 at /, the closest of 2 failing alternatives";
        assert_eq!(
            (at_hand, during_call),
            (
                vec![format!(
                    "at /satellites/0/orbit/planet: type: null is not an object{within}"
                )],
                vec![format!(
                    "at /satellites/0/orbit/planet: type: the value is not an object{within}"
                )],
            )
        );
        let labels = r##"{"type":"array","items":{"type":"object","properties":{"labels":{"type":"array","items":{"oneOf":[{"type":"string"},{"type":"object","properties":{"name":{"type":"string"},"archived_by":{"allOf":[{"$ref":"#/schemas/user"}],"type":"null"}}}]}}}}}"##;
        let (at_hand, _) = lines(
            labels,
            r#"{"user":{"type":"object","properties":{"login":{"type":"string"}}}}"#,
            r#"[{"labels":[{"name":"bug","archived_by":null}]}]"#,
        );
        assert_eq!(
            at_hand,
            [
                "at /0/labels/0/archived_by: type: null is not an object; in oneOf/1 at /0/labels/0, the closest of 2 failing alternatives"
            ]
        );
        // Every alternative reaches /type but the directory's, which is an
        // array; of those, the symlink's has the fewest problems and comes
        // before the submodule's.
        let entry = |kind: &str, extra: &str| {
            format!(
                r#"{{"type":"object","required":["type","name"{extra}],"properties":{{"type":{{"enum":["{kind}"]}},"name":{{"type":"string"}}}}}}"#
            )
        };
        let contents = format!(
            r#"{{"anyOf":[{{"type":"string"}},{{"oneOf":[{{"type":"array"}},{},{},{}]}}]}}"#,
            entry("file", r#","encoding","content""#),
            entry("symlink", r#","target""#),
            entry("submodule", r#","submodule_git_url""#),
        );
        let (at_hand, _) = lines(
            &contents,
            "{}",
            r#"{"type":"dir","name":"api","entries":[]}"#,
        );
        let within = "; in anyOf/1 at /, the closest of 2 failing alternatives; in oneOf/2 at /, one of 4 failing alternatives";
        assert_eq!(
            at_hand,
            [
                format!(r#"at /: required: "target" is missing{within}"#),
                format!(r#"at /type: enum: the string is not one of "symlink"{within}"#),
            ]
        );
        let forecast = r#"{"anyOf":[
            {"type":"object","properties":{"properties":{"type":"object","properties":{"periods":{"type":"array","items":{"type":"object","properties":{
                "temperatureTrend":{"enum":["rising","falling"]},"windDirection":{"enum":["N","S"]}}}}}}}},
            {"type":"object","required":["@context","periods"]},
            {"type":"string","contentEncoding":"base64"}]}"#;
        let (at_hand, _) = lines(
            forecast,
            "{}",
            r#"{"properties":{"periods":[{"temperatureTrend":null,"windDirection":"N"},{"temperatureTrend":null,"windDirection":""}]}}"#,
        );
        let within = "; in anyOf/0 at /, the closest of 3 failing alternatives";
        assert_eq!(
            at_hand,
            [
                format!(
                    r#"at /properties/periods/0/temperatureTrend: enum: null is not one of "rising", "falling"{within}"#
                ),
                format!(
                    r#"at /properties/periods/1/temperatureTrend: enum: null is not one of "rising", "falling"{within}"#
                ),
                format!(
                    r#"at /properties/periods/1/windDirection: enum: the string is not one of "N", "S"{within}"#
                ),
            ]
        );
    }

    /// The closest alternative reaches deepest, then has the fewest
    /// problems of its own, then comes first. A oneOf several alternatives
    /// satisfy names them, and an alternative that is the only one says so.
    #[test]
    fn the_closest_alternative_is_the_deepest_then_the_fewest_then_the_first() {
        let only = |output: &str, value: &str| lines(output, "{}", value).0;
        assert_eq!(
            only(
                r#"{"anyOf":[{"required":["a","b"]},{"required":["c"]}]}"#,
                "{}"
            ),
            [
                r#"at /: required: "c" is missing; in anyOf/1 at /, the closest of 2 failing alternatives"#
            ]
        );
        assert_eq!(
            only(r#"{"anyOf":[{"type":"string"},{"type":"integer"}]}"#, "{}"),
            [
                "at /: type: the object is not a string; in anyOf/0 at /, one of 2 failing alternatives"
            ]
        );
        assert_eq!(
            only(
                r#"{"oneOf":[{"type":"integer"},{"minimum":0},{"type":"string"}]}"#,
                "1"
            ),
            ["at /: oneOf: the value satisfies oneOf/0 and oneOf/1, and must satisfy only one"]
        );
        assert_eq!(
            only(
                r#"{"anyOf":[{"properties":{"a":{"type":"string"}}}],"type":"object"}"#,
                r#"{"a":1}"#
            ),
            ["at /a: type: 1 is not a string; in anyOf/0 at /, its only alternative"]
        );
    }

    /// A wide anyOf keeps evidence for 99 alternatives. When the evaluator
    /// reaches its limit, another alternative may be closer, and some later
    /// items may have no alternative details left.
    #[test]
    fn incomplete_detail_of_alternatives_is_said() {
        let wide = (0..1000)
            .map(|i| format!(r#"{{"const":{i}}}"#))
            .collect::<Vec<_>>()
            .join(",");
        let (at_hand, _) = lines(&format!(r#"{{"anyOf":[{wide}]}}"#), "{}", r#""x""#);
        assert_eq!(
            at_hand,
            [
                "at /: const: the string is not the value the schema requires; in anyOf/0 at /, one of the 99 reported alternatives; the evaluator's detail is incomplete, so another alternative may be closer"
            ]
        );
        // 34 items and two alternatives each pass the evaluator's 100
        // problems: 33 items keep their alternatives.
        let items = r#"{"type":"array","items":{"anyOf":[{"type":"string"},{"type":"null"}]}}"#;
        let value = format!("[{}]", vec!["1"; 34].join(","));
        let (at_hand, _) = lines(items, "{}", &value);
        let reached = "; in anyOf/0 at /0, one of the 2 reported alternatives; the evaluator's detail is incomplete, so another alternative may be closer";
        assert_eq!(at_hand.len(), 34);
        assert_eq!(
            at_hand[0],
            format!("at /0: type: 1 is not a string{reached}")
        );
        let cut: Vec<_> = at_hand
            .iter()
            .filter(|line| line.contains("gave no detail"))
            .collect();
        assert_eq!(cut.len(), 1, "{at_hand:?}");
    }
}
