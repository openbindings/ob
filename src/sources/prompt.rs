use super::*;
use openbindings::{JsonLimits, ValueOutcome};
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
/// Confirm what executes, saying first what it does. A run that prints
/// nothing (-q) still asks, and says what it asks about; with no question to
/// ask, it says nothing.
pub(super) fn consent(executes: bool, what: &str, m: &ArgMatches) -> Result<()> {
    if !executes {
        return Ok(());
    }
    let confirmed = flag(m, "yes");
    if !flag(m, "quiet") || !confirmed && terminal() {
        eprintln!("{}", text::visible(what));
    }
    if confirmed || yes("Run it?")? {
        Ok(())
    } else {
        Err(Error::refuse("execution was not confirmed")
            .hint("give --yes to confirm the disclosed execution"))
    }
}
pub(super) fn choose(options: &[&str], label: &str) -> Result<usize> {
    choose_described(
        &options.iter().map(|o| (*o, None)).collect::<Vec<_>>(),
        label,
    )
}
/// A numbered menu; each choice may carry the schema's own description of
/// it, shown under its title.
fn choose_described(options: &[(&str, Option<&str>)], label: &str) -> Result<usize> {
    if options.is_empty() {
        return Err(Error::refuse("no choices are available"));
    }
    let width = options.len().to_string().len();
    for (i, (word, description)) in options.iter().enumerate() {
        eprintln!("  {:>width$}  {}", i + 1, text::visible(word));
        if let Some(description) = description {
            eprintln!("  {:width$}  {}", "", text::visible(description));
        }
    }
    // With one choice, Enter takes it, and the prompt says so.
    let only = options.len() == 1;
    let answer = line(
        &if only {
            format!("{label} [1]")
        } else {
            label.to_owned()
        },
        false,
    )?;
    if only && answer.trim().is_empty() {
        return Ok(0);
    }
    answer
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_sub(1))
        .filter(|i| *i < options.len())
        .or_else(|| options.iter().position(|(o, _)| *o == answer))
        .ok_or_else(|| Error::usage("choose a listed number or name"))
}
/// Source data from answers to the kind's schema: its titled forms as a
/// menu, then its members, never the raw schema (ob kind <kind> shows it).
pub(super) fn data(schema: &JsonValue) -> Result<JsonValue> {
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
                    (
                        b.get("title")
                            .and_then(JsonRef::as_str)
                            .unwrap_or("JSON value"),
                        b.get("description").and_then(JsonRef::as_str),
                    )
                })
                .collect::<Vec<_>>();
            let i = choose_described(&titles, "Choose a form:")?;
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
/// Source data, given or answered, against the kind's source-data schema,
/// with each problem as ob validate --kinds reports one for binding data.
pub(super) fn validate(kind: &str, schema: &JsonValue, value: &JsonValue) -> Result<()> {
    let prepared = crate::kind_data::prepare(schema.clone()).map_err(Error::refuse)?;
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
            Err(Error::usage(message).hint(format!(
                "ob kind {} shows the source-data schema",
                text::shell(kind)
            )))
        }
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
        // The schema to supply is a detail of the error line (S2).
        let mut error = Error::refuse(label).coded("CONTEXT_REQUIRED").hint(hint);
        for line in schema.value().text().lines() {
            error = error.detail(text::visible(line));
        }
        return Err(error);
    }
    eprintln!("{label}");
    context::object(fill(schema.value().view(), "Context", true, 0)?)
}
