use super::*;
use crate::kinds::Provider;
use openbindings::{ConformantDocument, ExternalSchema, ExternalSchemas, JsonRef, JsonValue};
use openbindings_context::{Context, ContextChallenge};
use openbindings_json_schema_evaluator::DefaultEvaluator;
use std::{
    collections::{BTreeSet, HashSet},
    io::{IsTerminal, Read},
};
/// Whether a person can answer: standard input and standard error are a
/// terminal.
pub(crate) fn interactive() -> bool {
    static ANSWER: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| stdin_is_terminal() && io::stderr().is_terminal());
    *ANSWER
}
/// Whether standard input is a terminal, asked once, before ob reads it. On
/// Windows the question waits behind a read of the same pipe that another
/// thread has begun: telling an msys terminal from a pipe asks the pipe its
/// name, which waits for the handle's pending read.
pub(crate) fn stdin_is_terminal() -> bool {
    static ANSWER: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| io::stdin().is_terminal());
    *ANSWER
}

#[cfg(unix)]
pub(crate) struct Echo(Option<crate::terminal::Hidden>);
#[cfg(unix)]
impl Drop for Echo {
    fn drop(&mut self) {
        if self.0.take().is_some() {
            let _ = writeln!(crate::output::stderr());
        }
    }
}
#[cfg(unix)]
pub(crate) fn hidden(hide: bool) -> Result<Echo> {
    let hidden = hide.then(crate::terminal::Hidden::new).transpose();
    hidden
        .map(Echo)
        .map_err(|_| Error::usage("cannot disable terminal echo"))
}
#[cfg(windows)]
pub(crate) use super::windows::hidden;
#[cfg(not(any(unix, windows)))]
pub(crate) fn hidden(hide: bool) -> Result<()> {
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
pub(crate) async fn line(question: &str, hide: bool) -> Result<String> {
    let _echo = hidden(hide)?;
    {
        let mut err = crate::output::stderr();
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
/// Said before ob reads `what` from a terminal until its end, so a wait is
/// not silence (STYLE S4); `how` says how, after the place.
pub(crate) fn reading(what: &str, how: &str) -> Result<()> {
    writeln!(
        crate::output::stderr(),
        "reading {what} from the terminal{how}; end with Ctrl-D"
    )?;
    Ok(())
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

/// Whose words a prompt relays (choice 77): the kind's, built in, or those
/// of the delegate that provides it.
pub(crate) fn speaker(provider: &Provider) -> String {
    match provider.origin() {
        "built-in" => text::visible(provider.kind()).into_owned(),
        id => format!("delegate {}", text::visible(id)),
    }
}
/// What the kind says its `job` of `source`, a check, pull or call, runs,
/// named as its words and with the provider it comes from (STYLE S4): the
/// line before the question whether to run it.
pub(crate) fn disclosure(provider: &Provider, job: &str, source: &str, sentence: &str) -> String {
    let from = match provider.origin() {
        "built-in" => "built in".to_owned(),
        id => format!("delegate {}", text::visible(id)),
    };
    format!(
        "{} ({from}) says of its {job} of source {}: {}",
        text::visible(provider.kind()),
        text::visible(source),
        text::visible(sentence)
    )
}
/// Ask for the object a challenge's schema describes. An answer that fails
/// the schema the challenge gives it, or that is not the JSON its type
/// needs, is never used or stored: ob says why, without the value, and asks
/// for it again. What the schema says of a value is `from`'s ([speaker]).
pub(crate) async fn acquire(
    challenge: &ContextChallenge,
    from: &str,
    document: &ConformantDocument,
) -> Result<Context> {
    let schema = challenge.schema();
    let answers = Answers::new(&schema);
    let (schema, at) = branch(schema.value().view()).await?;
    let properties = schema.get("properties").and_then(JsonRef::members);
    // Alternatives with no title to choose by constrain the object, so it is
    // asked for whole.
    let Some(props) = properties.filter(|_| alternatives(schema).is_none()) else {
        loop {
            let answer = line("  context (JSON object; not echoed):", true).await?;
            match context::parse(answer.as_bytes()) {
                Ok(context) => match answers.problems(&at, &answer, document) {
                    None => return Ok(context),
                    Some(problems) => writeln!(
                        crate::output::stderr(),
                        "  the context fails the challenge's schema: {problems}; enter it again"
                    )?,
                },
                Err(e) => writeln!(crate::output::stderr(), "  {}; enter it again", e.message)?,
            }
        }
    };
    // An object of one member that has a title names that member: the
    // branch a person chose, such as "Access token".
    let props: Vec<_> = props.collect();
    let sole = (props.len() == 1)
        .then(|| schema.get("title").and_then(JsonRef::as_str))
        .flatten();
    let mut json = String::from("{");
    for prop in props {
        let name = prop.name.as_str().unwrap_or_else(|| prop.name.text());
        let required = schema
            .get("required")
            .and_then(JsonRef::elements)
            .is_some_and(|mut items| items.any(|v| v.as_string() == prop.name.as_string()));
        let place = format!("{at}/properties/{}", token(name));
        let check = |value: &str| answers.problems(&place, value, document);
        let title = prop.value.get("title").and_then(JsonRef::as_str).or(sole);
        if let Some(answer) = property(name, title, prop.value, required, from, check).await? {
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
/// The members a challenge's schema describes: those named by `properties`
/// or `required` in it, in any of its alternatives, or in a schema these
/// refer to within it.
pub(super) fn described(challenge: &ContextChallenge) -> HashSet<String> {
    let schema = challenge.schema();
    let root = schema.value().view();
    let mut names = HashSet::new();
    let mut followed = HashSet::new();
    let mut pending = vec![root];
    while let Some(schema) = pending.pop() {
        let properties = schema.get("properties").and_then(JsonRef::members);
        let required = schema.get("required").and_then(JsonRef::elements);
        names.extend(
            (properties.into_iter().flatten().map(|m| m.name))
                .chain((required.into_iter().flatten()).filter(|v| v.as_string().is_some()))
                .map(|name| name.as_str().unwrap_or_else(|| name.text()).to_owned()),
        );
        for keyword in ["oneOf", "anyOf", "allOf"] {
            let branches = schema.get(keyword).and_then(JsonRef::elements);
            pending.extend(branches.into_iter().flatten());
        }
        if let Some(reference) = schema.get("$ref").and_then(JsonRef::as_str)
            && followed.insert(reference)
        {
            pending.extend(within(root, reference));
        }
    }
    names
}
/// What an object holding the members `has` lacks of what a challenge's
/// schema requires: for each alternative the schema offers, the members
/// `required` names in it, in what `allOf` and a `$ref` within it add, and
/// in the branch it takes of each `oneOf` or `anyOf`, less those `has`
/// holds. Empty when an alternative lacks nothing, or when the schema
/// offers more alternatives, or takes more schemas to read, than a hint can
/// name.
pub(super) fn lacking(challenge: &ContextChallenge, has: &HashSet<String>) -> Vec<Vec<String>> {
    let schema = challenge.schema();
    let root = schema.value().view();
    let mut walk = Lacking {
        root,
        has,
        budget: Lacking::SCHEMAS,
    };
    match walk.of(root) {
        Some(sets) if !sets.iter().any(BTreeSet::is_empty) => sets
            .into_iter()
            .map(|set| set.into_iter().collect())
            .collect(),
        _ => Vec::new(),
    }
}
/// The alternatives a schema offers, each as the members it requires that
/// the object lacks; none requires every member another does.
type Alternatives = Vec<BTreeSet<String>>;
struct Lacking<'a, 'h> {
    root: JsonRef<'a>,
    has: &'h HashSet<String>,
    /// The schemas left to read, so a reference cycle, or a schema reached
    /// many ways, ends the walk.
    budget: usize,
}
impl<'a> Lacking<'a, '_> {
    const SCHEMAS: usize = 256;
    /// The most alternatives a hint names.
    const MOST: usize = 8;
    fn of(&mut self, schema: JsonRef<'a>) -> Option<Alternatives> {
        self.budget = self.budget.checked_sub(1)?;
        if schema.as_bool() == Some(false) {
            return Some(Vec::new());
        }
        let required = schema.get("required").and_then(JsonRef::elements);
        let own = (required.into_iter().flatten())
            .filter(|v| v.as_string().is_some())
            .map(|v| v.as_str().unwrap_or_else(|| v.text()).to_owned())
            .filter(|name| !self.has.contains(name))
            .collect();
        let mut sets = vec![own];
        let all = schema.get("allOf").and_then(JsonRef::elements);
        let referred = schema
            .get("$ref")
            .and_then(JsonRef::as_str)
            .and_then(|reference| within(self.root, reference));
        for part in all.into_iter().flatten().chain(referred) {
            let part = self.of(part)?;
            sets = Self::both(&sets, &part)?;
        }
        for keyword in ["oneOf", "anyOf"] {
            let Some(branches) = schema.get(keyword).and_then(JsonRef::elements) else {
                continue;
            };
            let mut either = Vec::new();
            for branch in branches {
                for set in self.of(branch)? {
                    either = Self::add(either, set)?;
                }
            }
            sets = Self::both(&sets, &either)?;
        }
        Some(sets)
    }
    /// What meeting one alternative of `a` and one of `b` takes.
    fn both(a: &Alternatives, b: &Alternatives) -> Option<Alternatives> {
        let mut sets = Vec::new();
        for x in a {
            for y in b {
                sets = Self::add(sets, x.union(y).cloned().collect())?;
            }
        }
        Some(sets)
    }
    /// `set` as one more alternative, leaving out one that requires all
    /// another does and more.
    fn add(mut sets: Alternatives, set: BTreeSet<String>) -> Option<Alternatives> {
        if sets.iter().any(|s| s.is_subset(&set)) {
            return Some(sets);
        }
        sets.retain(|s| !set.is_subset(s));
        sets.push(set);
        (sets.len() <= Self::MOST).then_some(sets)
    }
}
/// The value a reference `#` with a JSON Pointer identifies in `root`.
fn within<'a>(root: JsonRef<'a>, reference: &str) -> Option<JsonRef<'a>> {
    let pointer = percent_encoding::percent_decode_str(reference.strip_prefix('#')?)
        .decode_utf8()
        .ok()?;
    root.at_pointer(&pointer.parse().ok()?)
}
/// A JSON Pointer reference token (RFC 6901).
fn token(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}
/// The challenge's schema, supplied to the evaluator under a name of ob's
/// own so a property's schema is checked where it stands, with the
/// references it makes into the rest of the schema. Supplying a schema
/// fetches nothing.
struct Answers(ExternalSchema);
const CHALLENGE: &str = "https://challenge.ob.invalid/schema";
const ANSWER: &str = "https://challenge.ob.invalid/answer";
impl Answers {
    fn new(schema: &openbindings::JsonObject) -> Self {
        Self(ExternalSchema {
            uri: CHALLENGE.into(),
            document: schema.value().clone(),
        })
    }
    /// Why `value` fails the schema at `place`, a JSON Pointer into the
    /// challenge's schema; `None` when it satisfies it, or when the schema
    /// gives no verdict, which leaves the value for the kind to judge.
    fn problems(&self, place: &str, value: &str, document: &ConformantDocument) -> Option<String> {
        let reference = format!("{CHALLENGE}#{}", fragment(place));
        let wrapper = JsonValue::parse(format!("{{\"$ref\":{}}}", quoted(&reference))).ok()?;
        let schemas = ExternalSchemas::new([
            self.0.clone(),
            ExternalSchema {
                uri: ANSWER.into(),
                document: wrapper,
            },
        ])
        .ok()?;
        let prepared = schemas.prepare(ANSWER, &DefaultEvaluator::new()).ok()?;
        let value = JsonValue::parse(value).ok()?;
        // An answer may be a secret, typed without echo, so a problem never
        // words it from the value, which would repeat a number back.
        match crate::values::judged(&prepared.explain(&value), None, document) {
            crate::values::Outcome::Fails(problems) => Some(
                problems
                    .iter()
                    .map(|p| text::visible(&p.message).into_owned())
                    .collect::<Vec<_>>()
                    .join("; "),
            ),
            _ => None,
        }
    }
}
/// A JSON Pointer as a URI fragment: every byte outside the fragment's
/// unreserved set percent-encoded (RFC 3986 3.5, RFC 6901 6).
fn fragment(pointer: &str) -> String {
    let mut out = String::new();
    for byte in pointer.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/!$&'()*+,;=:@".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
/// Ask for one member's value. Its description, which is where a producer
/// says how to obtain the value and what form it takes (context document),
/// is relayed on a line of its own, as `from`'s words, so none of it reads as
/// ob's. The prompt names the value as its schema does, by its title, with
/// the member's name; with no title, by the member's name.
async fn property(
    name: &str,
    title: Option<&str>,
    spec: JsonRef<'_>,
    required: bool,
    from: &str,
    check: impl Fn(&str) -> Option<String>,
) -> Result<Option<String>> {
    let shown = text::visible(title.unwrap_or(name));
    if let Some(ann) = spec
        .get("oauth2")
        .filter(|v| v.kind() == openbindings::JsonKind::Object)
    {
        // The question names the hosts the annotation gives, so the person
        // knows where the sign-in goes before saying yes (choice 79).
        let read: Option<serde_json::Value> = serde_json::from_str(ann.text()).ok();
        let hosts = read.as_ref().map(oauth::hosts).unwrap_or_default();
        let at = match hosts.as_slice() {
            [] => String::new(),
            hosts => format!(" at {}", text::visible(&text::series(hosts, "and"))),
        };
        if confirm(
            &format!("Sign in through your browser{at} for {shown}? [y/N] "),
            false,
        )
        .await?
        {
            let annotation =
                read.ok_or_else(|| Error::usage("cannot read the OAuth annotation"))?;
            if let Some(token) = oauth::acquire(&annotation).await? {
                return Ok(Some(quoted(&token)));
            }
            // The browser did not finish: the token can still be typed.
        }
    }
    let description = spec
        .get("description")
        .and_then(JsonRef::as_str)
        .unwrap_or("")
        .trim_end_matches('.');
    if !description.is_empty() {
        writeln!(
            crate::output::stderr(),
            "  {} says of {}: {}",
            text::visible(from),
            text::visible(name),
            text::visible(description)
        )?;
    }
    // A writeOnly value is a secret (context, Security): it is typed without
    // echo. Any other value is shown as it is typed, so a typo can be seen.
    let secret = spec.get("writeOnly").and_then(JsonRef::as_bool) == Some(true);
    let notes: Vec<_> = [
        title.map(|_| text::visible(name)),
        secret.then_some("not echoed".into()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let note = if notes.is_empty() {
        String::new()
    } else {
        format!(" ({})", notes.join("; "))
    };
    // An echoed answer follows the prompt on its line; a hidden one ends it.
    let space = if secret { "" } else { " " };
    let types: Vec<&str> = match spec.get("type") {
        Some(t) if t.as_str().is_some() => t.as_str().into_iter().collect(),
        Some(t) => t
            .elements()
            .into_iter()
            .flatten()
            .filter_map(|t| t.as_str())
            .collect(),
        None => vec![],
    };
    loop {
        let answer = line(&format!("  {shown}{note}:{space}"), secret).await?;
        if answer.is_empty() && !required {
            return Ok(None);
        }
        // What was typed is the string itself, or JSON for any other type
        // the schema names; with no type, the string unless only its JSON
        // reading satisfies the schema.
        let mut readings = vec![];
        if types.is_empty() || types.contains(&"string") {
            readings.push(quoted(&answer));
        }
        if types.iter().any(|t| *t != "string") || types.is_empty() {
            if JsonValue::parse(&answer).is_ok() {
                readings.push(answer);
            } else if readings.is_empty() {
                writeln!(
                    crate::output::stderr(),
                    "  {shown} takes a JSON value; enter it again"
                )?;
                continue;
            }
        }
        let mut first = None;
        for reading in readings {
            match check(&reading) {
                None => return Ok(Some(reading)),
                Some(problems) => {
                    first.get_or_insert(problems);
                }
            }
        }
        if let Some(problems) = first {
            writeln!(
                crate::output::stderr(),
                "  {shown} fails the challenge's schema: {problems}; enter it again"
            )?;
        }
    }
}
/// The alternatives a schema offers, with their keyword.
fn alternatives(schema: JsonRef<'_>) -> Option<(&'static str, JsonRef<'_>)> {
    ["oneOf", "anyOf"]
        .into_iter()
        .find_map(|k| schema.get(k).map(|v| (k, v)))
        .filter(|(_, v)| v.elements().is_some())
}
/// The branch of the schema the person chooses, while it offers a choice of
/// titled ones, and its JSON Pointer in the schema.
async fn branch(mut schema: JsonRef<'_>) -> Result<(JsonRef<'_>, String)> {
    let mut at = String::new();
    loop {
        let Some((keyword, branches)) = alternatives(schema) else {
            return Ok((schema, at));
        };
        let titled: Vec<_> = branches
            .elements()
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(i, b)| Some((i, b, b.get("title")?.as_str()?)))
            .collect();
        if titled.is_empty() {
            return Ok((schema, at));
        }
        let choices = titled
            .iter()
            .enumerate()
            .map(|(n, (_, _, title))| format!("{}) {}", n + 1, text::visible(title)))
            .collect::<Vec<_>>();
        writeln!(crate::output::stderr(), "  {}", choices.join("   "))?;
        loop {
            let chosen = line("> ", false)
                .await?
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|n| titled.get(n));
            if let Some((i, chosen, _)) = chosen {
                at.push_str(&format!("/{keyword}/{i}"));
                schema = *chosen;
                break;
            }
            writeln!(crate::output::stderr(), "  choose 1 to {}", choices.len())?;
        }
    }
}
