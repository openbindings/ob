use super::*;
use crate::{
    kind_data::KindSchema,
    service::{OwnRequest, prompt as answers, without_a_call},
};
use openbindings::ValueOutcome;
use openbindings_context::{Context, ContextChallenge};
use std::borrow::Cow;

pub(super) fn terminal() -> bool {
    answers::interactive()
}
/// The answer to one of ob invoke's terminal prompts, which ask every
/// question of a source command. A failure to answer, such as the end of the
/// input, has no code here: the Operation Invoker's codes are a call's.
fn ask<T>(
    prompt: impl Future<Output = std::result::Result<T, crate::service::Error>>,
) -> Result<T> {
    runtime()?.block_on(prompt).map_err(|e| Error {
        code: String::new(),
        ..e.into()
    })
}
const SOURCE_HINT: &str =
    "answer at a terminal, or give the options that answer the question (see --help)";
fn line(label: &str, hidden: bool, eof_hint: &str) -> Result<String> {
    if !terminal() {
        return Err(Error::refuse(format!(
            "a terminal is required to answer {}",
            text::visible(label)
        ))
        .hint(eof_hint));
    }
    ask(answers::line(
        &format!("{} ", text::visible(label)),
        hidden,
        eof_hint,
    ))
}
/// Say why an answer is not one ob can use; the prompt asks for it again.
fn again(why: impl std::fmt::Display) {
    let _ = writeln!(crate::output::stderr(), "  {why}; enter it again");
}
pub(super) fn yes(label: &str, eof_hint: &str) -> Result<bool> {
    consent(label, eof_hint).map_err(|error| error.coded(""))
}

pub(super) fn consent(label: &str, eof_hint: &str) -> Result<bool> {
    if !terminal() {
        return Ok(false);
    }
    let question = format!("{} [y/N] ", text::visible(label));
    let answer = runtime()?.block_on(answers::line(&question, false, eof_hint))?;
    Ok(matches!(answer.to_ascii_lowercase().as_str(), "y" | "yes"))
}
/// What a kind says one of its jobs on a source would run.
pub(super) struct Execution<'a> {
    pub provider: &'a Provider,
    /// The job, as a reader names it: `check` or `pull`.
    pub job: &'a str,
    /// The source's key.
    pub source: &'a str,
    /// The kind's own sentence.
    pub sentence: &'a str,
}
/// Whether what executes is confirmed, saying first what it is: the kind and
/// the provider whose words the sentence is, the job and the source (STYLE
/// S4). A run that prints nothing (-q) still asks, and says what it asks
/// about; with no question to ask, it says nothing.
pub(super) fn confirmed(execution: &Execution<'_>, m: &ArgMatches) -> Result<bool> {
    let confirmed = flag(m, "yes");
    if !flag(m, "quiet") || !confirmed && terminal() {
        let _ = writeln!(
            crate::output::stderr(),
            "{}",
            answers::disclosure(
                execution.provider,
                execution.job,
                execution.source,
                execution.sentence
            )
        );
    }
    Ok(confirmed || yes("Run it?", answers::CONFIRM_HINT)?)
}
/// The refusal of an execution not confirmed (STYLE S4).
pub(super) fn unconfirmed() -> Error {
    Error::refuse("execution was not confirmed; nothing was written")
        .hint("give --yes to confirm the disclosed execution")
}
pub(super) fn choose(options: &[&str], label: &str) -> Result<usize> {
    choose_described(
        &options.iter().map(|o| (*o, None)).collect::<Vec<_>>(),
        label,
    )
}
/// A numbered menu; each choice may carry the schema's own description of
/// it, shown under its title.
fn choose_described(options: &[(&str, Option<Cow<'_, str>>)], label: &str) -> Result<usize> {
    if options.is_empty() {
        return Err(Error::refuse(format!(
            "no choices are available for {}",
            text::visible(label)
        ))
        .hint("supply a value explicitly or ask the provider to correct its choices"));
    }
    let width = options.len().to_string().len();
    for (i, (word, description)) in options.iter().enumerate() {
        let _ = writeln!(
            crate::output::stderr(),
            "  {:>width$}  {}",
            i + 1,
            text::visible(word)
        );
        if let Some(description) = description {
            let _ = writeln!(
                crate::output::stderr(),
                "  {:width$}  {}",
                "",
                text::visible(description)
            );
        }
    }
    // With one choice, Enter takes it, and the prompt says so.
    let only = options.len() == 1;
    let label = if only {
        format!("{label} [1]")
    } else {
        label.to_owned()
    };
    loop {
        let answer = line(&label, false, SOURCE_HINT)?;
        if only && answer.trim().is_empty() {
            return Ok(0);
        }
        let chosen = answer
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .filter(|i| *i < options.len())
            .or_else(|| options.iter().position(|(o, _)| *o == answer));
        match chosen {
            Some(i) => return Ok(i),
            None => {
                let _ = writeln!(crate::output::stderr(), "  choose 1 to {}", options.len());
            }
        }
    }
}
/// Source data from answers to the kind's schema: its titled forms as a
/// menu, then its members, never the raw schema (ob kind <kind> shows it).
/// An answer ob cannot use is asked for again, as ob invoke asks: one that
/// is not the JSON its schema needs, or that its schema rejects.
pub(super) fn data(schema: &JsonValue) -> Result<JsonValue> {
    let form = Form {
        schema: schema.view(),
        at: String::new(),
        label: "Data".into(),
        private: false,
    };
    form.fill(schema, 0)
}
/// A place in the kind's schema that a value is asked for.
struct Form<'a> {
    schema: JsonRef<'a>,
    /// Its JSON Pointer in the kind's schema.
    at: String,
    label: String,
    private: bool,
}
impl<'a> Form<'a> {
    fn within(&self, schema: JsonRef<'a>, at: &str, label: &str) -> Form<'a> {
        Form {
            schema,
            at: format!("{}/{at}", self.at),
            label: label.to_owned(),
            private: self.private,
        }
    }
    fn fill(mut self, root: &JsonValue, depth: usize) -> Result<JsonValue> {
        let schema = self.schema;
        self.private |= schema.get("writeOnly").and_then(JsonRef::as_bool) == Some(true);
        if depth < 32 {
            let forms = ["oneOf", "anyOf"]
                .into_iter()
                .find_map(|keyword| Some((keyword, schema.get(keyword)?.elements()?)));
            if let Some((keyword, branches)) = forms {
                let titled: Vec<_> = branches
                    .enumerate()
                    .filter_map(|(i, b)| Some((i, b, b.get("title")?.as_str()?)))
                    .collect();
                if !titled.is_empty() {
                    let options: Vec<_> = titled
                        .iter()
                        .map(|(_, b, title)| {
                            (&**title, b.get("description").and_then(JsonRef::as_str))
                        })
                        .collect();
                    let (i, branch, _) = titled[choose_described(&options, "Choose a form:")?];
                    let chosen = self.within(branch, &format!("{keyword}/{i}"), &self.label);
                    return chosen.fill(root, depth + 1);
                }
                // With no titled form to choose, the value is asked for
                // whole: the alternatives constrain it, and its members
                // alone could not say which one it takes.
                if let Some(title) = schema.get("title").and_then(JsonRef::as_str) {
                    self.label = title.into_owned();
                }
            } else if let Some(properties) = schema.get("properties").and_then(JsonRef::members) {
                let mut members = Vec::new();
                for (index, p) in properties.enumerate() {
                    let name = p.name.as_str().ok_or_else(|| {
                        Error::usage(format!(
                            "property {} in {}/properties has a name that is not Unicode text",
                            index + 1,
                            text::visible(&self.at)
                        ))
                        .hint("ask the kind provider to correct the property name")
                    })?;
                    let required = schema
                        .get("required")
                        .and_then(JsonRef::elements)
                        .is_some_and(|mut a| a.any(|x| x.as_str().as_deref() == Some(&*name)));
                    if !required && !yes(&format!("Supply {name}?"), SOURCE_HINT)? {
                        continue;
                    }
                    let title = p.value.get("title").and_then(JsonRef::as_str);
                    let title = title.as_deref().unwrap_or(&name);
                    let at = format!("properties/{}", segment(&name));
                    let value = self.within(p.value, &at, title).fill(root, depth + 1)?;
                    members.push(format!("{}:{}", p.name.text(), value.text()));
                }
                return crate::document_limits::value(format!("{{{}}}", members.join(",")))
                    .map_err(|e| Error::usage(e.to_string()));
            }
        }
        if let Some(v) = schema.get("const") {
            return Ok(v.to_owned());
        }
        self.ask(root)
    }
    /// The value itself: a string as typed where the schema takes one, and
    /// otherwise JSON, or `@FILE`, read as --data @FILE is (choice 77). A
    /// secret is only typed: a file named for one would be read unseen.
    fn ask(&self, root: &JsonValue) -> Result<JsonValue> {
        let text = self.schema.get("type").and_then(JsonRef::as_str).as_deref() == Some("string");
        let file = !text && !self.private;
        let label = text::visible(&self.label);
        let question = if text {
            format!("{}:", self.label)
        } else if file {
            format!("{} (JSON, or @FILE):", self.label)
        } else {
            format!("{} (JSON):", self.label)
        };
        let prepared = crate::kind_data::prepare_at(root, &self.at).ok();
        loop {
            let answer = line(&question, self.private, SOURCE_HINT)?;
            let value = if text {
                string(&answer)?
            } else if file && answer.len() > 1 && answer.starts_with('@') {
                match context::read_value(&answer, &label) {
                    Ok(value) => value,
                    Err(e) => {
                        let mut stderr = crate::output::stderr();
                        let _ = writeln!(stderr, "  {}", e.message);
                        for hint in &e.hints {
                            let _ = writeln!(stderr, "hint: {hint}");
                        }
                        continue;
                    }
                }
            } else if let Ok(value) = crate::document_limits::value(answer) {
                value
            } else {
                again(format_args!("{label} takes a JSON value"));
                continue;
            };
            let problems = prepared.as_ref().map(|p| self.problems(p, &value));
            match problems.filter(|problems| !problems.is_empty()) {
                None => return Ok(value),
                Some(problems) => again(format_args!(
                    "{label} fails the kind's schema: {}",
                    problems.join("; ")
                )),
            }
        }
    }
    /// Why the value fails the schema here; none when it satisfies it, or
    /// when the schema gives no verdict. A secret is never worded back.
    fn problems(&self, prepared: &KindSchema, value: &JsonValue) -> Vec<String> {
        let outcome = if self.private {
            prepared.unworded(value)
        } else {
            prepared.explain(value)
        };
        let ValueOutcome::Fails { problems, .. } = outcome else {
            return vec![];
        };
        problems
            .iter()
            .map(|p| {
                let detail = text::visible(&crate::kind_data::detail(p)).into_owned();
                match p.instance.as_str() {
                    Some("") => detail,
                    _ => format!("{detail} (at {})", text::at(&p.instance)),
                }
            })
            .collect()
    }
}
/// The kind's source-data schema, as `provider` describes it, prepared to
/// check data with.
pub(super) fn prepare(provider: &Provider, schema: &JsonValue) -> Result<KindSchema> {
    crate::kind_data::prepare(schema.clone()).map_err(|why| {
        unchecked(
            provider,
            &format!("the schema is not one ob can use: {why}"),
        )
    })
}
/// Data ob cannot check against the kind's source-data schema: a refusal,
/// since the schema is at fault and not the data.
fn unchecked(provider: &Provider, why: &str) -> Error {
    let id = provider.origin();
    let delegate = id != "built-in";
    let through = if delegate {
        format!(" through delegate {}", text::visible(id))
    } else {
        String::new()
    };
    let error = Error::refuse(format!(
        "cannot check the data against {}'s source-data schema{through}: {why}; nothing was written",
        text::visible(provider.kind())
    ));
    if delegate {
        error.hint(crate::install::bridge::owner_step(
            id,
            "correct its source-data schema",
        ))
    } else {
        error.hint("ask the kind's publisher to correct its source-data schema")
    }
}
/// Source data, given or answered, against the kind's source-data schema,
/// with each problem as ob validate --kinds reports one for binding data.
/// `way` is the next step for data the schema rejects; without one, it is the
/// schema.
pub(super) fn validate(
    provider: &Provider,
    prepared: &KindSchema,
    value: &JsonValue,
    way: Option<String>,
) -> Result<()> {
    let kind = provider.kind();
    match prepared.explain(value) {
        ValueOutcome::Satisfies => Ok(()),
        ValueOutcome::Fails { problems, .. } => {
            let mut message = format!(
                "{}: source data does not satisfy the kind's schema",
                text::visible(kind)
            );
            for p in problems {
                let detail = crate::kind_data::detail(&p);
                message.push_str(&format!(
                    "\n  at {}: {}",
                    text::at(&p.instance),
                    text::visible(&detail)
                ));
            }
            Err(Error::usage(message).hint(way.unwrap_or_else(|| {
                let kind = text::shell(kind);
                format!("ob kind {kind} shows the source-data schema")
            })))
        }
        _ => Err(unchecked(provider, "the schema gives no verdict")),
    }
}
pub(super) fn challenge(
    challenge: &ContextChallenge,
    provider: &Provider,
    key: &str,
    hint: String,
) -> Result<Context> {
    let message = challenge.message();
    let message = message.as_str();
    let message = text::visible(message.as_deref().unwrap_or("the kind needs context"));
    let origin = if provider.origin() == "built-in" {
        provider.kind().to_owned()
    } else {
        format!("delegate {}", text::visible(provider.origin()))
    };
    let schema = challenge.schema();
    let label = format!(
        "{origin} asks for context for source {}: {message}",
        text::visible(key)
    );
    if !terminal() {
        // The schema to supply is a detail of the error line (S2).
        let mut error = Error::refuse(label).coded("CONTEXT_REQUIRED").hint(hint);
        for line in schema.value().text().lines() {
            error = error.detail(text::visible(line));
        }
        return Err(error);
    }
    let _ = writeln!(crate::output::stderr(), "{label}");
    // The challenge's schema is a resource of its own: no document takes
    // part in checking an answer against it.
    let document = openbindings::validate_document(r#"{"openbindings":"0.2.0","operations":{}}"#)
        .ok()
        .and_then(|v| v.conformant())
        .ok_or_else(|| Error::refuse("cannot check the answers"))?;
    // A source command asks for each member as the schema names it.
    let answer = answers::acquire(
        challenge,
        &origin,
        &document,
        None,
        false,
        &[],
        Default::default(),
    );
    ask(without_a_call(OwnRequest::SourceCommand, answer)).map(|answer| answer.value)
}

#[cfg(test)]
#[test]
fn an_empty_choice_names_the_question_and_an_explicit_value() {
    let error = choose_described(&[], "source kind").unwrap_err();
    assert!(
        error
            .message
            .contains("no choices are available for source kind")
    );
    assert!(
        error
            .hints
            .iter()
            .any(|hint| hint.contains("supply a value explicitly"))
    );
}

#[cfg(test)]
#[test]
fn an_unrepresentable_property_identifies_its_position_in_the_form() {
    let schema = JsonValue::parse(r#"{"properties":{"\ud800":{}}}"#).unwrap();
    let error = data(&schema).err().unwrap();
    assert!(
        error
            .message
            .contains("property 1 in /properties has a name that is not Unicode text")
    );
    assert!(
        error
            .hints
            .iter()
            .any(|hint| hint.contains("ask the kind provider to correct the property name"))
    );
}

#[cfg(test)]
#[test]
fn a_missing_terminal_names_the_question_and_its_noninteractive_answer() {
    if terminal() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "sources::prompt::a_missing_terminal_names_the_question_and_its_noninteractive_answer"])
            .stdin(std::process::Stdio::null()).output().unwrap();
        assert!(out.status.success());
        return;
    }
    let error = line("Source URL?", false, "give the location with --location").unwrap_err();
    assert!(
        error
            .text()
            .contains("terminal is required to answer Source URL?")
    );
    assert!(error.hints.iter().any(|h| h.contains("--location")));
}
