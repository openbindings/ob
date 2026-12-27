//! Descriptor data schemas are independent JSON Schema resources.
use ob_validate::kind_data::{BASE, Unprepared};
use openbindings::{
    ExternalSchema, ExternalSchemas, JsonKind, JsonRef, JsonValue, Pointer, PreparedSchema,
    ValueOutcome, ValueProblem, ValueProblemDetails,
};
use openbindings_json_schema_evaluator::{DefaultEvaluator, DefaultValidator};

/// A kind's data schema, prepared, with its source kept so that a failure
/// can say what the schema expects: the pattern a string must match, or
/// the forms the data may take.
pub(crate) struct KindSchema {
    prepared: PreparedSchema<DefaultValidator>,
    schema: JsonValue,
}

/// Why a kind's data schema is not one ob can use: the SDK's reason, a
/// limit in ob's words, as a value's check gives it (choice 79).
fn unusable(failure: &openbindings::PreparationFailure) -> String {
    match crate::values::unprepared(failure) {
        crate::values::Outcome::NoVerdict { message, .. } => message,
        _ => failure.to_string(),
    }
}
/// Why the SDK did not admit a kind's data schema.
fn unadmitted(error: &openbindings::ExternalSchemaError) -> String {
    match &error.kind {
        openbindings::ExternalSchemaErrorKind::Limit { resource } => {
            crate::schema::limit_reached(resource).unwrap_or_else(|| error.to_string())
        }
        _ => error.to_string(),
    }
}

pub(crate) fn prepare(schema: JsonValue) -> Result<KindSchema, String> {
    let prepared = ob_validate::kind_data::prepare(schema.clone()).map_err(|why| match why {
        Unprepared::Admission(error) => unadmitted(&error),
        Unprepared::Preparation(failure) => unusable(&failure),
    })?;
    Ok(KindSchema { prepared, schema })
}

/// The part of a kind's data schema at `at`, a JSON Pointer in it, prepared
/// where it stands, with the references it makes into the rest.
pub(crate) fn prepare_at(schema: &JsonValue, at: &str) -> Result<KindSchema, String> {
    const PART: &str = "urn:openbindings:kind-data-part";
    let fragment = percent_encoding::utf8_percent_encode(at, percent_encoding::NON_ALPHANUMERIC);
    let reference = crate::json::quoted(&format!("{BASE}#{fragment}"));
    let resources = [
        (BASE, Ok(schema.clone())),
        (PART, JsonValue::parse(format!("{{\"$ref\":{reference}}}"))),
    ];
    let mut documents = Vec::new();
    for (uri, document) in resources {
        documents.push(ExternalSchema {
            uri: uri.into(),
            document: document.map_err(|_| "cannot admit the kind's data schema")?,
        });
    }
    let prepared = ExternalSchemas::new(documents)
        .map_err(|e| unadmitted(&e))?
        .prepare(PART, &DefaultEvaluator::new())
        .map_err(|e| unusable(&e))?;
    Ok(KindSchema {
        prepared,
        schema: schema.clone(),
    })
}

/// How deep a failing form is explained through the form it aims at.
const FORM_DEPTH: usize = 4;

impl KindSchema {
    /// The SDK's verdict alone, for validation summaries.
    pub(crate) fn evaluate(&self, value: &JsonValue) -> ValueOutcome {
        self.prepared.evaluate(value)
    }

    /// The SDK's verdict, with each problem's message in plain words naming
    /// what the schema expects. A failure of a set of forms that the value
    /// aims at one of, by having its required members, is explained as that
    /// form's own problems.
    pub(crate) fn explain(&self, value: &JsonValue) -> ValueOutcome {
        self.explained(value, FORM_DEPTH)
    }

    /// The SDK's verdict, its problems never worded from the value, which
    /// may be a secret.
    pub(crate) fn unworded(&self, value: &JsonValue) -> ValueOutcome {
        self.prepared.explain(value)
    }

    fn explained(&self, value: &JsonValue, depth: usize) -> ValueOutcome {
        let mut outcome = self.prepared.explain(value);
        if let ValueOutcome::Fails { problems, .. } = &mut outcome {
            *problems = std::mem::take(problems)
                .into_iter()
                .flat_map(|p| self.expected(p, value, depth))
                .collect();
        }
        outcome
    }

    fn expected(&self, mut p: ValueProblem, value: &JsonValue, depth: usize) -> Vec<ValueProblem> {
        let schema = self.schema.view();
        let Some(node) = value.view().at_pointer(&p.instance) else {
            return vec![p];
        };
        let keyword = schema.at_pointer(&p.schema.pointer);
        let message = match (p.code.as_str(), keyword) {
            ("pattern", _) => crate::values::explanation(&p, node, Some(schema)).map(|message| {
                let example = parent(&p.schema.pointer)
                    .and_then(|at| schema.at_pointer(&at))
                    .and_then(|s| s.get("examples"))
                    .and_then(|e| e.elements()?.find_map(|e| e.as_str()))
                    .map(|e| format!("; for example {e}"))
                    .unwrap_or_default();
                format!("{message}{example}")
            }),
            ("oneOf" | "anyOf", Some(forms)) if depth > 0 => {
                match self.aimed(&p, forms, node, depth) {
                    Some(problems) => return problems,
                    None => forms_message(&p.code, forms, node),
                }
            }
            _ => None,
        };
        p.message = message
            .or_else(|| match &p.details {
                Some(ValueProblemDetails::Required { member }) => Some(format!(
                    "required property {} is missing",
                    crate::json::quoted(member)
                )),
                _ => crate::values::explanation(&p, node, Some(schema)),
            })
            .unwrap_or(p.message);
        vec![p]
    }

    /// The problems of the one form `node` aims at, when it has the required
    /// members of exactly one, located in the whole value.
    fn aimed(
        &self,
        p: &ValueProblem,
        forms: JsonRef<'_>,
        node: JsonRef<'_>,
        depth: usize,
    ) -> Option<Vec<ValueProblem>> {
        let members = node.members()?.collect::<Vec<_>>();
        let has = |name: &str| {
            members
                .iter()
                .any(|m| m.name.as_str().as_deref() == Some(name))
        };
        let mut aimed = forms.elements()?.filter(|form| {
            let required = required(*form);
            !required.is_empty() && required.iter().all(|name| has(name))
        });
        let form = aimed.next()?;
        if aimed.next().is_some() {
            return None;
        }
        let ValueOutcome::Fails { problems, .. } = prepare(form.to_owned())
            .ok()?
            .explained(&node.to_owned(), depth - 1)
        else {
            return None;
        };
        let base = p.instance.as_str()?;
        problems
            .into_iter()
            .map(|mut inner| {
                inner.instance = format!("{base}{}", inner.instance.as_str()?).parse().ok()?;
                Some(inner)
            })
            .collect::<Option<Vec<_>>>()
            .filter(|problems| !problems.is_empty())
    }
}

/// The pointer to the schema object holding the keyword at `at`.
fn parent(at: &Pointer) -> Option<Pointer> {
    at.as_str()?.rsplit_once('/')?.0.parse().ok()
}

/// The members a form requires, in its order.
fn required(form: JsonRef<'_>) -> Vec<std::borrow::Cow<'_, str>> {
    form.get("required")
        .and_then(|r| r.elements())
        .into_iter()
        .flatten()
        .filter_map(|name| name.as_str())
        .collect()
}

/// The forms a value may take, each named by the members it requires, or else its
/// type, and by its title or description: `origin (Reference the document at a URL)`.
fn forms_message(code: &str, forms: JsonRef<'_>, node: JsonRef<'_>) -> Option<String> {
    let named = forms
        .elements()?
        .map(|form| {
            let said = |name: &str| Some(form.get(name)?.as_str()?.into_owned());
            let members = required(form).join(" and ");
            match (members.is_empty(), said("title")) {
                (false, Some(title)) => format!("{members} ({title})"),
                (false, None) => members,
                (true, Some(title)) => title,
                (true, None) => {
                    let of = match said("type").as_deref() {
                        Some("object") => "an object",
                        Some("array") => "an array",
                        Some("string") => "a string",
                        Some("number") => "a number",
                        Some("integer") => "a whole number",
                        Some("boolean") => "true or false",
                        Some("null") => "null",
                        _ => "another form",
                    };
                    match said("description") {
                        Some(what) => format!("{of} ({})", what.trim_end_matches('.')),
                        None => of.to_owned(),
                    }
                }
            }
        })
        .collect::<Vec<_>>();
    let list = match named.split_last()? {
        (last, []) => last.clone(),
        (last, rest) => format!("{} or {last}", rest.join(", ")),
    };
    let it = match node.kind() {
        JsonKind::Object => "the object",
        JsonKind::Array => "the array",
        JsonKind::String => "the string",
        _ => "the value",
    };
    Some(if code == "oneOf" {
        format!("{it} is not exactly one of the accepted forms: {list}")
    } else {
        format!("{it} is none of the accepted forms: {list}")
    })
}

/// A problem in words. Each problem's message is already plain: [prepare]
/// rewrote it.
pub(crate) fn detail(problem: &ValueProblem) -> String {
    problem.message.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A form that requires no member is named by its type, and by what the schema
    /// says of it.
    #[test]
    fn a_form_without_a_required_member_is_named_by_its_type() {
        let says = |forms: &str, value: &str| {
            let schema = JsonValue::parse(format!("{{\"oneOf\":{forms}}}")).unwrap();
            let schema = prepare(schema).unwrap();
            let ValueOutcome::Fails { problems, .. } =
                schema.explain(&JsonValue::parse(value).unwrap())
            else {
                panic!("{forms} accepts {value}")
            };
            detail(&problems[0])
        };
        let forms = r#"[{"type":"string","pattern":"^a","description":"A name."},
            {"type":"array","minItems":1},{"type":"object","required":["const"]},
            {"title":"Nothing","type":"null"},{"enum":[1]}]"#;
        assert_eq!(
            says(forms, "\"b\""),
            "the string is not exactly one of the accepted forms: a string (A name), an array, const, Nothing or another form"
        );
    }
}
