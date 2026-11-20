use super::*;
use openbindings::{ExternalSchema, ExternalSchemas, JsonLimits, ValueOutcome};
use openbindings_context::{Context, ContextChallenge};
use std::io::{BufRead, IsTerminal, Read};

pub(super) fn terminal() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}
fn line(label: &str, hidden: bool) -> Result<String> {
    if !terminal() {
        return Err(Error::refuse("a terminal is required for this answer"));
    }
    #[cfg(unix)]
    let restore = if hidden { Some(NoEcho::new()?) } else { None };
    #[cfg(not(unix))]
    if hidden {
        return Err(Error::refuse(
            "use --context @FILE for private input on this platform",
        ));
    }
    eprint!("{} ", text::visible(label));
    std::io::stderr().flush()?;
    let mut bytes = Vec::new();
    let limit = JsonLimits::default().max_bytes;
    let n = std::io::stdin()
        .lock()
        .take(limit as u64 + 1)
        .read_until(b'\n', &mut bytes)?;
    #[cfg(unix)]
    drop(restore);
    if hidden {
        eprintln!();
    }
    if n == 0 {
        return Err(Error::refuse("the prompt ended without an answer"));
    }
    if n > limit {
        return Err(Error::usage("the answer exceeds the JSON input limit"));
    }
    String::from_utf8(bytes)
        .map(|s| s.trim_end_matches(['\r', '\n']).to_owned())
        .map_err(|_| Error::usage("the answer is not UTF-8"))
}
#[cfg(unix)]
struct NoEcho(rustix::termios::Termios);
#[cfg(unix)]
impl NoEcho {
    fn new() -> Result<Self> {
        use rustix::termios::*;
        let stdin = std::io::stdin();
        let old = tcgetattr(&stdin).map_err(|_| Error::refuse("cannot disable terminal echo"))?;
        let mut t = old.clone();
        t.local_modes.remove(LocalModes::ECHO | LocalModes::ECHONL);
        tcsetattr(&stdin, OptionalActions::Now, &t)
            .map_err(|_| Error::refuse("cannot disable terminal echo"))?;
        Ok(Self(old))
    }
}
#[cfg(unix)]
impl Drop for NoEcho {
    fn drop(&mut self) {
        let _ = rustix::termios::tcsetattr(
            std::io::stdin(),
            rustix::termios::OptionalActions::Now,
            &self.0,
        );
    }
}
pub(super) fn yes(label: &str) -> Result<bool> {
    Ok(terminal()
        && matches!(
            line(&format!("{label} [y/N]"), false)?
                .to_ascii_lowercase()
                .as_str(),
            "y" | "yes"
        ))
}
pub(super) fn consent(executes: bool, what: &str, yes_flag: bool) -> Result<()> {
    if !executes {
        return Ok(());
    }
    eprintln!("{}", text::visible(what));
    if yes_flag || yes("Run it?")? {
        Ok(())
    } else {
        Err(Error::refuse("execution was not confirmed")
            .hint("give --yes to confirm the disclosed execution"))
    }
}
pub(super) fn choose(options: &[&str], label: &str) -> Result<usize> {
    if options.is_empty() {
        return Err(Error::refuse("no choices are available"));
    }
    for (i, word) in options.iter().enumerate() {
        eprintln!("  {}  {}", i + 1, text::visible(word));
    }
    let answer = line(label, false)?;
    answer
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_sub(1))
        .filter(|i| *i < options.len())
        .or_else(|| options.iter().position(|o| *o == answer))
        .ok_or_else(|| Error::usage("choose a listed number or name"))
}
pub(super) fn data(schema: &JsonValue) -> Result<JsonValue> {
    eprintln!("Source data schema\n{}", schema.text());
    fill(schema.view(), "Data", false, 0)
}
fn fill(schema: JsonRef<'_>, label: &str, private: bool, depth: usize) -> Result<JsonValue> {
    let private = private || schema.get("writeOnly").and_then(JsonRef::as_bool) == Some(true);
    if depth < 32 {
        if let Some(branches) = schema
            .get("oneOf")
            .or_else(|| schema.get("anyOf"))
            .and_then(JsonRef::elements)
        {
            let branches: Vec<_> = branches.collect();
            let titles = branches
                .iter()
                .map(|b| {
                    b.get("title")
                        .and_then(JsonRef::as_str)
                        .unwrap_or("JSON value")
                })
                .collect::<Vec<_>>();
            let i = choose(&titles, "Choose a form:")?;
            return fill(branches[i], label, private, depth + 1);
        }
        if let Some(properties) = schema.get("properties").and_then(JsonRef::members) {
            let mut members = Vec::new();
            for p in properties {
                let name = p
                    .name
                    .as_str()
                    .ok_or_else(|| Error::usage("the schema property name is not Unicode text"))?;
                let required = schema
                    .get("required")
                    .and_then(JsonRef::elements)
                    .is_some_and(|mut a| a.any(|x| x.as_str() == Some(name)));
                if !required && !yes(&format!("Supply {name}?"))? {
                    continue;
                }
                let title = p
                    .value
                    .get("title")
                    .and_then(JsonRef::as_str)
                    .unwrap_or(name);
                let value = fill(p.value, title, private, depth + 1)?;
                members.push(format!("{}:{}", p.name.text(), value.text()));
            }
            return JsonValue::parse(format!("{{{}}}", members.join(",")))
                .map_err(|e| Error::usage(e.to_string()));
        }
    }
    if let Some(v) = schema.get("const") {
        return Ok(v.to_owned());
    }
    if schema.get("type").and_then(JsonRef::as_str) == Some("string") {
        return string(&line(&format!("{label}:"), private)?);
    }
    let input = line(&format!("{label} (JSON):"), private)?;
    JsonValue::parse(input).map_err(|_| Error::usage("the answer must be one JSON value"))
}
pub(super) fn validate(schema: &JsonValue, value: &JsonValue) -> Result<()> {
    let uri = "urn:openbindings:ob:source-data";
    let resources = ExternalSchemas::new([ExternalSchema {
        uri: uri.into(),
        document: schema.clone(),
    }])
    .map_err(|_| Error::refuse("the kind returned an unreadable data schema"))?;
    let prepared = resources
        .prepare(
            uri,
            &openbindings_json_schema_evaluator::DefaultEvaluator::new(),
        )
        .map_err(|_| Error::refuse("could not prepare the kind's data schema"))?;
    match prepared.evaluate(value) {
        ValueOutcome::Satisfies => Ok(()),
        ValueOutcome::Fails { .. } => Err(Error::usage(
            "--data does not satisfy the kind's source-data schema",
        )),
        _ => Err(Error::refuse(
            "could not determine whether the data satisfies the kind's schema",
        )),
    }
}
pub(super) fn challenge(
    challenge: &ContextChallenge,
    provider: &Provider,
    key: &str,
    hint: String,
) -> Result<Context> {
    let message = challenge.message();
    let message = text::visible(message.as_str().unwrap_or("the kind needs context"));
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
        return Err(Error::refuse(format!(
            "{label} (CONTEXT_REQUIRED)\n{}",
            schema.value().text()
        ))
        .hint(hint));
    }
    eprintln!("{label}\n{}", schema.value().text());
    context::object(fill(schema.value().view(), "Context", true, 0)?)
}
