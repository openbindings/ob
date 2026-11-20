use super::*;
use openbindings::{JsonRef, JsonValue};
use openbindings_context::{Context, ContextChallenge};
use std::io::{IsTerminal, Read};
pub(super) fn interactive() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

#[cfg(unix)]
pub(super) struct Echo(Option<rustix::termios::Termios>);
#[cfg(unix)]
impl Drop for Echo {
    fn drop(&mut self) {
        if let Some(old) = self.0.take() {
            let _ = rustix::termios::tcsetattr(
                io::stdin(),
                rustix::termios::OptionalActions::Now,
                &old,
            );
            let _ = writeln!(io::stderr());
        }
    }
}
#[cfg(unix)]
pub(super) fn hidden(hide: bool) -> Result<Echo> {
    use rustix::termios::*;
    if !hide {
        return Ok(Echo(None));
    }
    let old = tcgetattr(io::stdin()).map_err(|_| Error::usage("cannot disable terminal echo"))?;
    let mut new = old.clone();
    new.local_modes
        .remove(LocalModes::ECHO | LocalModes::ECHONL);
    tcsetattr(io::stdin(), OptionalActions::Now, &new)
        .map_err(|_| Error::usage("cannot disable terminal echo"))?;
    Ok(Echo(Some(old)))
}
#[cfg(windows)]
pub(super) use super::windows::hidden;
#[cfg(not(any(unix, windows)))]
pub(super) fn hidden(hide: bool) -> Result<()> {
    if hide {
        Err(Error::new(
            3,
            "ERR_REFUSED",
            "private terminal input is unavailable; supply context from @FILE",
        ))
    } else {
        Ok(())
    }
}

// Stdin may switch from operation input to a challenge after an attempt
// guarantees no effect. One cancellation-safe reader serves both. A pending
// read stays available to the next consumer instead of stealing its answer.
struct TerminalInput {
    remaining: Vec<u8>,
    pending: Option<tokio::sync::oneshot::Receiver<Result<Vec<u8>>>>,
}
static TERMINAL: tokio::sync::Mutex<TerminalInput> = tokio::sync::Mutex::const_new(TerminalInput {
    remaining: Vec::new(),
    pending: None,
});
impl TerminalInput {
    async fn next(&mut self) -> Result<Vec<u8>> {
        if !self.remaining.is_empty() {
            return Ok(std::mem::take(&mut self.remaining));
        }
        if self.pending.is_none() {
            self.pending = Some(reader_job(|| {
                let mut bytes = vec![0; 8192];
                let n = io::stdin().lock().read(&mut bytes)?;
                bytes.truncate(n);
                Ok(bytes)
            })?);
        }
        let next = self
            .pending
            .as_mut()
            .expect("installed terminal reader")
            .await;
        self.pending = None;
        next.map_err(|_| Error::usage("terminal reader stopped"))?
    }
}
pub(super) async fn terminal_chunk() -> Result<Vec<u8>> {
    TERMINAL.lock().await.next().await
}
pub(super) async fn line(question: &str, hide: bool) -> Result<String> {
    let _echo = hidden(hide)?;
    {
        let mut err = io::stderr().lock();
        write!(err, "{question}")?;
        err.flush()?;
    }
    let mut reader = TERMINAL.lock().await;
    let mut line = vec![];
    loop {
        let mut chunk = reader.next().await?;
        if chunk.is_empty() && line.is_empty() {
            return Err(Error::new(3, "ERR_REFUSED", "terminal input ended"));
        }
        let complete = chunk.is_empty() || chunk.contains(&b'\n');
        if let Some(n) = chunk.iter().position(|b| *b == b'\n') {
            reader.remaining = chunk.split_off(n + 1);
        }
        if line.len() + chunk.len() > openbindings::JsonLimits::default().max_bytes {
            return Err(Error::usage("terminal value exceeds the JSON size limit"));
        }
        line.extend_from_slice(&chunk);
        if complete {
            break;
        }
    }
    let text = String::from_utf8(line).map_err(|_| Error::usage("terminal input is not UTF-8"))?;
    Ok(text.trim_end_matches(['\r', '\n']).into())
}
pub(super) async fn confirm(question: &str, default: bool) -> Result<bool> {
    if !interactive() {
        return Ok(false);
    }
    let answer = line(question, false).await?;
    Ok(if answer.trim().is_empty() {
        default
    } else {
        matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    })
}

pub(super) async fn acquire(challenge: &ContextChallenge) -> Result<Context> {
    let schema = challenge.schema();
    let schema = branch(schema.value().view()).await?;
    let Some(props) = schema.get("properties").and_then(JsonRef::members) else {
        return context::parse(
            line("  context (JSON object; not echoed):", true)
                .await?
                .as_bytes(),
        );
    };
    let mut json = String::from("{");
    for prop in props {
        let name = prop.name.as_str().unwrap_or_else(|| prop.name.text());
        let required = schema
            .get("required")
            .and_then(JsonRef::elements)
            .is_some_and(|mut items| items.any(|v| v.as_string() == prop.name.as_string()));
        if let Some(answer) = property(name, prop.value, required).await? {
            if json.len() > 1 {
                json.push(',');
            }
            if json.len() + prop.name.text().len() + answer.len() + 2
                > openbindings::JsonLimits::default().max_bytes
            {
                return Err(Error::usage("context exceeds the JSON size limit"));
            }
            json.push_str(prop.name.text());
            json.push(':');
            json.push_str(&answer);
        }
    }
    json.push('}');
    context::parse(json.as_bytes())
}
async fn property(name: &str, spec: JsonRef<'_>, required: bool) -> Result<Option<String>> {
    if let Some(ann) = spec
        .get("oauth2")
        .filter(|v| v.kind() == openbindings::JsonKind::Object)
        && confirm(
            &format!(
                "Sign in through your browser for {}? [y/N] ",
                text::visible(name)
            ),
            false,
        )
        .await?
    {
        let annotation = serde_json::from_str(ann.text())
            .map_err(|_| Error::usage("cannot read the OAuth annotation"))?;
        if let Some(token) = oauth::acquire(&annotation).await? {
            return Ok(Some(quoted(&token)));
        }
        // The browser did not finish: the token can still be typed.
    }
    let desc = spec
        .get("description")
        .and_then(JsonRef::as_str)
        .unwrap_or("")
        .trim_end_matches('.');
    // A writeOnly value is a secret (context, Security): it is typed without
    // echo. Any other value is shown as it is typed, so a typo can be seen.
    let secret = spec.get("writeOnly").and_then(JsonRef::as_bool) == Some(true);
    let note = match (text::visible(desc), secret) {
        (desc, true) if desc.is_empty() => " (not echoed)".to_owned(),
        (desc, true) => format!(" ({desc}; not echoed)"),
        (desc, false) if desc.is_empty() => String::new(),
        (desc, false) => format!(" ({desc})"),
    };
    // An echoed answer follows the prompt on its line; a hidden one ends it.
    let space = if secret { "" } else { " " };
    let answer = line(&format!("  {}{note}:{space}", text::visible(name)), secret).await?;
    if answer.is_empty() && !required {
        return Ok(None);
    }
    let text = if spec.get("type").and_then(JsonRef::as_str) == Some("string") {
        quoted(&answer)
    } else {
        JsonValue::parse(&answer).map_err(|_| Error::usage("expected a JSON value"))?;
        answer
    };
    Ok(Some(text))
}
async fn branch(mut schema: JsonRef<'_>) -> Result<JsonRef<'_>> {
    while let Some(branches) = schema
        .get("oneOf")
        .or_else(|| schema.get("anyOf"))
        .filter(|v| v.elements().is_some())
    {
        let choices = branches
            .elements()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, b)| {
                format!(
                    "{}) {}",
                    i + 1,
                    text::visible(
                        b.get("title")
                            .and_then(JsonRef::as_str)
                            .unwrap_or("alternative")
                    )
                )
            })
            .collect::<Vec<_>>();
        writeln!(io::stderr(), "  {}", choices.join("   "))?;
        schema = line("> ", false)
            .await?
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| branches.element(i))
            .ok_or_else(|| Error::usage("choose a listed alternative"))?;
    }
    Ok(schema)
}
