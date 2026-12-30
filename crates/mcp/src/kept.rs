//! Questions of a 2025-11-25 server that this client keeps as tasks. The ids, the times and the
//! answers are the host's.
use crate::{
    ask::{self, Need, Offers, Outcome, Question, outcome, refusal, reply, reply_under, tied},
    common::Common,
    data::Server,
    json::{object, quote},
    link::{Asker, Connector, Fields, Link, Outgoing, Parting, Session, Work},
};
use openbindings::{JsonObject, JsonRef, JsonValue};
use std::{
    fmt,
    rc::Rc,
    sync::Arc,
    task::{Context, Poll, Waker},
};

/// An unknown id, and a task that has ended and cannot be cancelled. Upstream requires this code
/// for both (`basic/utilities/tasks`).
const UNUSABLE: i64 = -32602;

/// How long the client still waits for the server's word about an outcome that has left, when the
/// time of the question has passed, in milliseconds. [`Keeper::longest_ms`] holds here too when it
/// is shorter. Once for each question. A limit of this implementation.
pub const LAST_WORD_MS: u64 = 60_000;

/// What a host gives this client so that it can keep questions as tasks. The works may outlive the
/// invocation, because the session stays open for its tasks.
///
/// **One keeper is for one server and one user**, those of the invocation. It may serve several
/// invocations.
pub trait Keeper {
    /// As [`crate::ask::Answerer::ask`], for everything that this server asks by a request, whether
    /// as a task or not. **Nobody is asked twice:** when the session stays, the work goes on there.
    /// Dropping it says that nobody waits for the answer any more. That is how a host hears that a
    /// plain question has lapsed.
    fn ask(&self, question: Question) -> Work<'static, Option<JsonObject>>;
    /// A new id. **Nobody may be able to guess it** (`basic/utilities/tasks`), and none is given
    /// twice.
    fn task_id(&self) -> String;
    /// The time as ISO 8601.
    fn now(&self) -> String;
    /// For how many milliseconds a task is kept at most, and when the server names no time.
    /// Upstream wants this maximum documented. `None`: without end. Only the host then ends a
    /// session that stays.
    fn longest_ms(&self) -> Option<u64>;
    /// Completes when this time has passed, and never earlier. **It runs from this call on**, and
    /// not from the first poll: when nobody polled meanwhile, the next poll completes it.
    fn passes(&self, ms: u64) -> Work<'static, ()>;
    /// The connector of the invocation, for the same user. In a session that stays it decides about
    /// authorization, and its [`Connector::answerer`] answers what else the server asks and reports
    /// folders. That one has to be there still, because the session declared it.
    fn connector(&self) -> &dyn Connector;
    /// This question, kept as a task, is over, and the server neither cancelled it nor is known to
    /// have taken its outcome: its time has passed, or the session ended, for whatever reason. Told
    /// once for each. **With [`State::Sent`] nobody may be asked or charged again,** and nobody may
    /// be told that the answer did not arrive: it may have, and may still. When the program is
    /// killed, or a [`Staying`] is forgotten without being dropped, nobody can tell. It must not
    /// wait or panic, because it is also called when a caller leaves.
    fn lost(&self, lost: Remaining);
    /// The invocation is over, and the server may still need this session. The host lets it go on
    /// with [`Staying::run`], or closes it by dropping it. It must not wait or panic, because the
    /// caller gets its result only after this returns.
    ///
    /// **Do not put it aside and forget it.** Then the program that was started goes on running, or
    /// the server keeps its HTTP session, and nobody answers. A server can leave one with each
    /// call, so limit how many there are.
    fn stay(&self, staying: Staying);
}

#[derive(Clone, Debug)]
struct Task {
    id: String,
    /// The mark of the question. Every reply that brings the outcome has it too.
    mark: u64,
    need: Need,
    /// `None` once nothing in the outcome comes from anybody, because it is a refusal of this
    /// client.
    asker: Option<Asker>,
    /// The bytes of the request.
    size: usize,
    created: String,
    changed: String,
    /// In milliseconds from the creation. `None` is without end.
    ttl: Option<u64>,
    cancelled: bool,
    /// Whether the server did that. Otherwise the client took its work back.
    by_server: bool,
    /// What the request would have been answered with. `None` while nobody answered.
    outcome: Option<Outcome>,
    /// Whether that has left at least once.
    sent: bool,
    /// Whether the server took that.
    fetched: bool,
    /// The ids of the `tasks/result` that wait for it, as JSON text. A value would keep its whole
    /// message in memory.
    waiting: Vec<String>,
}
impl Task {
    /// Upstream's task object.
    fn fields(&self) -> Vec<(String, String)> {
        let status = match &self.outcome {
            _ if self.cancelled => "cancelled",
            None => "working",
            Some(Ok(_)) => "completed",
            Some(Err(_)) => "failed",
        };
        [
            ("taskId", quote(&self.id)),
            ("status", quote(status)),
            ("createdAt", quote(&self.created)),
            ("lastUpdatedAt", quote(&self.changed)),
            ("ttl", self.ttl.map_or_else(|| "null".to_owned(), |ttl| ttl.to_string())),
        ]
        .map(|(name, value)| (name.to_owned(), value))
        .into()
    }

    /// What `tasks/result` says of a task that has ended.
    fn result(&self, request: &str, outcome: &Outcome) -> Outgoing {
        let task = object([("taskId", quote(&self.id))]);
        let outcome = outcome.clone().map(|result| tied(result, task));
        let reply = reply_under(Some(request), outcome);
        Outgoing { mark: Some(self.mark), answers: self.asker.clone(), ..reply }
    }

    /// What the host hears of it.
    fn remaining(&self) -> Remaining {
        let state = match self.outcome {
            // Only an open one can be cancelled.
            _ if self.cancelled => State::Open,
            None => State::Open,
            Some(_) if self.fetched => State::Fetched,
            Some(_) if self.sent => State::Sent,
            Some(_) => State::Answered,
        };
        let (task, created) = (self.id.clone(), self.created.clone());
        Remaining { task, mark: self.mark, need: self.need, state, created, ttl: self.ttl }
    }

    /// Whether the host has to hear of it when it is over.
    fn would_be_lost(&self) -> bool {
        !self.fetched && !self.by_server
    }

    /// The task ends so. The replies to whoever waited for that.
    fn end(&mut self, outcome: Outcome, now: Option<String>) -> Vec<Outgoing> {
        self.changed = now.unwrap_or_else(|| self.changed.clone());
        let waiting = std::mem::take(&mut self.waiting);
        let replies = waiting.iter().map(|id| self.result(id, &outcome)).collect();
        self.outcome = Some(outcome);
        replies
    }

    /// The outcome for whoever asked while the work was being taken back.
    fn release(&mut self) -> Vec<Outgoing> {
        let Some(outcome) = self.outcome.clone() else {
            return Vec::new();
        };
        let waiting = std::mem::take(&mut self.waiting);
        waiting.iter().map(|id| self.result(id, &outcome)).collect()
    }

    fn cancel(&mut self, now: Option<String>) -> Vec<Outgoing> {
        (self.cancelled, self.asker) = (true, None);
        self.end(refusal(self.need), now)
    }

    /// The bytes that wait with this task.
    fn bytes(&self) -> usize {
        self.waiting.iter().map(|id| weight(id)).fold(self.size, usize::saturating_add)
    }
}
/// For the local host only: a `tasks/result` found no room ([`Room`]) to wait for its outcome. The
/// server would take any other answer for the outcome (`basic/utilities/tasks`), so it got none,
/// and the session was ended.
///
/// [`Room`]: crate::ask::Room
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoRoom;
impl fmt::Display for NoRoom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("no room for one more question about a task, so the session was ended")
    }
}
impl std::error::Error for NoRoom {}

/// What an id takes that waits. A short one is not free.
fn weight(id: &str) -> usize {
    id.len().saturating_add(size_of::<String>())
}

/// The tasks of one session, without anything that runs.
#[derive(Clone, Debug, Default)]
pub(crate) struct Kept(Vec<Task>);

impl Kept {
    /// Whether somebody may still answer this one.
    fn is_open(&self, id: &str) -> bool {
        self.0.iter().any(|task| task.id == id && task.outcome.is_none())
    }

    /// Somebody answered or refused.
    fn settle(&mut self, id: &str, answer: Option<JsonObject>, now: String) -> Vec<Outgoing> {
        let task = self.0.iter_mut().find(|task| task.id == id && task.outcome.is_none());
        let Some(task) = task else {
            return Vec::new();
        };
        if answer.is_none() {
            task.asker = None;
        }
        task.end(outcome(task.need, answer), Some(now))
    }

    /// Answer `tasks/get`, `tasks/result` and `tasks/cancel`. `None` for any other message. No
    /// reply yet when the result of an open task is asked for. `free` is how many bytes may still
    /// wait. `holds` says that the work is being taken back, so an outcome that is there has to
    /// wait too.
    pub(crate) fn answer(
        &mut self,
        request: &JsonValue,
        now: Option<String>,
        free: usize,
        holds: bool,
    ) -> Option<Result<Vec<Outgoing>, NoRoom>> {
        let method = request.get("method").and_then(|method| method.as_str())?;
        let is_ours = matches!(&*method, "tasks/get" | "tasks/result" | "tasks/cancel");
        let own = request.get("id").map(|id| id.text().into_owned()).filter(|_| is_ours)?;
        let say = |outcome: Outcome| vec![reply_under(Some(&own), outcome)];
        let id = request.at("/params/taskId").and_then(|id| id.as_str());
        let Some(task) = self.0.iter_mut().find(|task| Some(&*task.id) == id.as_deref()) else {
            return Some(Ok(say(Err(UNUSABLE))));
        };
        Some(Ok(match (&*method, task.outcome.clone()) {
            ("tasks/get", _) => say(Ok(task.fields())),
            ("tasks/result", Some(outcome)) if !holds => vec![task.result(&own, &outcome)],
            ("tasks/result", _) if weight(&own) <= free => {
                task.waiting.push(own);
                Vec::new()
            }
            ("tasks/result", _) => return Some(Err(NoRoom)),
            (_, Some(_)) => say(Err(UNUSABLE)),
            (_, None) => {
                let released = task.cancel(now);
                task.by_server = true;
                let mut replies = say(Ok(task.fields()));
                replies.extend(released);
                replies
            }
        }))
    }
}

/// What still runs for a task: the question to the host, until it is answered, and the time.
struct Running {
    task: String,
    answer: Option<Work<'static, Option<JsonObject>>>,
    /// `None` for a task that is kept without end, and for one that is overdue while the host
    /// decides.
    passes: Option<Work<'static, ()>>,
    overdue: Overdue,
}
/// What became of a question whose time has passed, although its outcome left and nobody knows
/// whether the server took it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Overdue {
    /// Its time has not passed.
    No,
    /// The host decides about a refusal, and it had no last wait yet.
    Held,
    /// The last wait has begun. There is no other.
    Last,
}
impl Running {
    /// Wait a little longer for the server's word.
    fn wait_once_more(&mut self, keeper: &dyn Keeper) {
        let longest = keeper.longest_ms().unwrap_or(LAST_WORD_MS);
        self.passes = Some(keeper.passes(LAST_WORD_MS.min(longest)));
        self.overdue = Overdue::Last;
    }

    /// Nothing is waited for any more.
    fn end_now(&mut self) {
        self.passes = Some(Box::pin(std::future::ready(())));
        self.overdue = Overdue::Last;
    }

    /// Its time has passed, and nobody knows whether the server took the outcome. Whether to go on
    /// waiting for its word. `deciding` is as in [`Keeping::advance`].
    fn waits_on(&mut self, keeper: &dyn Keeper, deciding: bool, cx: &mut Context<'_>) -> bool {
        let had_last = self.overdue == Overdue::Last;
        if deciding {
            self.passes = None;
            self.overdue = if had_last { Overdue::Last } else { Overdue::Held };
            return true;
        }
        if had_last {
            return false;
        }
        self.wait_once_more(keeper);
        !self.has_passed(cx)
    }

    fn has_passed(&mut self, cx: &mut Context<'_>) -> bool {
        self.passes.as_mut().is_some_and(|passes| passes.as_mut().poll(cx).is_ready())
    }
}

/// A question that waits for its answer.
pub(crate) struct Open<'a> {
    /// The server's request, which the reply names.
    pub(crate) request: JsonValue,
    /// [`Question::mark`].
    pub(crate) mark: u64,
    pub(crate) need: Need,
    pub(crate) asker: Asker,
    pub(crate) work: Work<'a, Option<JsonObject>>,
}
/// Those of one session that are no tasks.
#[derive(Default)]
pub(crate) struct Questions<'a>(pub(crate) Vec<Open<'a>>);
impl Questions<'_> {
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn bytes(&self) -> usize {
        let sizes = self.0.iter().map(|open| open.request.text().len());
        sizes.fold(0, usize::saturating_add)
    }

    /// The reply to one that was answered.
    pub(crate) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Outgoing> {
        for place in 0..self.0.len() {
            if let Poll::Ready(answer) = self.0[place].work.as_mut().poll(cx) {
                let Open { request, need, asker, .. } = self.0.remove(place);
                return Poll::Ready(ask::answered(&request, need, answer, asker));
            }
        }
        Poll::Pending
    }

    /// The server needs no answer to these any more. `tell` hears the mark of each.
    pub(crate) fn withdraw(&mut self, is_meant: impl Fn(JsonRef<'_>) -> bool, tell: impl Fn(u64)) {
        self.0.retain(|open| {
            let goes = open.request.get("id").is_some_and(&is_meant);
            if goes {
                tell(open.mark);
            }
            !goes
        });
    }

    /// Nobody waits for an answer any longer, and the server is told so. An answer that is there is
    /// sent as it is, and every other question is refused.
    pub(crate) fn settle(&mut self, offers: &Offers) -> Vec<Outgoing> {
        let mut cx = Context::from_waker(Waker::noop());
        let mut replies = Vec::new();
        while let Poll::Ready(reply) = self.poll(&mut cx) {
            replies.push(reply);
        }
        replies.extend(self.take().iter().filter_map(|request| ask::decline(request, offers)));
        replies
    }

    /// Nobody answers any more. The requests.
    pub(crate) fn take(&mut self) -> Vec<JsonValue> {
        self.0.drain(..).map(|open| open.request).collect()
    }
}

/// The tasks of one session, with what runs for them.
pub(crate) struct Keeping {
    keeper: Rc<dyn Keeper>,
    kept: Kept,
    running: Vec<Running>,
    /// What leaves next.
    due: Vec<Outgoing>,
    /// The questions that are no tasks.
    plain: Questions<'static>,
}
/// However the session ends, this is where the host hears what was lost with it.
impl Drop for Keeping {
    fn drop(&mut self) {
        self.tell_lost();
    }
}
impl Keeping {
    pub(crate) fn new(keeper: Rc<dyn Keeper>) -> Self {
        let (running, due) = (Vec::new(), Vec::new());
        Self { keeper, kept: Kept::default(), running, due, plain: Questions::default() }
    }

    pub(crate) fn keeper(&self) -> Rc<dyn Keeper> {
        self.keeper.clone()
    }

    /// Every task that is over with the session, and that the server neither took nor cancelled.
    fn tell_lost(&self) {
        let lost = self.kept.0.iter().filter(|task| task.would_be_lost());
        lost.for_each(|task| self.keeper.lost(task.remaining()));
    }

    pub(crate) fn len(&self) -> usize {
        self.kept.0.len().saturating_add(self.plain.len())
    }

    pub(crate) fn bytes(&self) -> usize {
        self.kept.0.iter().map(Task::bytes).fold(self.plain.bytes(), usize::saturating_add)
    }

    /// Put a question to the host that is no task.
    pub(crate) fn put(&mut self, request: JsonValue, question: Question) {
        let (mark, need) = (question.mark, question.need);
        let asker = Asker { origin: question.origin.clone() };
        let work = self.keeper.ask(question);
        self.plain.0.push(Open { request, mark, need, asker, work });
    }

    /// Keep this request, put the question to the host, and answer with the handle. `None` for an
    /// id that was given before.
    pub(crate) fn begin(&mut self, request: &JsonValue, question: Question) -> Option<Outgoing> {
        let (id, now) = (self.keeper.task_id(), self.keeper.now());
        if self.kept.0.iter().any(|task| task.id == id) {
            return None;
        }
        let asked_for = request.at("/params/task/ttl").and_then(|ttl| ttl.as_number()?.to_u64());
        let longest = self.keeper.longest_ms();
        let task = Task {
            id: id.clone(),
            mark: question.mark,
            need: question.need,
            asker: Some(Asker { origin: question.origin.clone() }),
            size: request.text().len(),
            created: now.clone(),
            changed: now,
            ttl: match (asked_for, longest) {
                (Some(ttl), Some(longest)) => Some(ttl.min(longest)),
                (ttl, longest) => ttl.or(longest),
            },
            cancelled: false,
            by_server: false,
            outcome: None,
            sent: false,
            fetched: false,
            waiting: Vec::new(),
        };
        let handle = crate::json::entries(&task.fields());
        let passes = task.ttl.map(|ttl| self.keeper.passes(ttl));
        let answer = Some(self.keeper.ask(question));
        self.running.push(Running { task: id, answer, passes, overdue: Overdue::No });
        self.kept.0.push(task);
        Some(reply(request, Ok(vec![("task".to_owned(), handle)])))
    }

    /// As [`Kept::answer`].
    pub(crate) fn answer(
        &mut self,
        request: &JsonValue,
        free: usize,
        holds: bool,
    ) -> Option<Result<Vec<Outgoing>, NoRoom>> {
        let replies = self.kept.answer(request, Some(self.keeper.now()), free, holds)?;
        // Nobody has to answer a question whose task was cancelled.
        for running in &mut self.running {
            if !self.kept.is_open(&running.task) {
                running.answer = None;
            }
        }
        Some(replies)
    }

    /// Take in every answer that is there, and then forget the tasks whose time has passed. An
    /// answer that is there in time still leaves. `deciding`: the host decides about something that
    /// the server refused, and that may be an outcome. Whether a task was forgotten.
    fn advance(&mut self, cx: &mut Context<'_>, deciding: bool) -> bool {
        let (kept, due, keeper) = (&mut self.kept, &mut self.due, &self.keeper);
        for running in &mut self.running {
            let answer = running.answer.as_mut().map(|work| work.as_mut().poll(cx));
            if let Some(Poll::Ready(answer)) = answer {
                running.answer = None;
                due.extend(kept.settle(&running.task, answer, keeper.now()));
            }
        }
        let before = self.running.len();
        self.running.retain_mut(|running| {
            let Some(place) = kept.0.iter().position(|task| task.id == running.task) else {
                return false;
            };
            let task = &kept.0[place];
            if due.iter().any(|reply| reply.mark == Some(task.mark)) {
                return true;
            }
            let is_unsettled = task.sent && !task.fetched;
            if !running.has_passed(cx) {
                return true;
            }
            if is_unsettled && running.waits_on(&**keeper, deciding, cx) {
                return true;
            }
            let task = kept.0.remove(place);
            let gone = |id: &String| reply_under(Some(id), Err(UNUSABLE));
            due.extend(task.waiting.iter().map(gone));
            if task.would_be_lost() {
                keeper.lost(task.remaining());
            }
            false
        });
        self.running.len() < before
    }

    /// The outcome of the question with this mark leaves now. Whether none did before.
    pub(crate) fn leaves(&mut self, mark: u64) -> bool {
        let task = self.kept.0.iter_mut().find(|task| task.mark == mark);
        task.is_some_and(|task| !std::mem::replace(&mut task.sent, true))
    }

    /// It did not leave after all.
    pub(crate) fn never_left(&mut self, mark: u64) {
        if let Some(task) = self.kept.0.iter_mut().find(|task| task.mark == mark) {
            task.sent = false;
        }
    }

    /// The server took it.
    pub(crate) fn taken(&mut self, mark: u64) {
        let Some(task) = self.kept.0.iter_mut().find(|task| task.mark == mark) else {
            return;
        };
        task.fetched = true;
        for running in self.running.iter_mut().filter(|running| running.task == task.id) {
            if running.overdue != Overdue::No {
                running.end_now();
            }
        }
    }

    /// The host decided. What was refused leaves again if it gave new authorization, and never if
    /// not.
    pub(crate) fn decided(&mut self, given: bool) {
        for running in &mut self.running {
            // A last wait that runs is not cut short. The refusal may be of something else.
            if running.passes.is_some() || running.overdue == Overdue::No {
                continue;
            }
            if given && running.overdue == Overdue::Held {
                running.wait_once_more(&*self.keeper);
            } else {
                running.end_now();
            }
        }
    }

    /// Somebody answered, or a time has passed. The replies that are due now. `deciding` is as in
    /// [`Self::advance`].
    pub(crate) fn poll(&mut self, cx: &mut Context<'_>, deciding: bool) -> Poll<Vec<Outgoing>> {
        if self.advance(cx, deciding) || !self.due.is_empty() {
            return Poll::Ready(std::mem::take(&mut self.due));
        }
        self.plain.poll(cx).map(|reply| vec![reply])
    }

    /// Nobody waits for this answer any more.
    pub(crate) fn withdraw(&mut self, is_meant: impl Fn(JsonRef<'_>) -> bool, tell: impl Fn(u64)) {
        self.plain.withdraw(&is_meant, tell);
        for task in &mut self.kept.0 {
            task.waiting.retain(|id| {
                !JsonValue::parse(id.clone()).is_ok_and(|request| is_meant(request.view()))
            });
        }
    }

    /// The questions that are no tasks. Nobody answers them any more.
    pub(crate) fn take_plain(&mut self) -> Vec<JsonValue> {
        self.plain.take()
    }

    /// The client takes the work back, and nobody answers any more.
    pub(crate) fn cancel(&mut self) -> Vec<Outgoing> {
        self.running.clear();
        self.plain.take();
        let now = self.keeper.now();
        let open = self.kept.0.iter_mut().filter(|task| task.outcome.is_none());
        open.flat_map(|task| task.cancel(Some(now.clone()))).collect()
    }

    /// The client leaves this session open at the server. What it still has to say, so that nothing
    /// there waits for ever.
    pub(crate) fn settle(&mut self, offers: &Offers) -> Vec<Outgoing> {
        // An answer that is there still leaves.
        self.advance(&mut Context::from_waker(Waker::noop()), false);
        let mut replies = std::mem::take(&mut self.due);
        replies.extend(self.plain.settle(offers));
        replies.extend(self.kept.0.iter_mut().flat_map(Task::release));
        replies.extend(self.cancel());
        replies
    }

    /// The tasks alone, for a client that only waits for a handle. The server may still ask for
    /// what was answered, and nobody hears then whether it took that.
    pub(crate) fn into_kept(mut self) -> Kept {
        self.kept.0.iter_mut().for_each(|task| task.sent |= task.outcome.is_some());
        self.tell_lost();
        std::mem::take(&mut self.kept)
    }

    /// What the session still has to stay open for.
    pub(crate) fn remaining(&self) -> Vec<Remaining> {
        self.kept.0.iter().filter(|task| !task.cancelled).map(Task::remaining).collect()
    }

    /// Whether no task is kept and nothing is due any more. A plain question keeps no session open.
    pub(crate) fn is_over(&self) -> bool {
        self.due.is_empty() && self.kept.0.iter().all(|task| task.cancelled)
    }

    /// Whether the server waits for an answer that this client can still send.
    pub(crate) fn is_awaited(&self) -> bool {
        let is_awaited = |task: &Task| !task.waiting.is_empty();
        !self.due.is_empty() || self.plain.len() > 0 || self.kept.0.iter().any(is_awaited)
    }
}

/// How far a kept question is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Nobody answered yet.
    Open,
    /// It was answered or refused, and that never left this client. The server did not ask for it.
    Answered,
    /// The outcome left, and nobody knows whether it arrived or still will. **Because of this
    /// nobody may be asked or charged again.**
    Sent,
    /// The server took it. Until the time has passed it may ask again. Over stdio it was written,
    /// and nothing better can be known.
    Fetched,
}

/// A question that a session keeps as a task, or that was lost with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remaining {
    /// The id that [`Keeper::task_id`] gave.
    pub task: String,
    /// The [`Question::mark`] that the host was asked with.
    pub mark: u64,
    pub need: Need,
    pub state: State,
    /// What [`Keeper::now`] said when it began.
    pub created: String,
    /// The promised time in milliseconds from then on. `None` is without end.
    pub ttl: Option<u64>,
}

/// What a session needs after its invocation, beside its link.
pub(crate) struct Rest {
    pub(crate) keeping: Keeping,
    pub(crate) server: Server,
    /// What the session declared.
    pub(crate) offers: Offers,
    pub(crate) common: Arc<Common>,
    /// How often the host was asked for authorization.
    pub(crate) asked: usize,
    /// What the host has not decided yet, about something that the link keeps.
    pub(crate) renewing: Option<Work<'static, Option<Fields>>>,
    /// Whether the link has nothing more to report until something is sent.
    pub(crate) deaf: bool,
    /// Whether work was handed out that goes on in the session.
    pub(crate) leaves: bool,
}
impl Rest {
    /// Hand the open session to the host.
    pub(crate) fn hand_over(self, link: Box<dyn Link>) {
        let (keeper, server) = (self.keeping.keeper(), self.server.clone());
        keeper.stay(Staying { server, rest: Some(self), link });
    }
}

/// An open session whose invocation is over, and in which the server may still fetch what it asked
/// for as a task. It is an ordinary session of 2025-11-25 for the server and the user of that
/// invocation. Dropping it closes the session, and [`Keeper::lost`] hears what is lost with it. A
/// server may then abort what still runs in the session, also a tool that has just taken an answer.
/// Where a task was handed out, the link leaves the session open at the server
/// ([`Parting::Leave`]), unless a `tasks/result` found no room ([`NoRoom`]).
///
/// [`Parting::Leave`]: crate::link::Parting::Leave
pub struct Staying {
    server: Server,
    /// `None` once it runs, and then [`Session`] sees to the end.
    rest: Option<Rest>,
    link: Box<dyn Link>,
}
/// The host never let it run. When the session stays at the server, nothing may be left open there.
impl Drop for Staying {
    fn drop(&mut self) {
        let Some(Rest { keeping, offers, leaves: true, .. }) = &mut self.rest else {
            return;
        };
        let replies = keeping.settle(offers);
        for mark in replies.iter().filter_map(|reply| reply.mark) {
            keeping.leaves(mark);
        }
        if !replies.is_empty() {
            let leave = Some(Box::new(Parting::Leave));
            self.link.on_drop(Some(Parting::AnswerFirst(replies, leave)));
        }
    }
}
impl Staying {
    pub fn server(&self) -> &Server {
        &self.server
    }

    /// The tasks whose time has not passed, by the clock of the host, and those whose outcome is
    /// still on its way. When the server fetched all of them, a host that wants to can close the
    /// session early.
    pub fn remaining(&mut self) -> Vec<Remaining> {
        let Some(Rest { keeping, renewing, .. }) = &mut self.rest else {
            return Vec::new();
        };
        keeping.advance(&mut Context::from_waker(Waker::noop()), renewing.is_some());
        keeping.remaining()
    }

    /// Go on until the time of every task has passed, or the connection ends, or nothing can arrive
    /// any more and the server waits for no answer. Then close the session. The keeper that this
    /// came from decides about authorization, answers what the server asks, and hears what is lost.
    ///
    /// **This has no end of its own.** A server that asks for a new task before the last one has
    /// run out keeps it going. The host hears of each by [`Keeper::ask`]. It sets a limit for the
    /// whole stay by dropping this work, which closes the session.
    pub async fn run(mut self) {
        if let Some(rest) = self.rest.take() {
            Session::stay(&mut *self.link, rest).await;
        }
    }
}
