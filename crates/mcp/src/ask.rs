//! What a server asks of its client, and who answers. Pure but for [`Answerer`], which the host
//! supplies. The client never agrees, fills in, opens or runs anything by itself.
use crate::{
    Revision,
    data::Server,
    json::{entries, object, quote},
    kept::Keeper,
    link::{Asker, Outgoing, Work, legacy_fields},
    request::owned,
};
use openbindings::{JsonKind, JsonObject, JsonRef, JsonValue};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    future::poll_fn,
    rc::Rc,
    task::Poll,
};

/// How many questions may wait at once, and how many bytes they may have together. One that does
/// not fit counts as refused. For a `tasks/result` there is no such answer: when it does not fit,
/// the session ends, and work that was handed out in it may end too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    pub questions: usize,
    pub bytes: usize,
}
impl Default for Room {
    fn default() -> Self {
        Self { questions: 32, bytes: 1024 * 1024 }
    }
}
/// How many completed URL elicitations are remembered, and how long an id may be. After more, only
/// the person can say that the client may go on. Limits of this implementation.
const MOST_COMPLETED: usize = 1024;
/// The key that ties a message to a 2025-11-25 task.
const RELATED_TASK: &str = "io.modelcontextprotocol/related-task";

/// What somebody can answer for a server. The client declares exactly this.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offers {
    /// Data that a person fills in.
    pub form: bool,
    /// An address that a person opens.
    pub url: bool,
    pub sampling: Option<Sampling>,
    pub roots: Option<Roots>,
    pub tasks: Late,
}
/// A model's work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sampling {
    pub tools: bool,
    pub context: bool,
}
/// Which questions somebody can still answer after hours. A 2025-11-25 server may then ask for them
/// as tasks. Without an [`Answerer::keeper`] this counts for nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Late {
    /// Forms and addresses, as far as they are offered.
    pub elicitation: bool,
    pub sampling: bool,
}
impl Late {
    pub(crate) fn any(self) -> bool {
        self.elicitation || self.sampling
    }
}
/// The folders that are shared.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Roots {
    /// Whether [`Answerer::changed`] reports changes. Only 2025-11-25 has a word for that.
    pub reports_changes: bool,
}
impl Offers {
    /// The same for an exchange that keeps no question as a task.
    pub(crate) fn at_once(self) -> Self {
        Self { tasks: Late::default(), ..self }
    }

    /// The members of upstream's client capabilities object.
    pub(crate) fn declared(&self, revision: Revision) -> Vec<(&'static str, String)> {
        let flags = |flags: [(&'static str, bool); 2]| {
            object(flags.into_iter().filter(|(_, on)| *on).map(|(name, _)| (name, "{}".to_owned())))
        };
        let mut members = Vec::new();
        if self.form || self.url {
            members.push(("elicitation", flags([("form", self.form), ("url", self.url)])));
        }
        if let Some(sampling) = self.sampling {
            let flags = flags([("tools", sampling.tools), ("context", sampling.context)]);
            members.push(("sampling", flags));
        }
        if let Some(roots) = self.roots {
            let changes = roots.reports_changes && revision == Revision::Legacy2025;
            members.push(("roots", object(changes.then(|| ("listChanged", "true".to_owned())))));
        }
        // 2026-07-28 has no tasks of a client in its core.
        if self.tasks.any() && revision == Revision::Legacy2025 {
            let requests = [
                (self.tasks.elicitation, "elicitation", "create"),
                (self.tasks.sampling, "sampling", "createMessage"),
            ];
            let requests = requests.into_iter().filter(|(on, ..)| *on);
            let requests =
                object(requests.map(|(_, of, name)| (of, object([(name, "{}".to_owned())]))));
            members.push(("tasks", object([("cancel", "{}".to_owned()), ("requests", requests)])));
        }
        members
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    Form,
    Url,
    Sampling,
    Roots,
}
impl Need {
    pub fn method(self) -> &'static str {
        match self {
            Self::Form | Self::Url => "elicitation/create",
            Self::Sampling => "sampling/createMessage",
            Self::Roots => "roots/list",
        }
    }
}

/// One question. All of it is the server's word, unverified.
#[derive(Clone, Debug)]
pub struct Question {
    /// Tells this question from every other one that this program asks. Two can have the same
    /// words. The host gives nothing back for it.
    pub mark: u64,
    /// The address or the program that the source names, and not what the server calls itself.
    /// **The answer goes there, whoever asked,** and the server there can read it. It is also who
    /// asks, unless `origin` names another.
    pub server: Server,
    /// Who asks, when a redirect led to another origin than the address in `server`. The answer
    /// goes to `server` first, which should lead it here. Whoever is asked has to see both.
    pub origin: Option<String>,
    pub need: Need,
    /// As received. For [`Need::Url`] `url` is a string and holds the full address.
    pub params: Option<JsonValue>,
}

/// Who answers. A host can hand each question to an operation of its own, or ask a person.
///
/// What upstream demands towards the person is the duty of whoever answers (`client/elicitation`,
/// `client/sampling`, `client/roots`): show which server asks, through which server the answer
/// goes, and the full address, before anything else happens. Never fetch the address beforehand,
/// and open it only after consent, where neither client nor model can read what is typed. Offer to
/// decline. Let the person review a form before it is sent. Share folders only with permission.
pub trait Answerer {
    /// Asked once for each invocation, before the server is told anything.
    fn offers(&self) -> Offers;
    /// The result as the server gets it, in upstream's form for the method, or `None` to refuse.
    /// Several may be open at once. Dropping the work means that nobody waits for the answer any
    /// more.
    fn ask(&self, question: Question) -> Work<'_, Option<JsonObject>>;
    /// How much may wait at once.
    fn room(&self) -> Room {
        Room::default()
    }
    /// What it takes to keep questions of this server as tasks. **What a 2025-11-25 server asks by
    /// a request goes there then,** and not to [`Self::ask`]. `None`, the default: this host
    /// cannot, and the client does not declare it.
    fn keeper(&self, _server: &Server) -> Option<Rc<dyn Keeper>> {
        None
    }
    /// The server withdrew the question with this [`Question::mark`] and gave a reason, a text for
    /// people. Called just before the work of that question is dropped, and only when there is a
    /// reason. A host may show or log it. It must not wait or panic.
    fn withdrawn(&self, _mark: u64, _reason: &str) {}
    /// Completes when the folders changed, once for each change. A change since [`Self::offers`],
    /// or since this last completed, completes it at once.
    fn changed(&self) -> Work<'_, ()> {
        Box::pin(std::future::pending())
    }
    /// A person agreed to open every address that `server` wants opened before a call, and the
    /// server has not said that all of it is done. `true`: the person knows that and says to go on.
    /// `false`: the host waits no longer. Without a host that ends this, the client waits for the
    /// server, or until the caller cancels.
    fn go_on(&self, server: &Server) -> Work<'_, bool>;
}

/// Whether this is an object without a repeated member name.
fn is_plain(value: JsonRef<'_>) -> bool {
    let mut seen = BTreeSet::new();
    let name = |name: JsonRef<'_>| name.as_str().unwrap_or_else(|| name.text()).into_owned();
    value.members().is_some_and(|mut members| members.all(|member| seen.insert(name(member.name))))
}

/// Which need this is, when somebody offered to answer it. Otherwise the code of the refusal.
fn judge(method: &str, params: Option<JsonRef<'_>>, offers: &Offers) -> Result<Need, i64> {
    const UNKNOWN: i64 = -32601;
    const UNUSABLE: i64 = -32602;
    let member = |name: &str| params.and_then(|params| params.get(name));
    let need = match method {
        "elicitation/create" => {
            let mode = match member("mode") {
                None => Some(Cow::Borrowed("form")),
                Some(mode) => mode.as_str(),
            };
            match mode.as_deref() {
                Some("form") if offers.form => Need::Form,
                Some("url") if offers.url => Need::Url,
                _ => return Err(UNUSABLE),
            }
        }
        "sampling/createMessage" => {
            let sampling = offers.sampling.ok_or(UNKNOWN)?;
            if !sampling.tools && ["tools", "toolChoice"].iter().any(|n| member(n).is_some()) {
                return Err(UNUSABLE);
            }
            Need::Sampling
        }
        "roots/list" => offers.roots.map(|_| Need::Roots).ok_or(UNKNOWN)?,
        _ => return Err(UNKNOWN),
    };
    // Two readers of a repeated name could see two questions.
    let readable = params.map_or(need == Need::Roots, is_plain);
    let shown = need != Need::Url || member("url").is_some_and(|u| u.kind() == JsonKind::String);
    if readable && shown { Ok(need) } else { Err(UNUSABLE) }
}

/// The members of a result, or the code of an error.
pub(crate) type Outcome = Result<Vec<(String, String)>, i64>;

/// What the server is told when somebody could answer and does not.
pub(crate) fn refusal(need: Need) -> Outcome {
    match need {
        Need::Form | Need::Url => Ok(vec![("action".to_owned(), quote("cancel"))]),
        Need::Sampling => Err(-1),
        // An empty list would say that there are no folders.
        Need::Roots => Err(-32603),
    }
}
pub(crate) fn outcome(need: Need, answer: Option<JsonObject>) -> Outcome {
    let members = answer.and_then(|answer| owned(answer.value().view()));
    members.map_or_else(|| refusal(need), Ok)
}

/// The result with the key that ties it to this task. `task` is JSON text.
pub(crate) fn tied(mut result: Vec<(String, String)>, task: String) -> Vec<(String, String)> {
    let own = result.iter().position(|(name, _)| name == "_meta");
    let own = own.map(|place| result.remove(place).1);
    let own = own.and_then(crate::json::value).and_then(|own| owned(own.view()));
    let mut own = own.unwrap_or_default();
    own.retain(|(name, _)| name != RELATED_TASK);
    own.push((RELATED_TASK.to_owned(), task));
    result.push(("_meta".to_owned(), entries(&own)));
    result
}

/// The reply to a 2025-11-25 request. A result about a task has to say so
/// (`basic/utilities/tasks`).
pub(crate) fn reply(request: &JsonValue, outcome: Outcome) -> Outgoing {
    let meta = request.get("params").and_then(|params| params.get("_meta"));
    let task = meta.and_then(|meta| meta.get(RELATED_TASK)).map(|task| task.text().into_owned());
    let outcome = outcome.map(|result| match task {
        Some(task) => tied(result, task),
        None => result,
    });
    reply_under(request.get("id").map(|id| id.text()).as_deref(), outcome)
}
/// The reply to the request with this id, which is JSON text.
pub(crate) fn reply_under(id: Option<&str>, outcome: Outcome) -> Outgoing {
    let (name, value) = match outcome {
        Ok(result) => ("result", entries(&result)),
        Err(code) => {
            let words = match code {
                -1 => "Rejected",
                -32601 => "Method not found",
                -32602 => "Not declared, or not readable",
                _ => "Not available",
            };
            ("error", object([("code", code.to_string()), ("message", quote(words))]))
        }
    };
    let id = id.unwrap_or("null").to_owned();
    let message = object([("jsonrpc", quote("2.0")), ("id", id), (name, value)]);
    Outgoing::new(message.replace(['\r', '\n'], ""), legacy_fields())
}

/// What to do with a request of a 2025-11-25 server.
pub(crate) enum Served {
    Reply(Outgoing),
    /// Somebody can answer. [`answered`] makes the reply, or [`crate::kept::Keeping`] when the
    /// server asked for a task and may.
    Put {
        need: Need,
        as_task: bool,
    },
}
/// `None` for a message that is no request.
pub(crate) fn serve(message: &JsonValue, offers: &Offers) -> Option<Served> {
    let method = message.get("method")?;
    message.get("id")?;
    let judged = match method.as_str().as_deref() {
        Some("ping") => return Some(Served::Reply(reply(message, Ok(Vec::new())))),
        method => judge(method.unwrap_or_default(), message.get("params"), offers),
    };
    let as_task = |need: Need| {
        let may = match need {
            Need::Form | Need::Url => offers.tasks.elicitation,
            Need::Sampling => offers.tasks.sampling,
            Need::Roots => false,
        };
        // Without a declaration the member has to be ignored (`basic/utilities/tasks`).
        may && message.at("/params/task").is_some_and(|task| task.kind() == JsonKind::Object)
    };
    Some(match judged {
        Ok(need) => Served::Put { need, as_task: as_task(need) },
        Err(code) => Served::Reply(reply(message, Err(code))),
    })
}
pub(crate) fn answered(
    request: &JsonValue,
    need: Need,
    answer: Option<JsonObject>,
    asker: Asker,
) -> Outgoing {
    // A refusal is written here, and nothing in it comes from anybody.
    let asker = answer.is_some().then_some(asker);
    Outgoing { answers: asker, ..reply(request, outcome(need, answer)) }
}
/// The reply when nobody is asked, although `offers` was declared.
pub(crate) fn decline(message: &JsonValue, offers: &Offers) -> Option<Outgoing> {
    Some(match serve(message, offers)? {
        Served::Reply(reply) => reply,
        Served::Put { need, as_task: false } => reply(message, refusal(need)),
        // A result would stand where the server expects a task.
        Served::Put { need: Need::Sampling, .. } => reply(message, Err(-1)),
        Served::Put { .. } => reply(message, Err(-32603)),
    })
}

/// One entry of a 2026-07-28 `inputRequests`, or of the list of a `-32042` error.
pub(crate) struct Entry {
    pub key: String,
    pub need: Need,
    pub params: Option<JsonValue>,
}
/// Every entry of `inputRequests`. `None` when somebody can answer some of them at most.
pub(crate) fn read_requests(asks: &JsonValue, offers: &Offers, room: Room) -> Option<Vec<Entry>> {
    if !is_plain(asks.view())
        || asks.view().members()?.count() > room.questions
        || asks.text().len() > room.bytes
    {
        return None;
    }
    let read = |(key, request): (String, String)| {
        let request = crate::json::value(request)?;
        if !is_plain(request.view()) {
            return None;
        }
        let params = request.get("params");
        let need = judge(&request.get("method")?.as_str()?, params, offers).ok()?;
        Some(Entry { key, need, params: params.map(|params| params.to_owned()) })
    };
    owned(asks.view())?.into_iter().map(read).collect()
}
/// The same for a list of elicitations that must come first.
pub(crate) fn read_elicitations(
    list: &JsonValue,
    offers: &Offers,
    room: Room,
) -> Option<Vec<Entry>> {
    let items = list.view().elements().filter(|items| items.len() <= room.questions)?;
    if list.text().len() > room.bytes {
        return None;
    }
    let read = |item: JsonRef<'_>| {
        let need = judge(Need::Url.method(), Some(item), offers).ok()?;
        let key = item.get("elicitationId")?.as_str()?.into_owned();
        (need == Need::Url).then(|| Entry { key, need, params: Some(item.to_owned()) })
    };
    items.map(read).collect()
}
/// An answer for `inputResponses`. `None` for a refusal that has no form there.
pub(crate) fn sendable(need: Need, answer: Option<JsonObject>) -> Option<String> {
    outcome(need, answer).ok().map(|members| entries(&members))
}
/// Whether a person agreed.
pub(crate) fn is_accepted(answer: Option<&JsonObject>) -> bool {
    let action = answer.and_then(|answer| answer.member("action").ok().flatten());
    action.is_some_and(|action| action.view().as_str().as_deref() == Some("accept"))
}

/// All values, in the order of `works`, or `None` as soon as one is `None`.
pub(crate) async fn every<T>(mut works: Vec<Work<'_, Option<T>>>) -> Option<Vec<T>> {
    let mut found: Vec<Option<T>> = works.iter().map(|_| None).collect();
    poll_fn(|cx| {
        for (work, found) in works.iter_mut().zip(&mut found) {
            if found.is_none() {
                match work.as_mut().poll(cx) {
                    Poll::Ready(None) => return Poll::Ready(None),
                    Poll::Ready(value) => *found = value,
                    Poll::Pending => {}
                }
            }
        }
        if found.iter().any(Option::is_none) {
            return Poll::Pending;
        }
        Poll::Ready(Some(found.iter_mut().filter_map(Option::take).collect()))
    })
    .await
}

/// Which URL elicitations the server called complete, and in which round each first was.
#[derive(Default)]
pub(crate) struct Completed {
    round: usize,
    first: BTreeMap<String, usize>,
}
impl Completed {
    pub(crate) fn begin_round(&mut self) {
        self.round += 1;
    }
    /// Take in a notification. Only the first for an id counts.
    pub(crate) fn hear(&mut self, message: &JsonObject) {
        let method = message.value().get("method").and_then(|method| method.as_str());
        if method.as_deref() != Some("notifications/elicitation/complete") {
            return;
        }
        let id = message.value().at("/params/elicitationId").and_then(|id| id.as_str());
        if let Some(id) = id.filter(|id| id.len() <= MOST_COMPLETED)
            && self.first.len() < MOST_COMPLETED
        {
            self.first.entry(id.into_owned()).or_insert(self.round);
        }
    }
    /// Whether the first notice for this id came in the present round.
    pub(crate) fn holds(&self, id: &str) -> bool {
        self.first.get(id) == Some(&self.round)
    }
}
