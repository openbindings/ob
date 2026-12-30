//! Settling the revision (`basic/lifecycle` and `basic/versioning`). Legacy initialization and
//! per-request metadata are two paths, and the tool call is never the trial that chooses between
//! them.
use crate::{
    Revision,
    common::{Common, Found},
    data::{Side, TASKS, is_upstreams, text},
    link::{Answer, Challenge, Failure, Session, Stage, Work, within},
    request::FORM,
    schema::is_object,
    wire,
};
use openbindings::{JsonKind, JsonRef, JsonValue};
use std::{cell::Cell, future::poll_fn, task::Poll};

/// What client and server settled, and what the server said about itself.
#[derive(Clone, Debug)]
pub struct Agreement {
    pub revision: Revision,
    /// The server's capabilities object. `None` when it could not be read.
    pub capabilities: Option<JsonValue>,
    /// The server's words about its use as a whole.
    pub instructions: Option<String>,
    /// The `initialize` result as received, for a binding that reads it.
    pub initialized: Option<JsonValue>,
    /// Whether the server listed every permitted revision, and there was a choice.
    pub(crate) had_choice: bool,
}
impl Agreement {
    /// From the `initialize` or `server/discover` result.
    fn new(revision: Revision, said: Option<&JsonValue>) -> Self {
        let part = |name| said.and_then(|said| said.get(name));
        Self {
            revision,
            capabilities: part("capabilities")
                .filter(|capabilities| is_object(*capabilities))
                .map(|capabilities| capabilities.to_owned()),
            instructions: part("instructions")
                .and_then(|text| text.as_str())
                .map(|text| text.into_owned()),
            initialized: said.filter(|_| revision == Revision::Legacy2025).cloned(),
            had_choice: false,
        }
    }

    /// Whether the server declared what this pointer leads to.
    pub fn declares(&self, capability: &str) -> bool {
        declares(self.capabilities.as_ref().map(|declared| declared.view()), capability)
    }

    /// Whether it is known if the server has this feature. Only projection asks this, to keep "has
    /// none" apart from "could not be read".
    pub fn answers_for(&self, capability: &str) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|declared| declared.get(capability).is_none_or(is_object))
    }

    /// The extensions that the server announced, and the capabilities that upstream does not
    /// define. Without the extension for tasks, whose need a binding shows in its own way.
    pub fn announced(&self) -> Vec<String> {
        let names = |member| {
            let map = self.capabilities.as_ref().and_then(|declared| declared.get(member));
            let names = map.and_then(|map| map.members()).into_iter().flatten();
            names.filter_map(|named| named.name.as_str().map(|name| name.into_owned()))
        };
        let own = self.capabilities.as_ref().and_then(|declared| declared.view().members());
        let own = own.into_iter().flatten().filter_map(|named| text(named.name));
        names("extensions")
            .filter(|name| name != TASKS)
            .chain(names("experimental"))
            .chain(own.filter(|name| !is_upstreams(Side::Server, name)))
            .collect()
    }

    /// Whether a 2026-07-28 server is known to have no extension for tasks. Without it, no call
    /// becomes a task.
    pub(crate) fn lacks_tasks(&self) -> bool {
        self.answers_for("extensions")
            && self.capabilities.as_ref().is_some_and(|declared| {
                let named = declared.get("extensions").and_then(|named| named.get(TASKS));
                named.is_none()
            })
    }

    /// Whether a 2025-11-25 server declared `tasks.requests.tools.call`. Without it,
    /// `execution.taskSupport` means nothing.
    pub fn task_calls(&self) -> bool {
        self.revision == Revision::Legacy2025 && self.declares("/tasks/requests/tools/call")
    }
}

/// Whether these capabilities of a client or a server hold what the pointer leads to. A declaration
/// that cannot be read is no permission. Upstream declares `subscribe` and `listChanged` with
/// `true` and every other capability with an object.
pub(crate) fn declares(capabilities: Option<JsonRef<'_>>, capability: &str) -> bool {
    let at = |pointer: &str| capabilities.and_then(|declared| declared.at(pointer));
    let flag = capability.ends_with("/subscribe") || capability.ends_with("/listChanged");
    // A client that declares elicitation and names no mode has forms, and nothing else.
    let short = capability == FORM
        && at("/elicitation").is_some_and(|all| is_object(all) && all.is_empty() == Some(true));
    short
        || at(capability).is_some_and(|found| match flag {
            true => found.as_bool() == Some(true),
            false => is_object(found),
        })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoAgreement {
    /// No permitted revision is shared. Nothing was called.
    Refused,
    /// Somebody else opened this shared session under a revision that is not permitted here,
    /// although the server may have a permitted one. Nothing was called.
    Elsewhere,
    /// The server refused `initialize`, and the error does not say that the revision is the reason.
    /// Nothing was called.
    Unopened,
    /// The host's limit passed, and the server had not answered this method, or not taken this
    /// notification. Nothing was called.
    Silent(&'static str),
    /// There was no answer that says anything about the revision. Nothing was called.
    Unanswered(Failure),
}

/// Whether the server asks for authorization that a host could obtain (`basic/authorization`): 401,
/// or 403 with a Bearer challenge that says `insufficient_scope`. A link asks this function too.
pub fn wants_authorization(status: u16, challenges: &[Challenge]) -> bool {
    let scope = |challenge: &Challenge| challenge.bearer("error") == Some("insufficient_scope");
    status == 401 || (status == 403 && challenges.iter().any(scope))
}

/// Whether a server accepted a notification or an answer with this HTTP status. Upstream names one,
/// 202 (`basic/transports`), and another success does not say it.
pub fn is_accepted(status: u16) -> bool {
    status == 202
}

/// Whether a session is open once the server gave this HTTP status to `notifications/initialized`.
/// Any success keeps the order of the messages. The kind goes on then, and a link may open the
/// stream for messages of the server.
pub fn opens_session(status: u16) -> bool {
    matches!(status, 200..=299)
}

fn lists(versions: Option<JsonValue>, wanted: Revision) -> bool {
    versions.is_some_and(|versions| {
        versions.view().elements().is_some_and(|mut versions| {
            versions.any(|version| version.as_str().as_deref() == Some(wanted.as_str()))
        })
    })
}

/// Keep what the server said against the opening, for the host.
fn heed(session: &mut Session<'_>, answer: Option<&Answer>) {
    session.opening_failed(match answer {
        Some(Answer::Error { code, error, .. }) => Some((*code, error.clone())),
        _ => None,
    });
}

const READY: &str = "notifications/initialized";

/// Send the notification that opens the session, and wait until the server took it. Upstream has it
/// come before ordinary work (`basic/lifecycle`), and over HTTP a later message can arrive earlier.
async fn say_ready<'l>(
    session: &mut Session<'_>,
    limit: &impl Fn(&str) -> Work<'l, ()>,
) -> Result<(), NoAgreement> {
    let mut attempt = 0;
    loop {
        let sent = within(session.tell(READY, None), &mut limit("initialize")).await;
        let failure = match sent.ok_or(NoAgreement::Silent(READY))? {
            Ok(()) => return Ok(()),
            Err(Failure::Status(status)) if opens_session(status) => return Ok(()),
            Err(failure) => failure,
        };
        attempt += 1;
        if !session.may_repeat(&failure, Stage::Before, attempt).await {
            return Err(NoAgreement::Unanswered(failure));
        }
    }
}

async fn initialize<'l>(
    session: &mut Session<'_>,
    limit: &impl Fn(&str) -> Work<'l, ()>,
) -> Result<Agreement, NoAgreement> {
    let params = wire::initialize_params(&session.declares(), session.introduction());
    let mut attempt = 0;
    let answer = loop {
        let time = limit("initialize");
        let answer =
            session.ask_within(Revision::Legacy2025, "initialize", &params, Vec::new(), time).await;
        let Some(answer) = answer else {
            heed(session, None);
            return Err(NoAgreement::Silent("initialize"));
        };
        attempt += 1;
        if let Answer::Failed(failure) = &answer
            && session.may_repeat(failure, Stage::Before, attempt).await
        {
            continue;
        }
        break answer;
    };
    heed(session, Some(&answer));
    match answer {
        Answer::Result(result)
            if result.get("protocolVersion").and_then(|version| version.as_str()).as_deref()
                == Some(Revision::Legacy2025.as_str()) =>
        {
            say_ready(session, limit).await?;
            session.opened();
            Ok(Agreement::new(Revision::Legacy2025, Some(&result)))
        }
        // A server that failed has said nothing about its revision.
        Answer::Error { code: Some(-32603), .. } | Answer::Error { status: Some(500..), .. } => {
            Err(NoAgreement::Unanswered(Failure::Lost))
        }
        // The server says that it has other versions, or that it does not know this opening. The
        // first three codes belong to 2026-07-28 and later.
        Answer::Result(_) | Answer::Error { code: Some(-32022..=-32020 | -32601), .. } => {
            Err(NoAgreement::Refused)
        }
        Answer::Error { code, error, .. } => {
            let versions = error.value().at("/data/supported").map(|list| list.to_owned());
            let versions = versions.filter(|list| list.view().kind() == JsonKind::Array);
            let is_revision = match versions {
                Some(_) => !lists(versions, Revision::Legacy2025),
                // Likely, and no proof.
                None => code == Some(-32602),
            };
            match is_revision {
                true => Err(NoAgreement::Refused),
                false => Err(NoAgreement::Unopened),
            }
        }
        Answer::Failed(failure) => Err(NoAgreement::Unanswered(failure)),
    }
}

/// Agree on the first of `permitted` that the server has, or take over what the shared session
/// settled before. `silence` is the host's time for a trial that has a second way after it, and
/// `limit` its time for a request of this method. Each is asked for once for every message.
pub async fn settle<'l>(
    session: &mut Session<'_>,
    permitted: &[Revision],
    silence: impl Fn() -> Work<'l, ()>,
    limit: impl Fn(&str) -> Work<'l, ()>,
) -> Result<Agreement, NoAgreement> {
    let found = Common::opening(session.common()).await;
    match found {
        Found::Settled(agreed) if permitted.contains(&agreed.revision) => Ok(agreed),
        Found::Settled(_) => Err(NoAgreement::Elsewhere),
        // Nothing was sent for this invocation, and `initialize` is not sent twice.
        Found::GivenUp => Err(NoAgreement::Unanswered(Failure::NotSent)),
        Found::Ours(turn) => {
            let agreed = negotiate(session, permitted, &silence, &limit).await?;
            turn.settled(agreed.clone(), permitted);
            Ok(agreed)
        }
    }
}

/// Completes with the first of the two, and notes when that was `limit`.
fn first_of<'a>(
    mut silence: Work<'a, ()>,
    mut limit: Work<'a, ()>,
    is_over: &'a Cell<bool>,
) -> Work<'a, ()> {
    Box::pin(poll_fn(move |cx| {
        if silence.as_mut().poll(cx).is_ready() {
            return Poll::Ready(());
        }
        let passed = limit.as_mut().poll(cx);
        is_over.set(passed.is_ready());
        passed
    }))
}

/// Over HTTP a refusal of the trial with a `4xx` that holds no recognized modern error counts as a
/// 2025-11-25 server (`basic/versioning`). A link delivers a message in the body as the message,
/// and anything else as a bare status.
async fn negotiate<'l>(
    session: &mut Session<'_>,
    permitted: &[Revision],
    silence: &impl Fn() -> Work<'l, ()>,
    limit: &impl Fn(&str) -> Work<'l, ()>,
) -> Result<Agreement, NoAgreement> {
    let legacy = permitted.contains(&Revision::Legacy2025);
    if !permitted.contains(&Revision::Modern2026) {
        return initialize(session, limit).await;
    }
    let trial = "server/discover";
    // Whether the host's limit ended the trial, and not the silence of an older server.
    let is_over = Cell::new(false);
    let mut attempt = 0;
    let answer = loop {
        let fields = wire::modern_fields(trial, None);
        let offers = session.offers(Revision::Modern2026);
        let params = wire::discover_params(&offers, session.introduction());
        let time = match legacy {
            true => first_of(silence(), limit(trial), &is_over),
            false => limit(trial),
        };
        let answer = session.ask_within(Revision::Modern2026, trial, &params, fields, time).await;
        attempt += 1;
        // It says nothing about the revision, so the trial is sent again.
        if let Some(Answer::Failed(failure)) = &answer
            && session.may_repeat(failure, Stage::Before, attempt).await
        {
            continue;
        }
        break answer;
    };
    heed(session, answer.as_ref());
    let mut said = None;
    // Versions named by a server that speaks the modern form.
    let versions = match answer {
        Some(Answer::Result(result)) => {
            let versions = result.get("supportedVersions").map(|list| list.to_owned());
            said = Some(result);
            versions
        }
        Some(Answer::Error { code: Some(-32022), error, .. }) => {
            error.value().at("/data/supported").map(|list| list.to_owned())
        }
        // Recognized modern errors. Falling back is forbidden and nothing is shared.
        Some(Answer::Error { code: Some(-32021 | -32020), .. }) => None,
        // A server that failed has said nothing about its revision.
        Some(Answer::Error { status: Some(500..), .. }) => {
            return Err(NoAgreement::Unanswered(Failure::Lost));
        }
        None if !legacy || is_over.get() => return Err(NoAgreement::Silent(trial)),
        // This client has no second way that it would have to choose in time.
        Some(Answer::Error { code: Some(-32603), .. }) if !legacy => {
            return Err(NoAgreement::Unanswered(Failure::Lost));
        }
        // Any other error, a bare refusal, or silence over stdio means a legacy server.
        Some(Answer::Error { .. } | Answer::Failed(Failure::Status(400..=499))) | None => {
            return if legacy {
                initialize(session, limit).await
            } else {
                Err(NoAgreement::Refused)
            };
        }
        Some(Answer::Failed(Failure::Unauthorized { status, challenges }))
            if !wants_authorization(status, &challenges) =>
        {
            return if legacy {
                initialize(session, limit).await
            } else {
                Err(NoAgreement::Refused)
            };
        }
        Some(Answer::Failed(failure)) => return Err(NoAgreement::Unanswered(failure)),
    };
    let has = |revision: &Revision| lists(versions.clone(), *revision);
    let had_choice = permitted.len() > 1 && permitted.iter().all(has);
    let agreed = match permitted.iter().copied().find(has) {
        Some(Revision::Modern2026) => Agreement::new(Revision::Modern2026, said.as_ref()),
        Some(Revision::Legacy2025) => initialize(session, limit).await?,
        None => return Err(NoAgreement::Refused),
    };
    Ok(Agreement { had_choice, ..agreed })
}
