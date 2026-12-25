use super::challenge::{self, Level, Shape, within};
use super::*;
use crate::kinds::Provider;
use openbindings::{ConformantDocument, ExternalSchema, ExternalSchemas, JsonRef, JsonValue};
use openbindings_context::{Context, ContextChallenge};
use openbindings_json_schema_evaluator::DefaultEvaluator;
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashSet},
    future::Future,
    io::{IsTerminal, Read},
    pin::Pin,
};
/// Whether a person can answer: standard input and standard error are a
/// terminal. A run that a caller in this process gave its own has none.
pub(crate) fn interactive() -> bool {
    static ANSWER: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| io::stderr().is_terminal());
    stdin_is_terminal() && *ANSWER
}
/// Whether standard input is a terminal, asked once, before ob reads it. On
/// Windows the question waits behind a read of the same pipe that another
/// thread has begun: telling an msys terminal from a pipe asks the pipe its
/// name, which waits for the handle's pending read.
pub(crate) fn stdin_is_terminal() -> bool {
    static ANSWER: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| io::stdin().is_terminal());
    Run::here().is_process() && *ANSWER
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
    hidden.map(Echo).map_err(|e| {
        Error::usage(format!("cannot disable terminal echo: {e}"))
            .hint("supply context with --context @FILE")
    })
}
/// Only a person can end a read here, and the terminal shows nothing of it once the
/// echo is off.
#[cfg(not(windows))]
fn end_reads() -> bool {
    false
}
const FINISH: &str = if cfg!(windows) {
    "  press only Enter to finish the previous input; what you type here can be seen"
} else {
    "  press Enter to finish the previous input"
};
#[cfg(windows)]
use super::windows::end_reads;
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
            let read = || {
                let mut bytes = vec![0; 8192];
                let n = io::stdin().lock().read(&mut bytes)?;
                bytes.truncate(n);
                Ok(bytes)
            };
            #[cfg(windows)]
            let read = super::windows::counted(true, read);
            self.pending = Some(reader_job(read)?);
        }
        let next = self
            .pending
            .as_mut()
            .expect("installed terminal reader")
            .await;
        self.pending = None;
        next.map_err(|_| {
            Error::usage("terminal reader stopped before returning an answer")
                .hint("supply context with --context @FILE")
        })?
    }
}
pub(super) async fn terminal_chunk() -> Result<Vec<u8>> {
    TERMINAL.lock().await.next().await
}
/// Finish a visible prompt line if its read ends before the terminal echoes
/// a newline. A hidden prompt already does this when it restores echo.
struct OpenPrompt(bool);
impl Drop for OpenPrompt {
    fn drop(&mut self) {
        if self.0 {
            let _ = writeln!(crate::output::stderr());
        }
    }
}

pub(crate) const CONTEXT_HINT: &str =
    "supply context with --context @FILE or store it with ob context set";
pub(crate) const CONFIRM_HINT: &str = "give --yes to confirm execution";

pub(crate) async fn line(question: &str, hide: bool, eof_hint: &str) -> Result<String> {
    // Concurrent calls, such as a delegate's queries, may each ask. Holding
    // the terminal from the question to its answer keeps every answer with
    // the question it follows, and echo hidden only for its own question.
    let mut terminal = TERMINAL.lock().await;
    // Windows ends the read of a hidden question that is stopped. What was typed
    // until then is no answer to another question.
    let mut own = TerminalInput {
        remaining: Vec::new(),
        pending: None,
    };
    // A cancelled read may already have taken a line from the terminal.
    // Discard its result as well as any bytes split off by an earlier read.
    if hide {
        terminal.remaining.clear();
        if let Some(pending) = terminal.pending.as_mut() {
            if matches!(
                pending.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ) {
                // The worker might have read the line before echo was disabled.
                // Keep its receiver in the shared reader if this wait is cancelled.
                let _echo = hidden(true)?;
                if !end_reads() {
                    writeln!(crate::output::stderr(), "{FINISH}")?;
                    terminal.next().await?;
                }
            }
            terminal.pending = None;
        }
    }
    let reader = if cfg!(windows) && hide {
        &mut own
    } else {
        &mut *terminal
    };
    let _echo = hidden(hide)?;
    {
        let mut err = crate::output::stderr();
        write!(err, "{question}")?;
        err.flush()?;
    }
    let mut open = OpenPrompt(!hide && !question.ends_with('\n'));
    let mut line = vec![];
    loop {
        let mut chunk = reader.next().await?;
        if chunk.is_empty() && line.is_empty() {
            let mut error = Error::new(3, "ERR_REFUSED", "terminal input ended").hint(eof_hint);
            error.report.terminal_eof = true;
            return Err(error);
        }
        let complete = chunk.is_empty() || chunk.contains(&b'\n');
        if let Some(n) = chunk.iter().position(|b| *b == b'\n') {
            open.0 = false;
            reader.remaining = chunk.split_off(n + 1);
        }
        append_answer(
            &mut line,
            &chunk,
            question,
            openbindings::JsonLimits::default().max_bytes,
        )?;
        if complete {
            break;
        }
    }
    let text = String::from_utf8(line)
        .map_err(|_| Error::usage("terminal input is not UTF-8").hint("enter a UTF-8 answer"))?;
    Ok(text.trim_end_matches(['\r', '\n']).into())
}
fn append_answer(line: &mut Vec<u8>, chunk: &[u8], question: &str, limit: usize) -> Result<()> {
    if line.len() + chunk.len() > limit {
        return Err(Error::usage(format!(
            "the answer to {question} exceeds the JSON size limit of {limit} bytes"
        ))
        .hint("give a shorter answer"));
    }
    line.extend_from_slice(chunk);
    Ok(())
}
fn append_member(json: &mut String, member: &str, value: &str, limit: usize) -> Result<()> {
    if json.len() + member.len() + value.len() + 2 > limit {
        return Err(Error::usage(format!(
            "context exceeds the JSON size limit of {limit} bytes"
        ))
        .hint("keep only the required members"));
    }
    json.push_str(member);
    json.push(':');
    json.push_str(value);
    Ok(())
}
/// Said before ob reads `what` from a terminal until its end, so a wait is
/// not silence (STYLE S4); `how` says how, after the place.
pub(crate) fn reading(what: &str, how: &str) -> Result<()> {
    let end = if cfg!(windows) { "Ctrl-Z" } else { "Ctrl-D" };
    writeln!(
        crate::output::stderr(),
        "reading {what} from the terminal{how}; end with {end}"
    )?;
    Ok(())
}
pub(super) async fn confirm(question: &str, default: bool, eof_hint: &str) -> Result<bool> {
    if !interactive() {
        return Ok(false);
    }
    let answer = line(question, false, eof_hint).await?;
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
/// What a kind lets a caller choose, and what the last attempt carried.
#[derive(Clone, Copy, Default)]
pub(crate) struct Choices<'a> {
    /// [Provider::choices].
    pub members: &'a [&'a str],
    /// [Provider::login_choice].
    pub login: Option<&'a str>,
    pub carried: Option<&'a Context>,
    /// Whether a person chose a login that the operation does not offer.
    pub withdrawn: bool,
}
impl Choices<'_> {
    /// Whether only a person can take the login of an answer that is `rest`
    /// without it: ob asked with all of that before, or a person chose another.
    fn asks_for_login(&self, rest: &Context) -> bool {
        self.withdrawn || within_context(self.carried, rest)
    }
}
/// The one complete answer to a challenge that what ob holds, `held`, and
/// what the challenge's schema fixes make, none of it asked for: None when
/// they make none, or more than one, between which ob does not choose. A
/// value ob holds is used only where the schema accepts it, and the answer
/// holds nothing the schema does not describe.
///
/// `members` names those through which the kind elects among the
/// operation's alternatives ([Provider::choices]). Where the challenge
/// offers several, only a choice ob holds there settles which: holding what
/// one of them needs, such as its credential, does not choose it. Nor is
/// `login`, the choice of a login ([Provider::login_choice]), made by being
/// the only one offered: the next attempt then carries what ob holds without
/// a choice, and where `carried`, the last attempt's context, held that
/// already, there is no answer. Nor is there one where a person chose a login
/// that is not offered, `withdrawn`: another needs another choice.
pub(crate) fn held(
    challenge: &ContextChallenge,
    held: Option<&Context>,
    document: &ConformantDocument,
    choices: Choices<'_>,
) -> Option<Answer> {
    let answer = complete(challenge, held, document, choices.members)?;
    let Some(rest) = unchosen(&answer, held, choices.login) else {
        return Some(answer);
    };
    (!choices.asks_for_login(&rest)).then_some(Answer {
        value: rest,
        ..answer
    })
}
/// The one complete answer that [held] weighs.
fn complete(
    challenge: &ContextChallenge,
    held: Option<&Context>,
    document: &ConformantDocument,
    choices: &[&str],
) -> Option<Answer> {
    let schema = challenge.schema();
    let open = open_choices(schema.value().view(), choices);
    let made = |name: &&str| held.is_some_and(|h| h.value().value().get(name).is_some());
    if !open.iter().all(made) {
        return None;
    }
    let walk = Walk::new(&schema, held, document, "").selecting(&open);
    match &walk.found()[..] {
        [one] => one.unasked(),
        _ => None,
    }
}
/// What `answer` gives beside `login`, where it makes that choice and nothing
/// `held` does: a kind that offers one login may know of another that it
/// cannot offer, such as one whose description is missing.
fn unchosen(answer: &Answer, held: Option<&Context>, login: Option<&str>) -> Option<Context> {
    let login = login?;
    let made = |context: &Context| context.value().value().get(login).is_some();
    if !made(&answer.value) || held.is_some_and(made) {
        return None;
    }
    let place = format!("/{}", challenge::token(login));
    context::without(&answer.value, &[place]).ok()
}
/// Whether `context` holds each value of `part`, at any depth.
fn within_context(context: Option<&Context>, part: &Context) -> bool {
    fn holds(held: Option<JsonRef<'_>>, part: JsonRef<'_>) -> bool {
        match (part.members(), held) {
            (Some(mut members), held) => members.all(|member| {
                let name = member.name.as_str();
                holds(name.and_then(|name| held?.get(&name)), member.value)
            }),
            (None, Some(held)) => held.to_owned().semantic_eq(&part.to_owned()) == Some(true),
            (None, None) => false,
        }
    }
    let held = context.map(|c| c.value().value().view());
    holds(held, part.value().value().view())
}
/// The answer that carries on with the credential `access`, just renewed at
/// `place`: the one [complete] gives, or else the only complete one that
/// holds it, since the call already used that credential's alternative.
pub(crate) fn renewed(
    challenge: &ContextChallenge,
    supplied: &Context,
    document: &ConformantDocument,
    choices: &[&str],
    place: &str,
    access: &str,
) -> Option<Context> {
    let carries = |answer: &Answer| {
        let value = answer.value.value().value().at(place);
        value.and_then(|v| v.as_str()).as_deref() == Some(access)
    };
    if let Some(answer) = complete(challenge, Some(supplied), document, choices) {
        return carries(&answer).then_some(answer.value);
    }
    let schema = challenge.schema();
    let found = Walk::new(&schema, Some(supplied), document, "").found();
    let mut answers = found.iter().filter_map(Asked::unasked).filter(carries);
    match (answers.next(), answers.next()) {
        (Some(one), None) => Some(one.value),
        _ => None,
    }
}
/// Each of `choices` that a challenge's schema leaves open: the kind
/// offers several alternatives there. One that every alternative fixes to
/// the same value, or that a sole alternative fixes, is no choice.
pub(super) fn open_choices<'c>(schema: JsonRef<'_>, choices: &[&'c str]) -> Vec<&'c str> {
    let open = |name: &&&str| {
        let offered = offers(schema, name);
        let mut texts = offered.iter().map(|at| schema.at(at).map(|s| s.text()));
        let first = texts.next();
        texts.any(|text| Some(text) != first)
            || (offered.iter().filter_map(|at| schema.at(at))).any(|s| branches(s).len() > 1)
    };
    choices.iter().filter(open).copied().collect()
}
/// Where the alternatives of `schema` declare the member `name`: a JSON
/// Pointer into it for each alternative, or for the schema alone.
fn offers(schema: JsonRef<'_>, name: &str) -> Vec<String> {
    let member = format!("/properties/{}", challenge::token(name));
    let mut found = Vec::new();
    let mut pending = vec![String::new()];
    while let Some(at) = pending.pop() {
        let Some(level) = schema.at(&at) else {
            continue;
        };
        if level.at(&member).is_some() {
            found.push(format!("{at}{member}"));
        }
        pending.extend(
            branches(level)
                .into_iter()
                .map(|branch| format!("{at}{branch}")),
        );
    }
    found
}
/// The names of the logins that `schema` offers in its member `login`.
fn offered_logins<'a>(schema: JsonRef<'a>, login: &str) -> Vec<Cow<'a, str>> {
    let lists = offers(schema, login).into_iter();
    lists.flat_map(|at| names_in(schema.at(&at))).collect()
}
/// The names that the schema of a choice of logins allows.
fn names_in<'a>(choice: Option<JsonRef<'a>>) -> impl Iterator<Item = Cow<'a, str>> {
    let names = choice.and_then(|it| it.at("/items/enum")?.elements());
    names.into_iter().flatten().filter_map(JsonRef::as_str)
}
/// The title of the alternative `branch`, with its mark in `alike` after each login
/// that a person would read as another one.
fn marked_title(
    title: &str,
    branch: JsonRef<'_>,
    login: &str,
    alike: &text::Alike<&str>,
) -> String {
    let (mut marked, mut rest) = (String::new(), title);
    let own = branch.at(&format!("/properties/{}", challenge::token(login)));
    for name in names_in(own) {
        let shown = text::login_name(&name);
        // A title that has the names in no such way stays as it is.
        let Some(end) = rest.find(&*shown).map(|at| at + shown.len()) else {
            continue;
        };
        marked.push_str(&rest[..end]);
        marked.push_str(alike.mark(&name));
        rest = &rest[end..];
    }
    marked + rest
}
/// The alternatives a schema offers that some value can meet, as JSON
/// Pointers into it.
fn branches(schema: JsonRef<'_>) -> Vec<String> {
    let Some((keyword, branches)) = challenge::alternatives(schema) else {
        return Vec::new();
    };
    (branches.elements().into_iter().flatten().enumerate())
        .filter(|(_, branch)| branch.as_bool() != Some(false))
        .map(|(n, _)| format!("/{keyword}/{n}"))
        .collect()
}
/// The first open choice `held` makes that no alternative of the challenge
/// accepts.
pub(super) fn unoffered(
    challenge: &ContextChallenge,
    held: &Context,
    choices: &[&str],
) -> Option<String> {
    open_choices(challenge.schema().value().view(), choices)
        .into_iter()
        .find(|name| not_offered(challenge, held, name))
        .map(str::to_owned)
}
/// Whether `held` makes the choice `name`, which the challenge describes, and
/// no alternative of the challenge accepts it.
pub(super) fn not_offered(challenge: &ContextChallenge, held: &Context, name: &str) -> bool {
    let schema = challenge.schema();
    let offered = offers(schema.value().view(), name);
    let answers = Answers::new(&schema);
    !offered.is_empty()
        && held.value().value().get(name).is_some_and(|value| {
            let value = value.text();
            !(offered.iter()).any(|at| answers.satisfies(at, &value))
        })
}
/// The members of `choice`, what an answer chose, that a person chose or
/// gave, such as a base URL, or that replace a choice made before,
/// `replaced`: one the challenge fixes without an alternative is the
/// kind's, and storing it would make a choice of it. `login` is one a
/// person was asked to make all the same ([Answer::chose_login]).
pub(super) fn made(
    challenge: &ContextChallenge,
    choice: &Context,
    replaced: Option<&Context>,
    login: Option<&str>,
) -> Result<Option<Context>> {
    let members = context::members(choice);
    let names: Vec<_> = members.iter().map(|(name, _)| name.as_str()).collect();
    let schema = challenge.schema();
    let root = schema.value().view();
    let open = open_choices(root, &names);
    let settled = |name: &str| {
        (offers(root, name).iter())
            .filter_map(|at| root.at(at))
            .all(challenge::settled)
    };
    let fixed: Vec<_> = (members.iter())
        .filter(|(name, value)| {
            let before = replaced.and_then(|c| c.value().value().get(name));
            !open.contains(&name.as_str())
                && login != Some(name.as_str())
                && settled(name)
                && before.is_none_or(|before| {
                    before.to_owned().semantic_eq(&(*value).to_owned()) == Some(true)
                })
        })
        .map(|(name, _)| format!("/{}", challenge::token(name)))
        .collect();
    let choice = context::without(choice, &fixed)?;
    Ok((!context::members(&choice).is_empty()).then_some(choice))
}

/// What a person wants kept of an answer that makes a choice.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Keep {
    /// The choice for every operation of the source.
    EveryOperation,
    /// The choice for this operation alone.
    ThisOperation,
    Nothing,
}
/// Ask, in one question, whether to store an answer and which operations
/// its choice is for. Whether one for all of them `replaces` another is said,
/// since that changes other calls. No answer is taken for one: Enter asks again.
pub(super) async fn keep(question: &str, operation: &str, replaces: bool) -> Result<Keep> {
    if !interactive() {
        return Ok(Keep::Nothing);
    }
    writeln!(
        crate::output::stderr(),
        "{question}\n  1) for every operation of this API{}   2) only for {}   3) do not store",
        if replaces {
            ", in place of the choice stored now"
        } else {
            ""
        },
        text::visible(operation)
    )?;
    loop {
        match line("> ", false, CONTEXT_HINT).await?.trim() {
            "1" => return Ok(Keep::EveryOperation),
            "2" => return Ok(Keep::ThisOperation),
            "3" => return Ok(Keep::Nothing),
            _ => writeln!(crate::output::stderr(), "  choose 1 to 3")?,
        }
    }
}

/// The code of the error [acquire] ends with when a person gives no value
/// for one the challenge requires: the challenge's own, since it is still
/// unmet.
pub(crate) const UNANSWERED: &str = "CONTEXT_REQUIRED";
/// No value was given for `shown`: an empty answer, once it was asked for
/// again. It is no value, a credential least of all, so nothing is sent.
fn unanswered(shown: &str) -> Error {
    Error::new(3, UNANSWERED, format!("no value was given for {shown}"))
}
/// An empty answer to a question that requires one: said and asked again
/// the first time, and the end of the asking, as [unanswered], the second.
fn empty(shown: &str, again: &mut bool) -> Result<()> {
    if std::mem::replace(again, true) {
        return Err(unanswered(shown));
    }
    writeln!(
        crate::output::stderr(),
        "  {shown} needs a value; enter it, or press Enter again to stop"
    )?;
    Ok(())
}
/// Ask for the object a challenge's schema describes, walking the schema as
/// ob reads it ([challenge], C1): a value the schema fixes is supplied as it
/// is, as is one ob holds, `held`, that the schema accepts where what it
/// holds settles it; a choice among titled alternatives is a menu; and
/// every other value is asked for on its own, a nested one too, a secret
/// without echo. What ob cannot walk is asked for whole, without echo. An
/// answer that fails the schema the challenge gives it, or that is not the
/// JSON its type needs, is never used or stored: ob says why, without the
/// value, and asks for it again. What the schema says of a value is
/// `from`'s ([speaker]). `aliases`: the kind names one value by several
/// members as [challenge::aliases] reads them, so it is asked for once
/// ([Provider::credential_aliases]). `withheld`: the places the call set
/// aside of what it held, as JSON Pointers ([Walk::alias_groups]).
/// `members`: those a person chooses where the challenge offers
/// several alternatives, whatever ob holds for one of them ([held]).
/// `login`: the one of them a person chooses even where it offers one, once
/// `carried`, the last attempt's context, held all else, or where the one
/// chosen before is `withdrawn` ([held]).
pub(crate) async fn acquire(
    challenge: &ContextChallenge,
    from: &str,
    document: &ConformantDocument,
    held: Option<&Context>,
    aliases: bool,
    withheld: &[String],
    choices: Choices<'_>,
) -> Result<Answer> {
    let schema = challenge.schema();
    if let Some(login) = choices.login
        && let Some(mut answer) = complete(challenge, held, document, choices.members)
        && unchosen(&answer, held, Some(login)).is_some_and(|rest| choices.asks_for_login(&rest))
    {
        let root = schema.value().view();
        let shown = match root.get("title").and_then(JsonRef::as_str) {
            Some(title) => {
                let offered = offered_logins(root, login);
                let alike = text::Alike::logins(offered.iter().map(|name| &**name));
                marked_title(&title, root, login, &alike)
            }
            None => (answer.value.value().value().get(login))
                .map(|value| value.text().into_owned())
                .unwrap_or_default(),
        };
        let question = format!(
            "  only this one can be used: {}. Use it? [y/N] ",
            text::visible(&shown)
        );
        if !confirm(&question, false, CONTEXT_HINT).await? {
            return Err(unanswered(login));
        }
        (answer.acquired, answer.chose_login) = (true, true);
        return Ok(answer);
    }
    let open = open_choices(schema.value().view(), choices.members);
    let walk = Walk::new(&schema, held, document, from)
        .asking(&open)
        .choosing_login(choices.login)
        .with_aliases(aliases)
        .replacing(withheld);
    let asked = walk.root().await?;
    Ok(Answer {
        value: context::parse(asked.text.as_bytes())?,
        open: asked.open,
        acquired: asked.acquired,
        // What a person gives for another login than the chosen one chooses it.
        chose_login: choices.withdrawn,
        acquired_renewals: asked.acquired_renewals,
    })
}
/// A challenge answered: the object the next attempt supplies.
pub(crate) struct Answer {
    pub value: Context,
    /// Each place in the context, as a JSON Pointer, where the challenge's
    /// schema describes an object member by member and leaves it open to
    /// other members: what is held there is added to, member by member,
    /// and every other member of the answer replaces what is held whole
    /// ([context::merged], C2).
    pub open: Vec<String>,
    /// Whether a person gave any of it, by typing it, choosing it from a
    /// menu or signing in for it, so there is something new to store.
    pub acquired: bool,
    /// Whether a person chose the only login the challenge offers, by saying so
    /// or by giving its credential where another one was chosen before.
    pub chose_login: bool,
    pub(super) acquired_renewals: store::AcquiredRenewals,
}
/// What was answered for one place in the context: its JSON text, the
/// places within it that are open objects ([Answer]), and whether a person
/// gave any of it, rather than ob holding it or the schema fixing it.
#[derive(Clone)]
struct Asked {
    text: String,
    open: Vec<String>,
    acquired: bool,
    acquired_renewals: store::AcquiredRenewals,
}
impl Asked {
    /// The whole answer, made without asking.
    fn unasked(&self) -> Option<Answer> {
        Some(Answer {
            value: context::parse(self.text.as_bytes()).ok()?,
            open: self.open.clone(),
            acquired: false,
            chose_login: false,
            acquired_renewals: Default::default(),
        })
    }
    /// A value the schema fixes, or one ob holds.
    fn fixed(text: String) -> Self {
        Self {
            text,
            open: Vec::new(),
            acquired: false,
            acquired_renewals: Default::default(),
        }
    }
    fn typed(text: String) -> Self {
        Self {
            text,
            open: Vec::new(),
            acquired: true,
            acquired_renewals: Default::default(),
        }
    }
}
/// A challenge's schema, walked to answer it.
struct Walk<'a> {
    root: JsonRef<'a>,
    answers: Answers,
    document: &'a ConformantDocument,
    /// What ob holds for the source, the context object.
    held: Option<JsonRef<'a>>,
    /// Whose words the schema's are ([speaker]).
    from: &'a str,
    /// The members whose values ob holds select an alternative rather than
    /// give way to another's ([held]): where the schema fixes another value
    /// than the one held there, the alternative is not complete.
    selecting: &'a [&'a str],
    /// The choices only a person makes in this walk ([open_choices]).
    asking: &'a [&'a str],
    /// The member through which a person chooses a login ([Choices::login]).
    login: Option<&'a str>,
    /// Whether members [challenge::aliases] groups name one value.
    aliases: bool,
    /// The places in the context the call set aside of what it held.
    withheld: &'a [String],
}
type Walked<'w> = Pin<Box<dyn Future<Output = Result<Option<Asked>>> + 'w>>;
/// The most complete answers [Walk::found] tells apart: more than one is
/// as good as many, since ob chooses none of them.
const FOUND: usize = 2;
/// The most combinations of its members' values [Walk::found] checks an
/// object for; more are taken for more than one answer, which ob then asks
/// about rather than choose.
const COMBINATIONS: usize = 64;
impl<'a> Walk<'a> {
    fn new(
        schema: &'a openbindings::JsonObject,
        held: Option<&'a Context>,
        document: &'a ConformantDocument,
        from: &'a str,
    ) -> Self {
        Self {
            root: schema.value().view(),
            answers: Answers::new(schema),
            document,
            held: held.map(|c| c.value().value().view()),
            from,
            selecting: &[],
            asking: &[],
            login: None,
            aliases: false,
            withheld: &[],
        }
    }
    /// The walk, with the values ob holds in `members` selecting ([Walk]).
    fn selecting(mut self, members: &'a [&'a str]) -> Self {
        self.selecting = members;
        self
    }
    /// The walk, which asks a person to make the choices in `members`.
    fn asking(mut self, members: &'a [&'a str]) -> Self {
        self.asking = members;
        self
    }
    /// The walk, which tells apart the logins in the member `login`.
    fn choosing_login(mut self, login: Option<&'a str>) -> Self {
        self.login = login;
        self
    }
    /// The walk, with members [challenge::aliases] groups naming one value
    /// when `aliases`.
    fn with_aliases(mut self, aliases: bool) -> Self {
        self.aliases = aliases;
        self
    }
    /// The walk, where the call set aside the values at `places`.
    fn replacing(mut self, places: &'a [String]) -> Self {
        self.withheld = places;
        self
    }
    /// The groups of members of `level`, at `at` in the context, that name
    /// one value, if any do. Where the call set aside the value under one
    /// name of a group alone, that name comes first, so the value is asked
    /// for under it and its answer replaces the one stored there.
    fn alias_groups(&self, level: &Level<'a>, at: &str) -> Vec<Vec<&'a str>> {
        if !self.aliases {
            return Vec::new();
        }
        let mut groups = challenge::aliases(self.root, level);
        for group in &mut groups {
            let aside: Vec<usize> = (0..group.len())
                .filter(|&i| {
                    let place = format!("{at}/{}", challenge::token(group[i]));
                    self.withheld.contains(&place)
                })
                .collect();
            if let [i] = aside[..] {
                group[..=i].rotate_right(1);
            }
        }
        groups
    }
    /// Whether `at`, a place in the context, is within a member whose held
    /// value selects ([Walk::selecting]).
    fn selects(&self, at: &str) -> bool {
        self.selecting.iter().any(|member| {
            let place = format!("/{}", challenge::token(member));
            at == place || at.starts_with(&format!("{place}/"))
        })
    }
    /// The whole answer: the one value the schema fixes, such as a constant
    /// object (I03), or the object walked member by member, or else the
    /// object typed whole.
    async fn root(&self) -> Result<Asked> {
        if self.asking.is_empty()
            && let [one] = &self.found()[..]
        {
            return Ok(one.clone());
        }
        if let Shape::Object(level) = challenge::shape(self.root, self.root, "")
            && let Some(asked) = self.object(level, self.held, None, "", false).await?
        {
            return Ok(asked);
        }
        let mut again = false;
        loop {
            let answer = line("  context (JSON object; not echoed):", true, CONTEXT_HINT).await?;
            if answer.is_empty() {
                empty("the context", &mut again)?;
                continue;
            }
            match context::parse(answer.as_bytes()) {
                Ok(_) => match self.answers.problems("", &answer, self.document) {
                    None => return Ok(Asked::typed(answer)),
                    Some(problems) => writeln!(
                        crate::output::stderr(),
                        "  the context fails the challenge's schema: {problems}; enter it again"
                    )?,
                },
                Err(e) => writeln!(crate::output::stderr(), "  {}; enter it again", e.message)?,
            }
        }
    }
    /// Whether the schema at `at` accepts the JSON text `value`.
    fn fits(&self, at: &str, value: &str) -> bool {
        self.answers.problems(at, value, self.document).is_none()
    }
    /// The complete values of the whole context, none asked for, made of
    /// what ob holds and what the schema fixes; at most [FOUND].
    fn found(&self) -> Vec<Asked> {
        self.found_member(&[(String::new(), self.root)], "", self.held)
    }
    /// The complete values of the member `places` declare, at `at` in the
    /// context, as [Walk::found] gives them.
    fn found_member(
        &self,
        places: &[(String, JsonRef<'a>)],
        at: &str,
        held: Option<JsonRef<'a>>,
    ) -> Vec<Asked> {
        let accepted = held.filter(|value| {
            (places.iter()).all(|(place, _)| self.answers.satisfies(place, &value.text()))
        });
        if let [(place, spec)] = places {
            match challenge::shape(self.root, *spec, place) {
                Shape::Fixed(_) if held.is_some() && accepted.is_none() && self.selects(at) => {
                    return Vec::new();
                }
                Shape::Fixed(value) => {
                    let value = accepted.map_or(value, |held| held.text().into_owned());
                    return (self.answers.satisfies(place, &value))
                        .then(|| Asked::fixed(value))
                        .into_iter()
                        .collect();
                }
                Shape::Object(level) => {
                    return self.found_object(&level, at, held.filter(|v| v.members().is_some()));
                }
                Shape::Whole => {}
            }
        }
        accepted
            .map(|value| Asked::fixed(value.text().into_owned()))
            .into_iter()
            .collect()
    }
    /// The complete values of the object `level` describes at `at` in the
    /// context: for each of its alternatives, of the object with it chosen;
    /// otherwise, each member it requires, and each other one ob holds,
    /// from what ob holds and what the schema fixes.
    fn found_object(&self, level: &Level<'a>, at: &str, held: Option<JsonRef<'a>>) -> Vec<Asked> {
        let mut found: Vec<Asked> = Vec::new();
        if let Some((place, branches)) = &level.choice {
            for (i, branch) in branches.iter().enumerate() {
                if branch.as_bool() == Some(false) {
                    continue;
                }
                // An alternative ob does not walk is met only by what ob
                // holds there whole.
                let complete = match level.with(self.root, *branch, format!("{place}/{i}")) {
                    Some(chosen) => self.found_object(&chosen, at, held),
                    None => (held.filter(|v| self.answers.satisfies(&level.at, &v.text())))
                        .map(|v| Asked::fixed(v.text().into_owned()))
                        .into_iter()
                        .collect(),
                };
                for asked in complete {
                    distinct(&mut found, asked);
                }
                if found.len() >= FOUND {
                    break;
                }
            }
            return found;
        }
        let mut objects = vec![(String::new(), Vec::new())];
        for (member, places) in &level.members {
            let value = held.and_then(|h| h.get(member));
            let required = level.required.contains(&Cow::Borrowed(*member));
            if !required && value.is_none() {
                continue;
            }
            let within = format!("{at}/{}", challenge::token(member));
            let values = self.found_member(places, &within, value);
            if values.is_empty() {
                if required {
                    return Vec::new();
                }
                continue;
            }
            let name = quoted(member);
            let mut next = Vec::new();
            for (text, open) in &objects {
                for value in &values {
                    let comma = if text.is_empty() { "" } else { "," };
                    let mut open = open.clone();
                    open.extend(value.open.iter().cloned());
                    next.push((format!("{text}{comma}{name}:{}", value.text), open));
                }
            }
            if next.len() > COMBINATIONS {
                next.truncate(FOUND);
                let many = next.into_iter().map(|(text, open)| Asked {
                    text: format!("{{{text}}}"),
                    open,
                    acquired: false,
                    acquired_renewals: Default::default(),
                });
                return many.collect();
            }
            objects = next;
        }
        for (text, mut open) in objects {
            let text = format!("{{{text}}}");
            if !self.answers.satisfies(&level.at, &text) {
                continue;
            }
            if !level.closed {
                open.push(at.to_owned());
            }
            distinct(
                &mut found,
                Asked {
                    text,
                    open,
                    acquired: false,
                    acquired_renewals: Default::default(),
                },
            );
        }
        found
    }
    /// The object `level` describes at `at` in the context, where ob holds
    /// `held`, the value of the member a menu names `name`, or of none at
    /// the root: each alternative chosen first, from a menu, or as the only
    /// one there is; then each member, beside the object's own, each that
    /// what ob holds and the schema fix settle unasked. `secret`: a schema
    /// around it marks it secret. None when ob cannot offer its alternatives
    /// as a menu, since only some have a title (I04), or when the members
    /// asked for one by one do not make an object the schema accepts: it is
    /// then asked for whole.
    fn object<'w>(
        &'w self,
        mut level: Level<'a>,
        held: Option<JsonRef<'a>>,
        name: Option<&'w str>,
        at: &'w str,
        secret: bool,
    ) -> Walked<'w>
    where
        'a: 'w,
    {
        Box::pin(async move {
            let mut acquired = false;
            let mut acquired_renewals = store::AcquiredRenewals::new();
            // All of them, so that one has one number in the menu and in the
            // question about the alternative that a person chose.
            let offered = match self.login {
                Some(login) => offered_logins(self.root, login),
                None => vec![],
            };
            while let Some((place, branches)) = level.choice.take() {
                let viable: Vec<usize> = (0..branches.len())
                    .filter(|i| branches[*i].as_bool() != Some(false))
                    .collect();
                let pick = match viable[..] {
                    [] => return Ok(None),
                    [one] => one,
                    _ => {
                        let alike = text::Alike::logins(offered.iter().map(|name| &**name));
                        let titled = |i: &usize| {
                            let title = branches[*i].get("title")?.as_str()?;
                            Some(match self.login {
                                Some(login) => marked_title(&title, branches[*i], login, &alike),
                                None => title.into_owned(),
                            })
                        };
                        let titles: Option<Vec<String>> = viable.iter().map(titled).collect();
                        let Some(titles) = titles else {
                            return Ok(None);
                        };
                        let alike = text::Alike::of(titles.iter().cloned().enumerate());
                        let titles: Vec<_> = (titles.iter().enumerate())
                            .map(|(i, title)| format!("{title}{}", alike.mark(i)))
                            .collect();
                        acquired = true;
                        viable[choose(name, &titles).await?]
                    }
                };
                let chosen = format!("{place}/{pick}");
                let Some(next) = level.with(self.root, branches[pick], chosen) else {
                    return Ok(None);
                };
                level = next;
            }
            // An object of one member that has a title names that member:
            // the alternative a person chose, such as "Access token".
            let sole = (level.members.len() == 1)
                .then_some(level.title.as_deref())
                .flatten();
            let secret = secret || level.secret;
            let mut json = String::from("{");
            let mut open = Vec::new();
            let aliases = self.alias_groups(&level, at);
            let asked_for = level.members.iter().map(|(member, _)| *member);
            let asked_for =
                asked_for.filter(|member| alias_member(&aliases, member, held, true).is_some());
            let alike = text::Alike::logins(offered.iter().map(|name| &**name).chain(asked_for));
            for (member, places) in &level.members {
                let required = level.required.contains(&Cow::Borrowed(*member));
                let Some(required) = alias_member(&aliases, member, held, required) else {
                    continue;
                };
                let within = format!("{at}/{}", challenge::token(member));
                let value = held.and_then(|h| h.get(member));
                // Several alternatives of a choice, such as servers, are
                // settled only by the one ob holds.
                let choosing = at.is_empty()
                    && self.asking.contains(member)
                    && places.iter().any(|(_, spec)| branches(*spec).len() > 1);
                let settled = match &self.found_member(places, &within, value)[..] {
                    [one]
                        if (required || value.is_some())
                            && (!choosing
                                || value.is_some_and(|v| self.fits(&places[0].0, &v.text()))) =>
                    {
                        Some(one.clone())
                    }
                    _ => None,
                };
                let asked = match settled {
                    Some(settled) => settled,
                    None => {
                        // The answer is stored under the exact name.
                        let shown = text::login_name(member) + alike.mark(member);
                        let entry = (&*shown, places.as_slice(), within.as_str());
                        let asked = self.member(entry, value, required, secret, sole);
                        let Some(asked) = asked.await? else {
                            continue;
                        };
                        asked
                    }
                };
                acquired |= asked.acquired;
                acquired_renewals.extend(asked.acquired_renewals);
                open.extend(asked.open);
                if json.len() > 1 {
                    json.push(',');
                }
                let member = quoted(member);
                append_member(
                    &mut json,
                    &member,
                    &asked.text,
                    openbindings::JsonLimits::default().max_bytes,
                )?;
            }
            json.push('}');
            // An object the schema closes to other members is one whole.
            if !level.closed {
                open.push(at.to_owned());
            }
            match self.answers.problems(&level.at, &json, self.document) {
                None => Ok(Some(Asked {
                    text: json,
                    open,
                    acquired,
                    acquired_renewals,
                })),
                Some(problems) => {
                    let shown = name.map_or("the context".into(), text::visible);
                    writeln!(
                        crate::output::stderr(),
                        "  {shown} fails the challenge's schema: {problems}; enter it again"
                    )?;
                    Ok(None)
                }
            }
        })
    }
    /// One member's value: its name as a person reads it, each place in the
    /// schema that declares it, and where it is in the context, with what ob
    /// holds there.
    /// `sole`: the title that names it when it is its object's only member.
    /// None when it is optional and left out.
    async fn member(
        &self,
        (name, places, at): (&str, &[(String, JsonRef<'a>)], &str),
        held: Option<JsonRef<'a>>,
        required: bool,
        secret: bool,
        sole: Option<&str>,
    ) -> Result<Option<Asked>> {
        let (place, spec) = &places[0];
        let own = spec.get("title").and_then(JsonRef::as_str);
        let title = own.as_deref().or(sole);
        if let [_] = places {
            match challenge::shape(self.root, *spec, place) {
                // An optional constant adds nothing, so it is left out.
                Shape::Fixed(value) if self.fits(place, &value) => {
                    return Ok(required.then_some(Asked::fixed(value)));
                }
                Shape::Object(level) => {
                    self.describe(name, *spec)?;
                    let marked = spec.get("writeOnly").and_then(JsonRef::as_bool) == Some(true);
                    let shown = title.unwrap_or(name);
                    let held = held.filter(|v| v.members().is_some());
                    let walked = self.object(level, held, Some(shown), at, secret || marked);
                    if let Some(asked) = walked.await? {
                        return Ok(Some(asked));
                    }
                    // Asked for whole, then, and without echo, since ob did
                    // not walk all of it.
                    return self
                        .leaf((name, title, at), places, required, true, false)
                        .await;
                }
                _ => {}
            }
        }
        // A member declared beside an alternative and inside it is asked for
        // once, without echo, since either declaration may make it a secret
        // (I02); and so is one whose schema holds a secret anywhere.
        let secret = secret
            || places.len() > 1
            || places.iter().any(|(_, s)| challenge::secret(self.root, *s));
        let values = spec.get("enum").and_then(JsonRef::elements);
        if let Some(values) = values.filter(|v| !secret && required && v.len() > 1) {
            self.describe(name, *spec)?;
            let values: Vec<_> = values.collect();
            let labels: Vec<String> = (values.iter())
                .map(|v| {
                    v.as_str()
                        .map_or_else(|| v.text().into_owned(), Cow::into_owned)
                })
                .collect();
            let n = choose(Some(title.unwrap_or(name)), &labels).await?;
            return Ok(Some(Asked::typed(values[n].text().into_owned())));
        }
        self.leaf((name, title, at), places, required, secret, true)
            .await
    }
    /// What the schema says of a member, as `from`'s words, on a line of its
    /// own.
    fn describe(&self, name: &str, spec: JsonRef<'_>) -> Result<()> {
        let description = spec
            .get("description")
            .and_then(JsonRef::as_str)
            .unwrap_or_default();
        if !description.is_empty() {
            writeln!(
                crate::output::stderr(),
                "  {} says of {}: {}",
                text::visible(self.from),
                text::visible(name),
                description
                    .split('\n')
                    .map(text::visible)
                    .enumerate()
                    .map(|(n, line)| match (n, line.is_empty()) {
                        (0, _) | (_, true) => line.into_owned(),
                        _ => format!("    {line}"),
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            )?;
        }
        Ok(())
    }
    /// One value typed, checked against each place that declares it.
    /// `describe`: what its schema says of it is still to be said.
    async fn leaf(
        &self,
        (name, title, at): (&str, Option<&str>, &str),
        places: &[(String, JsonRef<'a>)],
        required: bool,
        secret: bool,
        describe: bool,
    ) -> Result<Option<Asked>> {
        let check = |value: &str| {
            (places.iter()).find_map(|(at, _)| self.answers.problems(at, value, self.document))
        };
        let described = places
            .iter()
            .find(|(_, s)| s.get("description").is_some())
            .map(|(_, s)| *s)
            .filter(|_| describe);
        let typed = places
            .iter()
            .find(|(_, s)| s.get("type").is_some())
            .map_or(places[0].1, |(_, s)| *s);
        let entry = Entry {
            at,
            name,
            title,
            spec: places[0].1,
            typed,
            required,
            secret,
        };
        property(entry, described, self, check).await
    }
}
/// `asked` added to `found`, unless a value equal to it is there already.
fn distinct(found: &mut Vec<Asked>, asked: Asked) {
    let same = |a: &Asked| {
        let (a, b) = (JsonValue::parse(&a.text), JsonValue::parse(&asked.text));
        a.ok().zip(b.ok()).and_then(|(a, b)| a.semantic_eq(&b)) == Some(true)
    };
    if !found.iter().any(same) {
        found.push(asked);
    }
}
/// Whether the object requires `member`, where `aliases` groups the members
/// that name one value ([challenge::aliases]) and ob holds `held`: None when
/// it is left out, since ob holds the value under another of its names, or
/// asks for it under the first. That one is then required, since the object
/// requires one of them. A value is never copied from one name to another,
/// and each name ob holds a value under is walked as before.
fn alias_member(
    aliases: &[Vec<&str>],
    member: &str,
    held: Option<JsonRef<'_>>,
    required: bool,
) -> Option<bool> {
    let holds = |name: &str| held.and_then(|h| h.get(name)).is_some();
    match aliases.iter().find(|group| group.contains(&member)) {
        None => Some(required),
        Some(_) if holds(member) => Some(required),
        Some(group) if group[0] != member || group.iter().any(|name| holds(name)) => None,
        Some(_) => Some(true),
    }
}
/// The number of the item a person picks from a menu of `items`, which
/// names the member it is for, when it is not the whole context's.
async fn choose(member: Option<&str>, items: &[String]) -> Result<usize> {
    let choices = (items.iter().enumerate())
        .map(|(n, item)| format!("{}) {}", n + 1, text::visible(item)))
        .collect::<Vec<_>>();
    let named = member.map_or(String::new(), |m| format!("{}: ", text::visible(m)));
    writeln!(crate::output::stderr(), "  {named}{}", choices.join("   "))?;
    let mut again = false;
    let shown = text::visible(member.unwrap_or("the choice"));
    loop {
        let answer = line("> ", false, CONTEXT_HINT).await?;
        if answer.trim().is_empty() {
            empty(&shown, &mut again)?;
            continue;
        }
        let chosen = answer
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .filter(|n| *n < items.len());
        if let Some(n) = chosen {
            return Ok(n);
        }
        writeln!(crate::output::stderr(), "  choose 1 to {}", items.len())?;
    }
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
                .map(|name| {
                    name.as_str()
                        .map_or_else(|| name.text().into_owned(), Cow::into_owned)
                }),
        );
        for keyword in ["oneOf", "anyOf", "allOf"] {
            let branches = schema.get(keyword).and_then(JsonRef::elements);
            pending.extend(branches.into_iter().flatten());
        }
        if let Some(reference) = schema.get("$ref").and_then(JsonRef::as_str)
            && !followed.contains(&reference)
        {
            pending.extend(within(root, &reference));
            followed.insert(reference);
        }
    }
    names
}
/// Whether a per-operation choice can complete the challenge with the
/// context already stored for the source.
pub(super) fn choice_only(
    ch: &ContextChallenge,
    stored: Option<&Context>,
    document: &ConformantDocument,
    choices: &[&str],
) -> bool {
    let names = described(ch);
    let is_choice = |name: &String| choices.contains(&name.as_str());
    if !names.iter().any(is_choice) {
        return false;
    }
    if names.iter().all(is_choice) {
        return true;
    }
    let Some(stored) = stored else { return false };
    let schema = ch.schema();
    let walk = Walk::new(&schema, Some(stored), document, "");
    walk.found().iter().any(|answer| {
        let Some(choice) = context::parse(answer.text.as_bytes())
            .ok()
            .and_then(|value| context::split(&value, choices).ok()?.1)
        else {
            return false;
        };
        context::merged(Some(stored), &choice, &[])
            .is_ok_and(|ctx| walk.answers.satisfies("", &ctx.value().value().text()))
    })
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
            .map(|v| {
                v.as_str()
                    .map_or_else(|| v.text().into_owned(), Cow::into_owned)
            })
            .filter(|name| !self.has.contains(name))
            .collect();
        let mut sets = vec![own];
        let all = schema.get("allOf").and_then(JsonRef::elements);
        let referred = schema
            .get("$ref")
            .and_then(JsonRef::as_str)
            .and_then(|reference| within(self.root, &reference));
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
    /// The verdict of the schema at `place`, a JSON Pointer into the
    /// challenge's schema, on `value`; None when it cannot be asked.
    fn outcome(&self, place: &str, value: &JsonValue) -> Option<openbindings::ValueOutcome> {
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
        Some(prepared.explain(value))
    }
    /// Whether the schema at `place` accepts `value`: a value ob holds is
    /// used unasked only on that verdict, never on none.
    fn satisfies(&self, place: &str, value: &str) -> bool {
        JsonValue::parse(value).is_ok_and(|value| {
            matches!(
                self.outcome(place, &value),
                Some(openbindings::ValueOutcome::Satisfies)
            )
        })
    }
    /// Why `value` fails the schema at `place`; `None` when it satisfies
    /// it, or when the schema gives no verdict, which leaves a value a
    /// person gave for the kind to judge.
    fn problems(&self, place: &str, value: &str, document: &ConformantDocument) -> Option<String> {
        let value = JsonValue::parse(value).ok()?;
        // An answer may be a secret, typed without echo, so a problem never
        // words it from the value, which would repeat a number back.
        match crate::values::judged(&self.outcome(place, &value)?, None, document) {
            crate::values::Outcome::Fails { problems, .. } => Some(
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
/// One member a person types the value of.
struct Entry<'e> {
    at: &'e str,
    name: &'e str,
    /// What names the value, when its schema gives a title.
    title: Option<&'e str>,
    spec: JsonRef<'e>,
    /// The schema that says which JSON types the value takes.
    typed: JsonRef<'e>,
    required: bool,
    /// Whether it is typed without echo.
    secret: bool,
}
/// Ask for one member's value. Its description, which is where a producer
/// says how to obtain the value and what form it takes (context document),
/// is relayed on a line of its own, as the walk's speaker's words, so none
/// of it reads as ob's; `described` is the schema that gives it, unless it
/// was said already. The prompt names the value as its schema does, by its
/// title, with the member's name; with no title, by the member's name.
async fn property(
    entry: Entry<'_>,
    described: Option<JsonRef<'_>>,
    walk: &Walk<'_>,
    check: impl Fn(&str) -> Option<String>,
) -> Result<Option<Asked>> {
    let Entry {
        at,
        name,
        title,
        spec,
        typed,
        required,
        secret,
    } = entry;
    let shown = text::visible(title.unwrap_or(name));
    if let Some(ann) = spec
        .get("oauth2")
        .filter(|v| v.kind() == openbindings::JsonKind::Object)
    {
        // The question names the hosts the annotation gives, so the person
        // knows the destination before saying yes (choice 79). It is
        // asked only where the annotation gives what a browser sign-in
        // needs: a client-credentials server, say, takes no browser.
        let annotation: serde_json::Value = serde_json::from_str(&ann.text()).unwrap_or_default();
        let annotation = &annotation;
        if let Err(why) = oauth::sign_in(annotation) {
            let provider = annotation
                .get("tokenUrl")
                .and_then(|v| v.as_str())
                .map(text::public_url)
                .unwrap_or_else(|| "the service's authorization provider".into());
            writeln!(crate::output::stderr(), "  a token comes from {provider}")?;
            writeln!(
                crate::output::stderr(),
                "  browser sign-in is unavailable: {why}"
            )?;
        } else {
            let hosts = oauth::hosts(annotation);
            let location = match hosts.as_slice() {
                [] => String::new(),
                hosts => format!(" at {}", text::visible(&text::series(hosts, "and"))),
            };
            if confirm(
                &format!("Sign in through your browser{location} for {shown}? [y/N] "),
                false,
                CONTEXT_HINT,
            )
            .await?
                && let Some(token) = oauth::acquire(annotation).await?
            {
                let mut asked = Asked::typed(quoted(&token.access));
                asked.acquired_renewals.insert(at.to_owned(), token.renewal);
                return Ok(Some(asked));
            }
            // Declined, or the browser did not finish: the token can still
            // be typed.
        }
    }
    if let Some(described) = described {
        walk.describe(name, described)?;
    }
    // A secret (context, Security) is typed without echo. Any other value
    // is shown as it is typed, so a typo can be seen.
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
    let types: Vec<Cow<'_, str>> = match typed.get("type") {
        Some(t) if t.as_str().is_some() => t.as_str().into_iter().collect(),
        Some(t) => t
            .elements()
            .into_iter()
            .flatten()
            .filter_map(|t| t.as_str())
            .collect(),
        None => vec![],
    };
    let mut again = false;
    loop {
        let answer = line(&format!("  {shown}{note}:{space}"), secret, CONTEXT_HINT).await?;
        if answer.is_empty() && !required {
            return Ok(None);
        }
        if answer.is_empty() {
            empty(&shown, &mut again)?;
            continue;
        }
        // What was typed is the string itself, or JSON for any other type
        // the schema names; with no type, the string unless only its JSON
        // reading satisfies the schema.
        let mut readings = vec![];
        if types.is_empty() || types.iter().any(|t| t == "string") {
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
                None => return Ok(Some(Asked::typed(reading))),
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

#[cfg(test)]
#[tokio::test]
async fn a_closed_terminal_reader_offers_private_file_input() {
    let (send, receive) = tokio::sync::oneshot::channel();
    drop(send);
    let mut reader = TerminalInput {
        remaining: Vec::new(),
        pending: Some(receive),
    };
    let error = reader.next().await.expect_err("closed terminal reader");
    assert!(
        error
            .message
            .contains("terminal reader stopped before returning an answer")
    );
    assert!(
        error
            .hints
            .iter()
            .any(|hint| hint.contains("--context @FILE"))
    );
}

/// One value named by aliases is asked for once, under the first name,
/// unless ob holds it under any; what it holds stays under its own name,
/// and every other member is walked as the object makes it.
#[cfg(test)]
#[test]
fn a_value_aliases_name_is_asked_for_once_unless_held_under_any() {
    let aliases = [vec!["zebra", "login"]];
    let parse = |text: &str| JsonValue::parse(text).unwrap();
    let (none, login, zebra) = (
        parse("{}"),
        parse(r#"{"login":"t"}"#),
        parse(r#"{"zebra":"t"}"#),
    );
    let both = parse(r#"{"zebra":"a","login":"b"}"#);
    let of = |held: &JsonValue, member: &str, required: bool| {
        alias_member(&aliases, member, Some(held.view()), required)
    };
    let pair = |held: &JsonValue| [of(held, "zebra", false), of(held, "login", false)];
    assert_eq!(pair(&none), [Some(true), None]);
    assert_eq!(alias_member(&aliases, "login", None, false), None);
    assert_eq!(pair(&login), [None, Some(false)]);
    assert_eq!(pair(&zebra), [Some(false), None]);
    assert_eq!(pair(&both), [Some(false), Some(false)]);
    // Unrelated members, optional ones too, and any where the kind names
    // no aliases.
    assert_eq!(
        [of(&none, "region", false), of(&login, "key", true)],
        [Some(false), Some(true)]
    );
    assert_eq!(alias_member(&[], "zebra", None, false), Some(false));
}

#[cfg(test)]
#[test]
fn terminal_boundaries_name_the_question_or_object_and_its_limit() {
    let mut answer = vec![b'x'];
    assert!(append_answer(&mut answer, b"123", "Tenant", 4).is_ok());
    let error = append_answer(&mut answer, b"5", "Tenant", 4).err().unwrap();
    assert!(
        error
            .message
            .contains("answer to Tenant exceeds the JSON size limit of 4 bytes")
    );
    let mut object = "{".to_owned();
    let error = append_member(&mut object, r#""id""#, "123", 9)
        .err()
        .unwrap();
    assert!(
        error
            .message
            .contains("context exceeds the JSON size limit of 9 bytes")
    );
    assert_eq!(object, "{");
}

#[cfg(test)]
#[test]
fn unavailable_terminal_echo_offers_private_file_input() {
    if std::env::var_os("OB_TEST_CLOSED_ECHO").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "service::prompt::unavailable_terminal_echo_offers_private_file_input",
            ])
            .env("OB_TEST_CLOSED_ECHO", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed")
        );
        return;
    }
    let Err(error) = hidden(true) else {
        panic!("expected non-terminal input")
    };
    let (says, hint) = if cfg!(windows) {
        (
            "cannot disable console echo",
            "give the context from a private file with --context @FILE",
        )
    } else {
        (
            "cannot disable terminal echo",
            "supply context with --context @FILE",
        )
    };
    assert!(error.message.contains(says), "{}", error.message);
    assert_eq!(error.hints, [hint]);
}
