//! The seam between MCP and a transport. The host supplies the [`Connector`], and with it the
//! decision to start a program or reach an address.
use crate::{
    Revision,
    agree::wants_authorization,
    ask::{self, Answerer, Completed, Need, Offers, Question, Room, Served},
    common::Common,
    data::Server,
    json,
    kept::{Keeping, Kept, NoRoom, Open, Questions, Rest},
    request::PROGRESS,
    wire::{self, ClientInfo, Extensions, Introduction},
};
use exact_json_value::{JsonKind, JsonObject, JsonRef, JsonValue};

use std::{
    collections::BTreeSet,
    future::{Future, poll_fn},
    pin::{Pin, pin},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task::Poll,
};

/// Every 2025-11-25 HTTP message after `initialize` names the agreed version.
pub fn legacy_fields() -> Vec<(String, String)> {
    vec![("MCP-Protocol-Version".into(), Revision::Legacy2025.as_str().into())]
}

/// How long the client waits for the answer to `tasks/cancel` when the host names no limit, in
/// milliseconds. The invocation has failed already and waits for nothing else. A limit of this
/// implementation.
pub const CANCEL_WAIT_MS: u64 = 60_000;

/// Boxed work of a transport. It need not be `Send`, because some hosts have one thread and objects
/// that cannot leave it.
pub type Work<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// What `work` gives, or `None` once `limit` completes first.
pub async fn within<T>(work: impl Future<Output = T>, limit: &mut Work<'_, ()>) -> Option<T> {
    let mut work = pin!(work);
    poll_fn(|cx| match work.as_mut().poll(cx) {
        Poll::Ready(done) => Poll::Ready(Some(done)),
        Poll::Pending => limit.as_mut().poll(cx).map(|()| None),
    })
    .await
}

/// The time that a host named, or none that ever passes.
pub fn or_never(limit: Option<Work<'_, ()>>) -> Work<'_, ()> {
    limit.unwrap_or_else(|| Box::pin(std::future::pending()))
}

/// The host refused, or the server could not be started or reached. No request was sent. What is
/// known without trying is said earlier: see [`Connector::can_ask`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Declined;

/// Whose limit it is that a server cannot be asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Obstacle {
    /// This client lacks the transport, or cannot ask for the address as it is written. Another
    /// client could. The reason is `implementation`.
    Client,
    /// The host does not permit this server. The reason is `host`.
    Host,
}

/// One challenge of a `WWW-Authenticate` field. Reading the field is the transport's work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Challenge {
    pub scheme: String,
    /// Names in lower case. Values as the server meant them, without quotation marks.
    pub parameters: Vec<(String, String)>,
}
impl Challenge {
    /// A parameter of a Bearer challenge.
    pub fn bearer(&self, name: &str) -> Option<&str> {
        let found = self.parameters.iter().find(|(parameter, _)| parameter == name);
        found.filter(|_| self.scheme.eq_ignore_ascii_case("bearer")).map(|(_, value)| &**value)
    }
}

/// Why a message has no answer. Only [`Failure::NotSent`] says that nothing can have happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// It is certain that no byte of the message left this host. In any doubt it is `Lost`.
    NotSent,
    /// The connection, stream or program ended, an answer was too large or could not be read, or
    /// the host's time limit after a resumption passed. After a redirect was followed also a
    /// connection that could not be made.
    Lost,
    /// An HTTP status without a JSON-RPC message in the body.
    Status(u16),
    /// 401, or 403 with a challenge, whatever the body holds, in answer to the request itself. The
    /// same status for a request that resumes its stream is [`Received::Paused`], because the
    /// request was accepted before and may have run. `Lost` when the body holds a result. Also
    /// `Lost`: the same status from another origin than the source's, or after a redirect had the
    /// link withhold the credentials, because new ones would not be sent there.
    Unauthorized { status: u16, challenges: Vec<Challenge> },
    /// The answer named another address, and the link did not go there. `location` as received,
    /// when there was exactly one.
    Redirected { status: u16, location: Option<String> },
}

/// Who asked the question that a message answers, or gave the state that it returns.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Asker {
    /// `None` is the source's own server. Otherwise the origin that a redirect led to.
    pub origin: Option<String>,
}

/// One message to send.
#[derive(Clone, Debug)]
pub struct Outgoing {
    /// One line of JSON without a line ending.
    pub message: String,
    /// The HTTP fields that repeat parts of the message, encoded. A stdio link ignores them. An
    /// HTTP link adds what belongs to the connection: the session, a resumption, credentials. It
    /// may write `Accept` and `Content-Type` itself.
    pub fields: Vec<(String, String)>,
    /// **Somebody's answer to a question, or a state of the server, is in the message.** A refusal
    /// that this client writes itself holds nobody's answer. The message goes to the source's
    /// address first. From there a redirect is followed within that origin and to the origin named
    /// here. For any other origin the host's policy on addresses decides, and it is told that this
    /// is an answer and who asked. Without a yes the link does not go there, and says
    /// [`Failure::Redirected`].
    pub answers: Option<Asker>,
    /// Set for a reply that brings the outcome of a question kept as a task. The link reports
    /// [`Received::Taken`] with this mark once the server took the reply. Several replies can have
    /// the same one.
    pub mark: Option<u64>,
    /// The request that this message gives up. No answer to it is awaited any more. If it still
    /// waits in the link, it does not leave, and then this message has nothing to say either. A
    /// link reads this and never the text.
    pub gives_up: Option<u64>,
    /// Whether this request takes the work back. The client sets it on every `tasks/cancel` that it
    /// sends by itself. A caller can name the same method, and then it is not set.
    ///
    /// **No answer that the link was given before, and that has not begun to go out, goes before
    /// it**. Such answers are held back. They go when the link is dropped with [`Parting::Leave`],
    /// and otherwise never. What the link itself answers to a `ping` is none of them. The request
    /// still goes when the link is dropped, with the one exception that [`Link::on_drop`] names,
    /// and is not refused for want of room. What [`Awaited::hear`] returns comes after the drop,
    /// and then the answers go first that [`Link::on_drop`] lets go.
    pub withdraws: bool,
}
impl Outgoing {
    /// A message that answers nobody and gives nothing up.
    pub fn new(message: String, fields: Vec<(String, String)>) -> Self {
        Self { message, fields, answers: None, mark: None, gives_up: None, withdraws: false }
    }

    /// The message that gives this request up, for every link that says so with one.
    pub fn giving_up(id: u64) -> Self {
        Self { gives_up: Some(id), ..Self::new(wire::cancelled(id), legacy_fields()) }
    }

    /// The client's own `tasks/cancel`, with an id that was reserved for it.
    fn cancelling_task(id: u64, task: &str) -> Self {
        let message = wire::request(id, "tasks/cancel", &wire::task_params(task));
        Self { withdraws: true, ..Self::new(message, legacy_fields()) }
    }
}

/// What a link has to report.
#[derive(Clone, Debug)]
pub enum Received {
    /// A complete JSON-RPC message, also one that came with an HTTP error status.
    Message {
        message: JsonValue,
        /// The request on whose stream it came, when the transport can tell.
        on: Option<u64>,
        /// The HTTP status it came with.
        status: Option<u16>,
    },
    /// There will be no answer to this request, or to any when `on` is `None`. The link can still
    /// be used after the first, which a refused trial needs. That the stream of a request closes
    /// after its answer is no failure and is not reported.
    Failed { on: Option<u64>, failure: Failure },
    /// The server ended this request on purpose and without an answer, by this
    /// `notifications/cancelled`. Only a listen of 2026-07-28 can end so. A link that does not look
    /// into messages reports the notification as a [`Received::Message`], which means the same. A
    /// stream that closes with neither is [`Received::Failed`].
    Finished { on: u64, message: JsonValue },
    /// **This link fell behind and lost messages, and the session stands.** For one that shares a
    /// session and was read too slowly. It says so once everything that it still has was read. The
    /// invocation ends then as with [`Self::ENDED`], and nothing more is read. The server still has
    /// what this invocation asked for, so the link still does what [`Link::on_drop`] says:
    /// [`Parting::Cancel`], [`Parting::Send`] or [`Parting::CancelAndSend`].
    Behind,
    /// **Nothing can arrive now, and the connection stands.** No request is open, nothing is
    /// paused, no reply is on its way, with a mark or without, and the server has no stream for
    /// messages of its own: it answered the GET with 405, or that stream is over for good.
    /// Afterwards the client calls [`Link::receive`] only when it has sent something or called
    /// [`Link::renew`]. A link that never knows this, such as one over stdio, never says it.
    Idle,
    /// The server wants new authorization for something that is no request of the client: the
    /// resumption of a stream, the GET for other messages, a notification, or the answer to a
    /// question of the server. The link keeps it until [`Link::renew`] says what the host decided.
    /// Several may wait at once.
    Paused {
        status: u16,
        challenges: Vec<Challenge>,
        /// How often the server refused this very message, beginning with 1. Only the link knows
        /// which one it is. It counts anew once the server accepted that message **and it brought
        /// something**: an event with a message on that stream. A stream that was accepted and
        /// closed empty changes no count, and neither does anything on another stream.
        attempt: usize,
    },
    /// The server took a reply with this [`Outgoing::mark`]. Over stdio the line was written, and
    /// nothing that the server said because of it is reported earlier. A program that ends then may
    /// not have read it. Over HTTP the server answered the POST with 202. **That is the only report
    /// of such a reply,** beside [`Received::Paused`] for a 401 or a 403 with a challenge. After
    /// [`Link::renew`] the link sends it again with its mark. Any other status, and a loss, is not
    /// reported, and silence means that nobody knows. A 404 is [`Received::ENDED`]. This changes
    /// neither [`Link::other_origin`] nor [`Link::redirected`].
    Taken(u64),
}
impl Received {
    /// A message from a transport with one channel, such as stdio.
    pub fn message(message: JsonValue) -> Self {
        Self::Message { message, on: None, status: None }
    }
    /// The connection or the session is gone, and nothing can be sent any more. Over HTTP that is
    /// also a 404 for any message that named the session, a reply among them. A request that got it
    /// has its own [`Failure::Status`] first. A link that only fell behind says [`Self::Behind`].
    pub const ENDED: Self = Self::Failed { on: None, failure: Failure::Lost };
}

/// What the server's refusal is about, and so what new authorization would lead to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The call was not sent yet. The message that was refused has no effect of its own.
    Before,
    /// The call itself. **With new authorization it is sent again.** The server says that it
    /// refused it. Upstream does not promise that nothing had happened, least of all for a 403.
    ///
    /// Also a `tools/list` after the server rejected the call for its header fields.
    /// [`Demand::method`] tells the two apart. With new authorization the listing is sent again,
    /// and after it the call, if the tool asks for other fields now.
    Call,
    /// A later round of the call under 2026-07-28, with a state or with answers. The server took
    /// the rounds before, and the tool may do its real work in this one. **With new authorization
    /// this round is sent again**, which is the same tool once more.
    Round,
    /// The server took the call before, and it may have run. Only what was refused now is sent
    /// again, and never the call.
    Taken,
}
impl Stage {
    /// Whether a yes of the host sends the call again. It is then asked about that and nothing
    /// else.
    pub fn repeats_call(self) -> bool {
        matches!(self, Self::Call | Self::Round)
    }
}

/// A message that the server refused for want of authorization. All but `method`, `subject`,
/// `stage` and `attempt` is the server's word, unverified.
#[derive(Clone, Debug)]
pub struct Demand {
    /// **401 or 403, and with [`Stage::Call`] and [`Stage::Round`] a host agrees to a different
    /// risk with each.** 401: the token was refused, which upstream has a server check before
    /// anything else (`basic/authorization`). That the call did not run is a strong inference. 403:
    /// a scope was missing, and a server may find that out in the midst of the work. The inference
    /// is weaker, and the call may run a second time. Neither is a promise of upstream.
    pub status: u16,
    pub challenges: Vec<Challenge>,
    /// The method of the latest message. For [`Received::Paused`] it is the one that the invocation
    /// is about. `None`: the refusal belongs to no invocation. That is so when the stream of a
    /// shared session itself is refused, and in [`crate::kept::Staying`].
    pub method: Option<String>,
    /// The tool, the prompt or the address that the caller names.
    pub subject: Option<String>,
    pub stage: Stage,
    /// How often this message was refused since it last brought something, beginning with 1.
    pub attempt: usize,
    /// How often this invocation has asked, beginning with 1, whatever it was about. **A server can
    /// go on for ever,** and this client names no limit for that. The host says no, or sets one
    /// with [`Connector::most_asked`]. In [`Connector::asked_enough`] this question was not put any
    /// more, and does not count.
    pub asked: usize,
}

/// HTTP fields with their values. They are secrets, so nothing prints them.
pub type Fields = Vec<(String, String)>;

/// How often the host is asked for the same message. Upstream allows "a few" repetitions
/// (`basic/authorization`). A limit of this implementation.
pub const MOST_ATTEMPTS: usize = 3;
/// What ended the asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AskLimit {
    /// The same message was refused more than [`MOST_ATTEMPTS`] times.
    Message,
    /// The host's own limit for the invocation, [`Connector::most_asked`].
    Invocation,
}
/// What [`asks_again`] says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asks {
    /// Ask the host. This question counts.
    Now,
    /// The decision that is open serves this refusal too. Nothing is counted.
    Served,
    /// Do not ask. The host is told of the limit, with [`Connector::asked_enough`].
    Enough(AskLimit),
}
/// Whether the host is asked for authorization after this refusal, for the client and for whoever
/// keeps a shared session. `attempt`: how often this message was refused since it last brought
/// something, beginning with 1. `asked`: how many questions were put before, and `most` is the
/// host's limit for them. `is_served`: a decision is open that serves this message as well.
pub fn asks_again(attempt: usize, asked: usize, most: Option<usize>, is_served: bool) -> Asks {
    if attempt > MOST_ATTEMPTS {
        return Asks::Enough(AskLimit::Message);
    }
    if is_served {
        return Asks::Served;
    }
    match most {
        Some(most) if asked >= most => Asks::Enough(AskLimit::Invocation),
        _ => Asks::Now,
    }
}

/// What to do when a link is dropped while something is still open.
#[derive(Clone, Debug)]
pub enum Parting {
    /// Cancel the open request with this id, in the way of its revision and of the transport: under
    /// 2026-07-28 an HTTP link closes the response stream. In every other case the link sends
    /// [`Outgoing::giving_up`].
    Cancel(u64),
    /// Send this request, whose answer nobody awaits. For what is withdrawn by a request of its
    /// own: `resources/unsubscribe`, or `tasks/cancel` for a task whose handle arrived.
    Send(Outgoing),
    /// Cancel the open request with this id as [`Self::Cancel`] does, and then send this request,
    /// whose answer nobody awaits. For a subscription in a shared session that was not answered
    /// yet: the server may keep it although its request was cancelled.
    CancelAndSend(u64, Outgoing),
    /// A call that is to become a task was cancelled before its answer, which may still bring the
    /// handle. The link goes on reading, gives every message to [`Awaited::hear`] and sends the
    /// replies, until that says it is over, the connection ends or the host's own time limit
    /// passes. The caller was told already and does not wait for this.
    AfterAnswer(Awaited),
    /// Send these replies first, in this order, and then do the rest. That is
    /// [`Self::AfterAnswer`], where the server may hold the handle back until its questions are
    /// answered, or [`Self::Leave`], where work in the session would otherwise wait for ever. A
    /// reply can hold what a person said, so [`Outgoing::answers`] counts here too. With nothing
    /// after it, a session ends that had stayed for its tasks: the answers that wait still go, then
    /// these, and then the link closes the session as with `None`.
    AnswerFirst(Vec<Outgoing>, Option<Box<Parting>>),
    /// **Leave the session open at the server**. Somebody has the id of a task that goes on there.
    /// Over HTTP the link closes the connection with every stream, sends no DELETE, and tells its
    /// own host that this session stays, for which server, and by which id. What still goes before
    /// that is said at [`Link::on_drop`]. The host can end the session later. Without a session id,
    /// over stdio and for a link from [`Connector::join`] there is nothing to do. With anything
    /// else here an HTTP link ends its session.
    Leave,
}

/// The answer that a cancelled call still waits for.
#[derive(Clone, Debug)]
pub struct Awaited {
    /// The id of the call.
    call: u64,
    /// The id reserved for `tasks/cancel`.
    cancel: u64,
    /// What was declared. Nobody is asked for a caller who has left, and a question for a declared
    /// need counts as refused.
    offers: Offers,
    /// The questions that were asked as tasks. All have ended, and the server may still ask.
    kept: Kept,
}

/// What to do after a message that [`Awaited::hear`] was given.
#[derive(Clone, Debug)]
pub struct Heard {
    pub reply: Option<Outgoing>,
    /// Nothing more is awaited.
    pub over: bool,
}

impl Awaited {
    /// The id of the call.
    pub fn call(&self) -> u64 {
        self.call
    }
    pub fn hear(&mut self, message: &JsonValue) -> Heard {
        if self.offers.tasks.any()
            && let Some(replies) = self.kept.answer(message, None, 0, false)
        {
            // Every task here has ended, so no question waits and none needs room.
            let reply = replies.ok().and_then(|replies| replies.into_iter().next());
            return Heard { reply, over: false };
        }
        if let Some(reply) = ask::decline(message, &self.offers) {
            return Heard { reply: Some(reply), over: false };
        }
        let id = message.get("id").and_then(|id| id.as_number()?.to_u64());
        if message.get("method").is_some() || id != Some(self.call) {
            return Heard { reply: None, over: false };
        }
        // An answer without a handle is the tool's own. The work is done then.
        let task = message.get("result").and_then(wire::task_id);
        let reply = task.map(|task| Outgoing::cancelling_task(self.cancel, &task));
        Heard { reply, over: true }
    }
}

/// What a client that declared nothing answers to a request of a 2025-11-25 server. `None` for any
/// other message.
pub fn reply_to(message: &JsonValue) -> Option<Outgoing> {
    ask::decline(message, &Offers::default())
}

/// New authorization that a link cannot use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotUsed {
    /// The names of the fields that are at fault, as the host gave them. Never a value.
    pub members: Vec<String>,
}

/// An open exchange with one server, or with one client ([`Opened`]).
pub trait Link {
    /// Hand one message over. `Ok` does not say that it arrived. What happens to a request, or to a
    /// reply with a mark, is reported later by [`Link::receive`]. **It must not wait for the
    /// server.** Meanwhile nobody reads, and neither a time limit nor a question of the server
    /// would be seen.
    fn send(&mut self, outgoing: Outgoing) -> Work<'_, Result<(), Failure>>;
    /// Hand a notification over, and wait for what the transport can learn of it: one that a
    /// caller names, or the one that opens a session. `Ok` says that the server took it. Over
    /// stdio it was written. Over HTTP the server answered the POST: `Ok` when
    /// [`crate::agree::is_accepted`] says so, and otherwise the [`Failure`] that a request with
    /// this status would have, another success included. Whether the session is open then is for
    /// [`crate::agree::opens_session`] to say. **The status line decides.** Do not wait for the
    /// body, nor for the end of a stream: with a successful status this completes at once. The
    /// default is for a transport that has written the message when [`Self::send`] completes.
    /// Nobody calls [`Self::receive`] meanwhile, and the work may be dropped before it completes. A
    /// refusal is only returned here, and never as [`Received::Paused`] too: the client sends the
    /// message again itself.
    fn deliver(&mut self, outgoing: Outgoing) -> Work<'_, Result<(), Failure>> {
        self.send(outgoing)
    }
    /// The next message or failure. Dropping this work before it completes loses no message. After
    /// the connection ended it is [`Received::ENDED`], and while nothing can arrive by itself
    /// [`Received::Idle`]. A reply to a request of the server that could not be delivered is
    /// reported by [`Link::send`] or not at all, because it is no failure of a request.
    ///
    /// Under 2025-11-25 a link leaves out a request of the server that came from an origin which
    /// did not open the session. Only the link can see that.
    fn receive(&mut self) -> Work<'_, Received>;
    /// What to do if the link is dropped, so that a cancelled call can say so. `None` withdraws it.
    ///
    /// **Once the link is dropped, nothing that it was given before begins to go out that begins or
    /// continues the work:**
    /// - No request and no notification, except one with [`Outgoing::withdraws`], and one with
    ///   [`Outgoing::gives_up`] for a request that had begun. For one that never began neither
    ///   goes.
    /// - Answers go with [`Parting::Leave`], those too that [`Outgoing::withdraws`] held back, and
    ///   with [`Parting::AfterAnswer`] for a call that had begun, each also inside
    ///   [`Parting::AnswerFirst`]. They also go with a [`Parting::AnswerFirst`] that nothing
    ///   follows, and what was held back does not. With anything else, and with `None`, none goes.
    /// - In a shared session `notifications/initialized` still goes. It opens the session for every
    ///   link and is no message of this invocation.
    ///
    /// **One exception:** with [`Parting::Leave`] in a session of its own, a link may close the two
    /// of the first point before they have ended, because the work is left to go on. With every
    /// other parting, and in a shared session, they go.
    ///
    /// Whatever else had begun stays as it is, and then the parting is carried out. The
    /// cancellation of [`Parting::Cancel`] and [`Parting::CancelAndSend`], and the wait of
    /// [`Parting::AfterAnswer`], are left out for a request that never began. What closes the work
    /// is not refused for want of room.
    fn on_drop(&mut self, parting: Option<Parting>);
    /// What the host decided after a refusal. `Some`: from the next message on, these fields
    /// replace those of the same name that the host gave, and whatever is paused is sent again.
    /// `None`: there is no new authorization, which concerns only what is paused now. A request
    /// whose stream is paused is then [`Failure::Lost`], a paused stream for other messages is over
    /// for good, and the rest is dropped.
    ///
    /// **`Err` says that these fields will not be used,** because the link writes one of them
    /// itself or cannot send its value. Then none of them is used, nothing has changed and nothing
    /// was sent. The client goes on with `None`. The link must see this before it returns. `None` is
    /// never an `Err`.
    ///
    /// Only a link that reports [`Failure::Unauthorized`] or [`Received::Paused`] needs it. The
    /// default uses nothing and says so.
    fn renew(&mut self, authorization: Option<Fields>) -> Result<(), NotUsed> {
        match authorization {
            Some(fields) => {
                Err(NotUsed { members: fields.into_iter().map(|(name, _)| name).collect() })
            }
            None => Ok(()),
        }
    }
    /// Whether the server gave this connection a session of its own, which ends when the link is
    /// dropped: over HTTP under 2025-11-25, when it sent an `MCP-Session-Id`. Asked only after an
    /// answer. For a link from [`Connector::join`] it says only that the server gave the session an
    /// id: a cursor from before is foreign there.
    fn ends_session(&self) -> bool {
        false
    }
    /// The origin from which the message came that [`Link::receive`] gave last, when a redirect led
    /// to another than the source's. Whoever answers a question is told of it.
    fn other_origin(&self) -> Option<String> {
        None
    }
    /// Whether a redirect was followed before that message or [`Received::Failed`] came, to
    /// whatever origin, or before the answer that [`Self::deliver`] waited for. Neither an error
    /// nor a refusal proves anything then.
    fn redirected(&self) -> bool {
        self.other_origin().is_some()
    }
    /// The next `resources/unsubscribe` for this address comes from this link: sent, or handed over
    /// by [`Self::on_drop`]. In a shared session it takes its place in the order now, before any
    /// request for the address that is sent later. An unused place ends with the link.
    ///
    /// The state of the session is locked meanwhile, so that nobody can begin to need the address
    /// between the decision and the place. Do not wait here, and do not use [`Common`]. Only a link
    /// from [`Connector::join`] needs it.
    fn take_place(&mut self, _address: &str) {}
}

/// The environment variables or HTTP fields of a connection, each a name with its value.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Supplied {
    /// These came from the caller's context and are nobody's to show, log or store. That is why
    /// there is no `Debug`.
    pub context: Vec<(String, String)>,
    /// These stand in host configuration, where everybody who can read it can read them.
    pub fixed: Vec<(String, String)>,
}

/// Host-supplied access to servers.
pub trait Connector {
    /// Whether this client has the transport for this server and can ask for its address as it is
    /// written, and whether the host permits it. Asked before anything is started and before the
    /// caller is asked for context, so that nobody gives a token in vain. A client that changes
    /// some valid addresses, as one on `fetch` does, or that cannot read some has to say so here.
    /// Otherwise the refusal would blame the host. When both hold, either may be named.
    ///
    /// **This asks no person and sends nothing.** It says what is decided already, has no effect,
    /// and may be called any number of times: preflight does, and so does each call. While a person
    /// has still to be asked, nothing stands in the way, and it says `Ok`. The question belongs to
    /// [`Self::connect`].
    ///
    /// `names` are the variables or fields whose values will come from the caller's context, which
    /// nobody has asked for yet, and `fixed` those with a value configured by the host. A fixed variable
    /// can decide which code a program runs, so a host that permitted a command has not permitted
    /// it with every variable.
    ///
    /// There is no default: whoever wraps a connector has to pass this on.
    ///
    /// # Errors
    /// What stands in the way.
    fn can_ask(
        &self,
        server: &Server,
        names: &[&str],
        fixed: &[(String, String)],
    ) -> Result<(), Obstacle>;
    /// Open the connection. **This is the place to ask a person whether the server may be used**.
    /// It is called once for each call or pull, so nobody is asked twice: after a no the call ends
    /// with the reason `host` and tries nothing else. What [`Self::can_ask`] looks up may have
    /// changed since, so a connector looks there again first. The caller may leave meanwhile, which
    /// drops the work.
    ///
    /// All of `supplied` goes to the server. Whoever is asked sees the fixed ones and the names of
    /// the others.
    fn connect<'a>(
        &'a self,
        server: &'a Server,
        supplied: Supplied,
    ) -> Work<'a, Result<Box<dyn Link>, Declined>>;
    /// Completes once a server that has not answered the trial counts as silent. Asked only when
    /// there is an older revision to fall back to, and [`Self::limit`] holds beside it. The host
    /// chooses the time, so there is no default. Upstream judges only stdio servers by silence
    /// (`basic/transports`). For any other server this never completes.
    fn silence<'a>(&'a self, server: &'a Server) -> Work<'a, ()>;
    /// Completes when the state of a task may be asked for again, and never earlier than
    /// `least_ms`, which the server asked for. `None` says that it named no time, and the host
    /// chooses. It may always wait longer, and it should not allow a pause of nothing. It may cut a
    /// time that no server can mean. The client also takes from it the [`CANCEL_WAIT_MS`], when
    /// [`Self::limit`] names nothing for `tasks/cancel`.
    fn wait<'a>(&'a self, server: &'a Server, least_ms: Option<u64>) -> Work<'a, ()>;
    /// Completes when a request or a notification with this method was open for too long. The time
    /// begins with the first poll. Upstream says that a sender should have such a limit for every
    /// request (`basic/lifecycle`), and names no times. `subscriptions/listen` waits for something
    /// that may never happen. `None`, the default, names no limit: a server that never answers is
    /// waited for until the caller cancels. The one exception is `tasks/cancel`, for whose answer
    /// the client then waits [`CANCEL_WAIT_MS`]. A limit that the host names holds, however long.
    fn limit<'a>(&'a self, _server: &'a Server, _method: &str) -> Option<Work<'a, ()>> {
        None
    }
    /// Who answers what this server asks of its client. `None`, the default, declares nothing. The
    /// time of [`Self::limit`] for a call goes on while a person thinks.
    fn answerer<'a>(&'a self, _server: &Server) -> Option<&'a dyn Answerer> {
        None
    }
    /// This client stops with a 2025-11-25 task whose outcome it does not have, and did not cancel
    /// it. **Work and cost may go on**, and nobody else knows the id. `status` is the last state
    /// that the server named, as received, and `message` the text that came with that very state.
    /// The default tells nobody. It must not wait or panic, because it is also called when the
    /// caller leaves.
    fn left_task(
        &self,
        _server: &Server,
        _task: &str,
        _status: Option<&str>,
        _message: Option<&str>,
    ) {
    }
    /// Who the client says it is, to every server. Asked once for each invocation. The people
    /// behind a server want to know the application, so a host should name it.
    fn client_info(&self) -> ClientInfo {
        ClientInfo::default()
    }
    /// The extensions of upstream by which this host obtains authorization from this server, such
    /// as `io.modelcontextprotocol/oauth-client-credentials`. The client declares them whatever is
    /// bound. The default names none. Asked once for each invocation.
    fn authorizes_by(&self, _server: &Server) -> Extensions {
        Extensions::default()
    }
    /// An error without an id came, and nobody can tell which message it is about. No invocation
    /// ended because of it, and one may go on waiting for an answer that never comes. So there is
    /// no default: a host has to bring this to somebody. `server` is `None` for an exchange that a
    /// client opened. In a shared session the link tells its host itself. It must not wait or
    /// panic.
    fn stray_error(&self, server: Option<&Server>, message: &JsonObject);
    /// The server refused a message. **The host alone decides**: it obtains authorization for the
    /// same server and the same user, with whatever consent that needs, or completes with `None`,
    /// the default. What it returns goes to [`Link::renew`] and nowhere else.
    ///
    /// It checks an address in a challenge before it fetches it, joins the scopes that it had to
    /// those of the challenge, remembers upgrades that failed, and serves invocations that ask at
    /// the same time with one new authorization. The message may have left before the latest one
    /// was obtained, which may then be good enough. **One yes serves every message that waits, but
    /// never the call:** for that there is always a demand of its own, after the open one was
    /// decided. Dropping the work means that the caller left, or that the call turned out to have
    /// begun. **The work may outlive the invocation:** when the session stays open for its tasks,
    /// it goes on there, and the host is not asked again.
    fn authorize(&self, _server: &Server, _demand: Demand) -> Work<'static, Option<Fields>> {
        Box::pin(std::future::ready(None))
    }
    /// What [`Self::authorize`] gave could not be used, because of these members, and nothing was
    /// sent with it. It counts as `None`. The default tells nobody. It must not wait or panic.
    fn authorization_not_used(&self, _server: &Server, _members: &[String]) {}
    /// How often [`Self::authorize`] may be asked in one invocation. `None`, the default: without a
    /// limit. A followed task or a listen can rightly need many tokens.
    ///
    /// **It counts the questions that were put for this invocation, and for the session that stays
    /// after it.** A refusal that an open decision serves is no question of its own. One that
    /// belongs to no invocation, as of the stream of a shared session, is not counted here: whoever
    /// keeps that session has a limit of its own, under another name.
    fn most_asked(&self, _server: &Server) -> Option<usize> {
        None
    }
    /// The server refused a message once more, and [`Self::authorize`] was not asked because of
    /// this limit. The default tells nobody. It must not wait or panic.
    fn asked_enough(&self, _server: &Server, _refused: &Demand, _limit: AskLimit) {}
    /// The exchange that a client opened with the host's own program, for requests to that client. `context` is opaque host data. What it says about the client is
    /// between the host and its connector, and a caller must not be able to choose somebody else's.
    /// `None`, the default: there is no such exchange, and the invocation is refused. Preflight
    /// asks too, and drops what it gets without sending anything.
    ///
    /// The host checks that the client is the one that this work is
    /// for, and that `notifications/elicitation/complete` goes to the client that got the
    /// elicitation.
    fn client(&self, _context: Option<&JsonObject>) -> Option<Opened> {
        None
    }
    /// As [`Self::limit`], for a request to a client. A person may have to think about it.
    fn client_limit<'a>(&'a self, _method: &str) -> Work<'a, ()> {
        Box::pin(std::future::pending())
    }
    /// The default server, if the host supplies one.
    fn server(&self) -> Option<Server> {
        None
    }
    /// Take part in a session that other invocations use too, when sharing is requested. This can be a 2025-11-25 session, or a started program that goes on under 2026-07-28. Which
    /// invocations belong together, and for how long, is the host's to say. It never joins those
    /// with different values in `supplied`, credentials or users. `None` means that this host
    /// shares no sessions, and the invocation is refused. Where a person has to be asked, it is
    /// done here, as in [`Self::connect`].
    fn join<'a>(
        &'a self,
        _server: &'a Server,
        _supplied: Supplied,
    ) -> Option<Work<'a, Result<Joined, Declined>>> {
        None
    }
}

/// One invocation's part in a shared session.
///
/// The links of one session divide what arrives. An answer goes to the link that sent the request.
/// **An error without a readable id goes to a link only when exactly one message of the whole
/// session is without an answer,** or when the stream or POST that it came on names the request. A
/// request that was given up and never answered counts. **Over stdio** so does a reply with
/// [`Outgoing::answers`], until the server has answered a request that left after it. **Over HTTP**
/// no reply counts, because each is a POST of its own. Otherwise it goes to no link, and whoever
/// divides the session tells the host. Nobody answers in order, so none may be guessed. A
/// notification goes to every link. A request of the server goes to none, and the host answers it
/// once: with [`reply_to`], or by itself as far as [`Joined::offers`] says. Dropping a link does
/// what [`Link::on_drop`] says and does not end the session.
///
/// Messages leave in the order in which the links were given them, that of a dropped link included.
/// Over HTTP that is not enough for `resources/subscribe` and `resources/unsubscribe`: each waits
/// until every earlier one for the same address was answered or lost. Otherwise the withdrawal of
/// one invocation ends the subscription of the next.
pub struct Joined {
    pub link: Box<dyn Link>,
    /// The same for every invocation in the session.
    pub common: Arc<Common>,
    /// What a 2025-11-25 session declares, because its keeper answers such requests of the server
    /// itself. The same for every invocation too. The default declares nothing.
    pub offers: Offers,
}

/// An exchange that a client opened. The host's program is the server in it.
pub struct Opened {
    /// What the client declared: in `initialize`, or in the `_meta` of the request being served.
    /// `None` when that could not be read. Then nothing counts as declared.
    pub client: Option<JsonValue>,
    /// What the host's program declared to the client. Only `notify` needs it.
    pub own: Option<JsonValue>,
    pub exchange: Exchange,
}
pub enum Exchange {
    /// A session of 2025-11-25, divided as [`Joined`] says. What the client asks for goes to
    /// whoever serves it, and never to this link.
    ///
    /// The link chooses the stream over HTTP: that of the client's request while the host serves
    /// one and this belongs to it, otherwise that of the client's GET. A message goes on one stream
    /// only. The ids of [`Common`] are numbers. A host with requests of its own in the session
    /// gives them strings.
    Session(Joined),
    /// The `tools/call`, `resources/read` or `prompts/get` of 2026-07-28 that the host is serving.
    Serving(Box<dyn Serving>),
}
/// The host's side of an `input_required` result.
pub trait Serving {
    /// Ask by an entry of `inputRequests`, under a key that the host gives. The host collects the
    /// entries of several invocations into one result. There are two ways, and the host chooses one
    /// for each tool, with the author of the tool:
    ///
    /// - **It waits.** The work completes once the client repeats its request, which is another
    ///   request and perhaps on another connection. `requestState` has to lead back to this work,
    ///   so the repetition has to reach this process.
    /// - **It runs the tool again.** When the request that is being served brought the answer, the
    ///   work completes with it at once. Otherwise the host notes the question and completes with
    ///   [`Asked::Pending`], at once or when everything that runs beside this has asked. The
    ///   question stays noted when the invocation has ended. The program ends the request, the host
    ///   answers it with `input_required`, and the repetition runs the tool from its beginning.
    ///
    /// **An answer is only for the same method and `params`.** A key alone does not show that. The
    /// client can change `requestState`, and the host has to notice. Dropping the work before it
    /// completes means that nobody waits for the answer any more.
    fn ask(&mut self, method: &str, params: &JsonValue) -> Work<'_, Asked>;
}
/// What became of a question under 2026-07-28.
#[derive(Clone, Debug)]
pub enum Asked {
    /// The entry of `inputResponses`.
    Answered(JsonValue),
    /// The question goes out when the request that is being served ends, and only its repetition
    /// can bring the answer. The invocation ends with an answer pending.
    Pending,
    /// The host waits no longer. The client need not come back.
    Over,
}

/// One answer to one request.
#[derive(Clone, Debug)]
pub enum Answer {
    Result(JsonValue),
    /// The JSON-RPC error object. Only its code guides behavior, and for the trial also the HTTP
    /// status.
    Error {
        code: Option<i64>,
        error: JsonObject,
        status: Option<u16>,
    },
    /// No answer. One that cannot be read counts as [`Failure::Lost`].
    Failed(Failure),
}

/// Who answers for this client. The host is the only one today. Another would be put behind the
/// same trait, by a part of its own that knows which need goes to whom.
struct Answering<'a> {
    by: &'a dyn Answerer,
    offers: Offers,
    server: &'a Server,
    /// Whether other invocations use the session. Under 2025-11-25 a request of the server then
    /// belongs to none of them, and this client does not see it.
    shared: bool,
}

/// See [`Question::mark`]. One for the whole program, because a keeper may serve several
/// invocations.
static MARKS: AtomicU64 = AtomicU64::new(1);

/// A task that is followed, with the last state that the server named.
pub struct Followed {
    pub id: String,
    pub status: Option<String>,
    /// The text that came with that state.
    pub message: Option<String>,
}
impl Followed {
    pub fn is_cancelled(&self) -> bool {
        self.status.as_deref() == Some("cancelled")
    }
}

/// What ended a pause in [`Session::next_until`].
enum Happened {
    Received(Received),
    /// Replies that are due, because somebody answered or a time has passed.
    Due(Vec<Outgoing>),
    /// The folders changed.
    Changed,
    /// The host decided about new authorization.
    Decided(Option<Fields>),
    /// The caller of the function waits no longer.
    Over,
}

/// An open link with its request ids.
pub struct Session<'a> {
    link: &'a mut dyn Link,
    /// Whether the other side is a client, whose requests somebody else serves.
    to_client: bool,
    answering: Option<Answering<'a>>,
    /// Requests of a 2025-11-25 server that somebody was asked about, when no host keeps tasks.
    questions: Questions<'a>,
    /// All of them, when one does.
    keeping: Option<Keeping>,
    /// Whether the link has nothing more to report until something is sent.
    deaf: bool,
    /// Whether the connection or the session is gone. Nothing can be sent any more, so nobody is
    /// asked for anything that would only be sent.
    gone: bool,
    /// Whether that is because this link fell behind. Then nothing more is read, and the session
    /// stands.
    behind: bool,
    /// Whether the invocation is over, and the session stays for its tasks.
    stays: bool,
    /// Whether work was handed out that goes on in this session. Its end is then
    /// [`Parting::Leave`].
    leaves: bool,
    /// Whether the client takes the work back. Then no question is answered any more.
    takes_back: bool,
    /// Whether a question about a task found no room. The session ends then, and that question gets
    /// no answer.
    crowded: bool,
    /// Whether the invocation ended because of that.
    stopped: bool,
    /// What is said after all when the work could not be taken back and the session stays.
    unsaid: Vec<Outgoing>,
    /// What the client says of itself.
    introduction: Introduction,
    /// The server's own error to the latest message that opens the session.
    refusal: Option<(Option<i64>, JsonObject)>,
    /// What a shared session declares.
    keeper: Offers,
    /// The next change of folders, from the opening of the session on, when changes were declared.
    changed: Option<Work<'a, ()>>,
    completed: Completed,
    /// Who decides about new authorization, and for which server.
    authority: Option<(&'a dyn Connector, &'a Server)>,
    /// Who is told of an error that belongs to no request.
    host: Option<&'a dyn Connector>,
    subject: Option<String>,
    /// The method of the latest message.
    method: Option<String>,
    /// The host's decision, while it is awaited. One serves everything that was refused but the
    /// call.
    renewing: Option<Work<'static, Option<Fields>>>,
    /// Whether the link keeps something for that decision that is no request of the client.
    undecided: bool,
    /// What the host is asked about the call once it has decided about something else.
    waiting: Option<Demand>,
    /// How often the host was asked.
    asked: usize,
    /// How often in a row a question of this client was refused, whichever it was.
    refused: usize,
    /// Whose question the next request answers.
    answers: Option<Asker>,
    /// The progress tokens of every sending of the call, and whether one of them was reported.
    tokens: Vec<u64>,
    begun: bool,
    /// Whether the host gave new authorization since the followed task began.
    renewed: bool,
    /// Whether the latest tools/list was sent under the current authorization.
    same_listing_authorization: bool,
    common: Arc<Common>,
    /// The revision of the latest request.
    speaking: Option<Revision>,
    /// The id of the latest request.
    latest: u64,
    /// The requests that were given up and may still be answered.
    given_up: BTreeSet<u64>,
    /// Whether a reply with somebody's answer left after the latest request, and whether one left
    /// before it and the server answered no later request since. An error without an id may be
    /// about such a reply. Never over HTTP.
    replied: bool,
    replied_before: bool,
    /// Whether anything that may belong to the latest request came before its answer.
    heard: bool,
    /// Whether the latest request waits for its answer. A second one means nothing.
    open: bool,
    /// How many messages arrived without a pause.
    eager: u32,
    /// Whether the latest request is a listen, which alone the server may cancel.
    listens: bool,
    /// What a drop does whichever request is open, while a task is awaited or followed. The inner
    /// `None` is for a server that cannot cancel tasks: nothing is sent.
    held: Option<Option<Parting>>,
    followed: Option<Followed>,
    subscribed: Option<Subscription>,
    /// Test-only fault injection. Always false for normal sessions.
    #[doc(hidden)]
    pub refuse_task_result: bool,
}

/// The address that this invocation subscribes to.
struct Subscription {
    address: String,
    /// The request, while it is open.
    open: Option<u64>,
    /// Whether the session goes on without this invocation.
    shared: bool,
    /// Whether the request of this invocation may have made a subscription.
    stands: bool,
    /// Whether the session is gone, and every subscription with it.
    lost: bool,
    /// What withdraws it, until that is needed.
    withdrawal: Outgoing,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        let Some(subscription) = self.subscribed.take() else {
            return self.leave_call();
        };
        let address = &subscription.address;
        let place = || {
            if !subscription.lost {
                self.link.take_place(address);
            }
        };
        let withdraws = self.common.leave(address, subscription.stands, place);
        if subscription.lost {
            return;
        }
        self.link.on_drop(match (subscription.open, withdraws) {
            (Some(id), true) => Some(Parting::CancelAndSend(id, subscription.withdrawal)),
            (Some(id), false) => Some(Parting::Cancel(id)),
            (None, true) => Some(Parting::Send(subscription.withdrawal)),
            (None, false) => None,
        });
    }
}

/// How many messages are taken without a pause. A server that never stops sending must keep neither
/// a time limit nor the caller's cancellation from being seen.
const MOST_EAGER: u32 = 64;

/// An address as a key. The same address may be written in several ways in JSON.
fn key(address: &JsonValue) -> String {
    let text = address.view().as_str().map(|text| text.into_owned());
    text.unwrap_or_else(|| address.text().into_owned())
}

impl<'a> Session<'a> {
    pub fn new(link: &'a mut dyn Link, common: Arc<Common>) -> Self {
        Self {
            link,
            to_client: false,
            answering: None,
            questions: Questions::default(),
            keeping: None,
            deaf: false,
            gone: false,
            behind: false,
            crowded: false,
            stopped: false,
            stays: false,
            leaves: false,
            takes_back: false,
            unsaid: Vec::new(),
            introduction: Introduction::default(),
            refusal: None,
            keeper: Offers::default(),
            changed: None,
            completed: Completed::default(),
            authority: None,
            host: None,
            subject: None,
            method: None,
            renewing: None,
            undecided: false,
            waiting: None,
            asked: 0,
            refused: 0,
            answers: None,
            tokens: Vec::new(),
            begun: false,
            renewed: false,
            same_listing_authorization: false,
            common,
            speaking: None,
            latest: 0,
            given_up: BTreeSet::new(),
            replied: false,
            replied_before: false,
            heard: false,
            open: false,
            eager: 0,
            listens: false,
            held: None,
            followed: None,
            refuse_task_result: false,
            subscribed: None,
        }
    }

    /// The caller is gone, or the client ends a call that is open. **A question that is open is not
    /// answered,** because a tool could go on with the answer. The one exception is a task whose
    /// handle is still awaited, so that it can be cancelled.
    fn leave_call(&mut self) {
        let Some(mut held) = self.held.take() else {
            return self.leave_open();
        };
        let mut replies = Vec::new();
        match &mut held {
            None => {
                self.tell_left();
            }
            Some(Parting::AfterAnswer(awaited)) => {
                let offers = self.offers(Revision::Legacy2025);
                let mut questions = self.questions.take();
                questions.extend(self.keeping.iter_mut().flat_map(Keeping::take_plain));
                replies.extend(questions.iter().filter_map(|open| ask::decline(open, &offers)));
                if let Some(mut keeping) = self.keeping.take() {
                    replies.extend(keeping.cancel());
                    awaited.kept = keeping.into_kept();
                }
            }
            Some(_) => {}
        }
        self.link.on_drop(match replies.is_empty() {
            true => held,
            false => Some(Parting::AnswerFirst(replies, held.map(Box::new))),
        });
    }

    /// The session stays open at the server when work was handed out there. Then every question
    /// that is still open is answered first, because that work may wait for it.
    fn leave_open(&mut self) {
        if !self.leaves || self.gone {
            return;
        }
        let offers = self.offers(Revision::Legacy2025);
        let mut replies = std::mem::take(&mut self.unsaid);
        replies.extend(self.questions.settle(&offers));
        replies.extend(self.keeping.iter_mut().flat_map(|keeping| keeping.settle(&offers)));
        // The host may still hear of an outcome among them that nobody knows whether it arrived.
        for mark in replies.iter().filter_map(|reply| reply.mark) {
            self.keeping.iter_mut().for_each(|keeping| {
                keeping.leaves(mark);
            });
        }
        if !replies.is_empty() {
            let leave = Some(Box::new(Parting::Leave));
            self.link.on_drop(Some(Parting::AnswerFirst(replies, leave)));
        }
    }

    /// Tell the host of the task that this client leaves alone.
    fn tell_left(&mut self) -> Option<Followed> {
        let followed = self.followed.take()?;
        if let Some((connector, server)) = self.authority {
            let (status, message) = (followed.status.as_deref(), followed.message.as_deref());
            connector.left_task(server, &followed.id, status, message);
        }
        Some(followed)
    }

    /// The session of a client. It answers nothing, because what a client asks for is no matter of
    /// the invocation.
    pub fn to_client(link: &'a mut dyn Link, common: Arc<Common>, host: &'a dyn Connector) -> Self {
        let mut session = Self::new(link, common);
        session.to_client = true;
        session.host = Some(host);
        session
    }

    /// From now on this answers what the server asks. Before anything is sent. `offers` is what it
    /// said that it can answer.
    pub fn answered_by(
        &mut self,
        by: &'a dyn Answerer,
        offers: Offers,
        server: &'a Server,
        shared: bool,
    ) {
        let keeper = by.keeper(server).filter(|_| offers.tasks.any() && !shared);
        let offers = if keeper.is_some() { offers } else { offers.at_once() };
        self.keeping = keeper.map(Keeping::new);
        self.answering = Some(Answering { by, offers, server, shared });
    }

    /// The invocation ends for a reason of its own, although no request is open. Nobody answers
    /// anything any more, and no session stays.
    pub fn take_back(&mut self) {
        self.takes_back = true;
    }

    /// What is left for this session once the invocation is over. `None` when no task is left, or
    /// when the client took the work back.
    pub fn rest(&mut self) -> Option<Rest> {
        if self.open || self.held.is_some() || self.takes_back || self.crowded {
            return None;
        }
        let answering = self.answering.as_ref()?;
        let (server, offers) = (answering.server.clone(), answering.offers);
        // What is over stays here, with a question that may still have to be answered.
        self.keeping.as_ref().filter(|keeping| !keeping.is_over())?;
        let keeping = self.keeping.take()?;
        // Nobody needs a decision about a request that is over.
        let renewing = self.renewing.take().filter(|_| self.undecided);
        let (common, asked) = (self.common.clone(), self.asked);
        // One that is gone says so again.
        let (deaf, leaves) = (self.deaf && !self.gone, self.leaves);
        Some(Rest { keeping, server, offers, common, asked, renewing, deaf, leaves })
    }

    /// Go on with an open session whose invocation is over, until the time of its tasks has passed,
    /// the connection ends, or nothing can arrive and the server waits for no answer. The connector
    /// of the keeper stands for the host, and no other one.
    pub async fn stay(link: &'a mut dyn Link, rest: Rest) {
        let Rest { keeping, server, offers, common, asked, renewing, deaf, leaves } = rest;
        let keeper = keeping.keeper();
        let connector = keeper.connector();
        let mut session = Session::new(link, common);
        session.keeping = Some(keeping);
        session.stays = true;
        (session.deaf, session.leaves) = (deaf, leaves);
        session.link.on_drop(session.parting());
        // The link still waits for this decision.
        session.undecided = renewing.is_some();
        session.renewing = renewing;
        session.speaking = Some(Revision::Legacy2025);
        session.asked = asked;
        session.authorized_by(connector, &server, None);
        if let Some(by) = connector.answerer(&server) {
            session.answering = Some(Answering { by, offers, server: &server, shared: false });
            session.opened();
        }
        let mut never: Work<'_, ()> = Box::pin(std::future::pending());
        // No request has the id 0.
        while let Some(step) = session.next_until(0, &mut never).await {
            if let Step::Answer(Answer::Failed(_)) | Step::NoRoom = step {
                break;
            }
        }
    }

    /// What the shared session declares, whoever opens it. Before anything is sent.
    pub fn declared_by_keeper(&mut self, offers: Offers) {
        self.keeper = offers;
    }

    /// What the 2025-11-25 session declares.
    pub fn declares(&self) -> Offers {
        match &self.answering {
            Some(Answering { shared: false, offers, .. }) => *offers,
            _ => self.keeper,
        }
    }

    /// From now on this decides about new authorization. `subject` is what the caller names.
    pub fn authorized_by(
        &mut self,
        connector: &'a dyn Connector,
        server: &'a Server,
        subject: Option<String>,
    ) {
        self.authority = Some((connector, server));
        self.host = Some(connector);
        self.subject = subject;
        self.introduction = Introduction {
            client: connector.client_info(),
            authorizes_by: connector.authorizes_by(server),
        };
    }

    /// What the client says of itself.
    pub fn introduction(&self) -> &Introduction {
        &self.introduction
    }

    /// The server's own error to the opening of the session, or `None` when a new message opens it.
    /// It says more than the reason that the caller gets.
    pub fn opening_failed(&mut self, error: Option<(Option<i64>, JsonObject)>) {
        self.refusal = error;
    }

    /// The error that ended the opening, for the host.
    pub fn refusal(&mut self) -> Option<(Option<i64>, JsonObject)> {
        self.refusal.take()
    }

    /// Ask the host. While it decides about another message, that decision serves this one too,
    /// unless this one is the call, which has to wait for a question of its own. `false` when
    /// nobody is asked: the refusal is about something else, or this was tried often enough.
    pub fn demand(&mut self, failure: &Failure, stage: Stage, attempt: usize) -> bool {
        let Failure::Unauthorized { status, challenges } = failure else {
            return false;
        };
        let Some((connector, server)) = self.authority else {
            return false;
        };
        if self.gone || !wants_authorization(*status, challenges) {
            return false;
        }
        let is_served = self.renewing.is_some() && !stage.repeats_call();
        let limit = match asks_again(attempt, self.asked, connector.most_asked(server), is_served) {
            Asks::Served => return true,
            Asks::Now => None,
            Asks::Enough(limit) => Some(limit),
        };
        self.asked += usize::from(limit.is_none());
        let demand = Demand {
            status: *status,
            challenges: challenges.clone(),
            method: self.method.clone(),
            subject: self.subject.clone(),
            stage,
            attempt,
            asked: self.asked,
        };
        if let Some(limit) = limit {
            connector.asked_enough(server, &demand, limit);
            return false;
        }
        if self.renewing.is_none() {
            self.renewing = Some(connector.authorize(server, demand));
        } else {
            self.waiting = Some(demand);
        }
        true
    }

    /// How often in a row a question of this client was refused, with this answer. Only an answer
    /// begins the count anew, and a question that was lost does not.
    pub fn count(&mut self, answer: &Answer) -> usize {
        match answer {
            Answer::Failed(Failure::Unauthorized { .. }) => self.refused += 1,
            Answer::Failed(_) => {}
            Answer::Result(_) | Answer::Error { .. } => self.refused = 0,
        }
        self.refused
    }

    /// The server reports progress of this sending of the call under this token.
    pub fn expect_progress(&mut self, token: u64) {
        self.tokens.push(token);
    }

    /// Whether progress of any sending of the call came, however late. The tool had then begun.
    pub fn begun(&self) -> bool {
        self.begun
    }

    /// The server answered this round, and the next one is another request.
    pub fn next_round(&mut self) {
        self.tokens.clear();
        self.begun = false;
    }

    /// Whether this is such a report.
    fn is_progress(&self, message: &JsonObject) -> bool {
        let method = message.value().get("method").and_then(|method| method.as_str());
        let token = message.value().at("/params/progressToken");
        method.as_deref() == Some(PROGRESS)
            && token
                .and_then(|token| token.as_number()?.to_u64())
                .is_some_and(|token| self.tokens.contains(&token))
    }

    /// Who sent the message that was read last.
    pub fn asker(&self) -> Asker {
        Asker { origin: self.link.other_origin() }
    }

    /// The next request answers a question of this server, or returns its state.
    pub fn answers(&mut self, asker: Option<Asker>) {
        self.answers = asker;
    }

    /// Ask what had to wait for another decision. Whether there was anything.
    fn ask_waiting(&mut self) -> bool {
        let Some((demand, (connector, server))) = self.waiting.take().zip(self.authority) else {
            return false;
        };
        self.renewing = Some(connector.authorize(server, demand));
        true
    }

    /// The server refused something that is no request of the client. The link keeps it, and sends
    /// it again when the host gives new authorization.
    fn refused(&mut self, failure: &Failure, attempt: usize) {
        self.undecided = self.demand(failure, Stage::Taken, attempt) || self.renewing.is_some();
        if !self.undecided {
            self.renew(None);
        }
    }

    /// Hand the host's decision to the link. Whether there is new authorization, and it is used.
    fn renew(&mut self, decision: Option<Fields>) -> bool {
        (self.undecided, self.deaf) = (false, false);
        let mut given = decision.is_some();
        if let Err(NotUsed { members }) = self.link.renew(decision) {
            given = false;
            let _ = self.link.renew(None);
            if let Some((connector, server)) = self.authority {
                connector.authorization_not_used(server, &members);
            }
        }
        if let Some(keeping) = &mut self.keeping {
            keeping.decided(given);
        }
        self.renewed |= given;
        if given {
            self.same_listing_authorization = false;
        }
        given
    }

    /// Hand one message to the link. Afterwards there may be something to hear again. Not over one
    /// that fell behind, because nobody would read what becomes of it.
    async fn hand_over(&mut self, outgoing: Outgoing) -> Result<(), Failure> {
        if self.behind {
            return Err(Failure::NotSent);
        }
        let deaf = std::mem::take(&mut self.deaf);
        let sent = self.link.send(outgoing).await;
        // Then nothing can come because of it.
        self.deaf = deaf && sent == Err(Failure::NotSent);
        sent
    }

    pub fn same_listing_authorization(&self) -> bool {
        self.same_listing_authorization
    }

    /// Whether the followed task went on with new authorization.
    pub fn renewed(&self) -> bool {
        self.renewed
    }

    /// Whether to send the message again that failed so, for one that has no outputs. Notifications
    /// are ignored meanwhile.
    pub async fn may_repeat(&mut self, failure: &Failure, stage: Stage, attempt: usize) -> bool {
        if !self.demand(failure, stage, attempt) {
            return false;
        }
        loop {
            // No request has the id 0.
            match self.next(0).await {
                Step::Authorized(given) => return given,
                _ if self.gone => return false,
                _ => {}
            }
        }
    }

    /// What this invocation can answer.
    pub fn offers(&self, revision: Revision) -> Offers {
        let answering = self.answering.as_ref();
        let answering = answering.filter(|a| !a.shared || revision == Revision::Modern2026);
        answering.map(|answering| answering.offers).unwrap_or_default()
    }

    /// The 2025-11-25 session is open. From now on changes of folders are reported.
    pub fn opened(&mut self) {
        let roots = self.offers(Revision::Legacy2025).roots;
        if let Some(answering) = &self.answering
            && roots.is_some_and(|roots| roots.reports_changes)
        {
            self.changed = Some(answering.by.changed());
        }
    }

    /// Put a question from the latest message to whoever answers. `None` when nobody was named.
    pub fn ask_client(
        &mut self,
        need: Need,
        params: Option<JsonValue>,
    ) -> Option<Work<'a, Option<JsonObject>>> {
        let question = self.question(need, params)?;
        Some(self.answering.as_ref()?.by.ask(question))
    }

    fn question(&mut self, need: Need, params: Option<JsonValue>) -> Option<Question> {
        let server = self.answering.as_ref()?.server.clone();
        let mark = MARKS.fetch_add(1, Ordering::Relaxed);
        Some(Question { mark, server, origin: self.asker().origin, need, params })
    }

    /// Completes when the client need not wait for notices about addresses, and says whether it
    /// goes on.
    pub fn go_on(&self) -> Work<'a, bool> {
        match &self.answering {
            Some(answering) => answering.by.go_on(answering.server),
            None => Box::pin(std::future::ready(false)),
        }
    }

    /// The error `-32042` came. Only what is heard from now on completes its elicitations.
    pub fn begin_round(&mut self) {
        self.completed.begin_round();
    }

    /// Whether the server said in this round, and never before, that this one is complete.
    pub fn is_complete(&self, elicitation: &str) -> bool {
        self.completed.holds(elicitation)
    }

    /// Whether nothing can be sent any more. An answer that would only be sent is then worth
    /// nothing.
    pub fn is_gone(&self) -> bool {
        self.gone
    }

    /// Whether what the server keeps for this connection ends with it.
    pub fn ends(&self) -> bool {
        self.link.ends_session()
    }

    /// Answer a request of a 2025-11-25 server, or ask whoever can. What becomes of a reply says
    /// nothing about the call. A lost connection shows itself in `receive`.
    async fn serve(&mut self, request: JsonValue) {
        let replies = self.replies(request);
        self.reply(replies).await;
    }

    /// Send what is due, and wait for nothing that becomes of it.
    async fn reply(&mut self, replies: Vec<Outgoing>) {
        // Over HTTP a reply is a POST of its own, and an error about it is the response to that.
        let is_http = matches!(self.authority, Some((_, Server::Url(_))));
        for reply in replies {
            let (mark, replied) = (reply.mark, self.replied);
            self.replied |= reply.answers.is_some() && !is_http;
            let first = match (mark, &mut self.keeping) {
                (Some(mark), Some(keeping)) => keeping.leaves(mark),
                _ => false,
            };
            if self.hand_over(reply).await != Err(Failure::NotSent) {
                continue;
            }
            // No byte of it left, so nobody can have it or say anything about it.
            self.replied = replied;
            if let (true, Some(mark), Some(keeping)) = (first, mark, &mut self.keeping) {
                keeping.never_left(mark);
            }
        }
    }

    /// Of a question that is taken back nothing is said, unless the session stays. No more is held
    /// for that than questions may wait. A refusal beyond that is said now, because what stops the
    /// work has left before. Somebody's answer never comes here: it stays with its task
    /// ([`Kept::answer`]).
    fn say_or_hold(&mut self, replies: Vec<Outgoing>) -> Vec<Outgoing> {
        if !self.takes_back {
            return replies;
        }
        let Room { questions, bytes } = self.room();
        let held = self.unsaid.iter().map(|reply| reply.message.len());
        let mut free = bytes.saturating_sub(held.fold(0, usize::saturating_add));
        let mut now = Vec::new();
        for reply in replies {
            match free.checked_sub(reply.message.len()) {
                Some(left) if self.unsaid.len() < questions => {
                    free = left;
                    self.unsaid.push(reply);
                }
                _ => now.push(reply),
            }
        }
        now
    }

    /// What is sent at once. The rest follows when somebody answered.
    fn replies(&mut self, request: JsonValue) -> Vec<Outgoing> {
        let offers = self.offers(Revision::Legacy2025);
        let free = self.free();
        if let Some(keeping) = &mut self.keeping
            && let Some(replies) = keeping.answer(&request, free, self.takes_back)
        {
            return match replies {
                Ok(replies) => self.say_or_hold(replies),
                Err(NoRoom) if self.refuse_task_result => {
                    vec![ask::reply(&request, Err(-32603))]
                }
                Err(NoRoom) => {
                    self.has_no_room();
                    Vec::new()
                }
            };
        }
        let refused = || ask::decline(&request, &offers).into_iter().collect();
        let (need, as_task) = match ask::serve(&request, &offers) {
            Some(Served::Put { .. }) if self.takes_back => return self.say_or_hold(refused()),
            Some(Served::Put { need, as_task }) => (need, as_task),
            Some(Served::Reply(reply)) => return vec![reply],
            None => return Vec::new(),
        };
        if !self.has_room(&request) {
            return refused();
        }
        let params = request.get("params").map(|params| params.to_owned());
        if self.keeping.is_none() {
            let question = self.question(need, params);
            let Some((question, answering)) = question.zip(self.answering.as_ref()) else {
                return refused();
            };
            let (mark, asker) = (question.mark, Asker { origin: question.origin.clone() });
            let work = answering.by.ask(question);
            self.questions.0.push(Open { request, mark, need, asker, work });
            return Vec::new();
        }
        let question = self.question(need, params);
        let Some((question, keeping)) = question.zip(self.keeping.as_mut()) else {
            return refused();
        };
        if as_task {
            let handle = keeping.begin(&request, question);
            return handle.map_or_else(refused, |handle| vec![handle]);
        }
        keeping.put(request, question);
        Vec::new()
    }

    /// A question about a task cannot wait. The session does not stay for anything any more, not
    /// even for work that was handed out: with that question open it would wait for ever.
    fn has_no_room(&mut self) {
        (self.crowded, self.leaves) = (true, false);
        if !self.open {
            self.link.on_drop(self.parting());
        }
    }

    /// Whether the invocation ended because a question about a task found no room.
    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    /// How much may wait at once.
    pub fn room(&self) -> Room {
        self.answering.as_ref().map(|answering| answering.by.room()).unwrap_or_default()
    }

    /// How many bytes may still wait.
    fn free(&self) -> usize {
        let kept = self.keeping.as_ref().map_or(0, Keeping::bytes);
        self.room().bytes.saturating_sub(self.questions.bytes().saturating_add(kept))
    }

    /// Whether one more question of the server may wait. A task counts until its time has passed.
    fn has_room(&self, request: &JsonValue) -> bool {
        let kept = self.keeping.as_ref().map_or(0, Keeping::len);
        self.questions.len() + kept < self.room().questions && request.text().len() <= self.free()
    }

    /// The server needs no answer to its request any more. Its ids are not ours.
    fn withdraw(&mut self, message: &JsonObject) {
        let method = message.value().get("method").and_then(|method| method.as_str());
        if method.as_deref() == Some("notifications/cancelled")
            && let Some(id) = message.value().at("/params/requestId")
        {
            let id = id.to_owned();
            let is_meant = |own: JsonRef<'_>| own.to_owned().semantic_eq(&id) == Some(true);
            let reason = message.value().at("/params/reason").and_then(|reason| reason.as_str());
            let by = self.answering.as_ref().map(|answering| answering.by);
            let tell = |mark| {
                if let (Some(by), Some(reason)) = (by, &reason) {
                    by.withdrawn(mark, reason);
                }
            };
            self.questions.withdraw(is_meant, tell);
            // A request that was answered with a task is over. Only `tasks/cancel` ends the task.
            if let Some(keeping) = &mut self.keeping {
                keeping.withdraw(is_meant, tell);
            }
            // The host was told before that these had lapsed.
            self.unsaid.retain(|reply| {
                let reply = JsonValue::parse(reply.message.clone());
                !reply.is_ok_and(|reply| reply.get("id").is_some_and(is_meant))
            });
        }
    }

    pub fn common(&self) -> &Arc<Common> {
        &self.common
    }

    /// An id for one request, never used before in the session. A progress token repeats it.
    pub fn reserve(&self) -> u64 {
        self.common.reserve()
    }

    /// The request with this id may be answered with the handle of a task.
    pub fn expect_task(&mut self, call: u64, can_cancel: bool) {
        let (cancel, offers) = (self.reserve(), self.offers(Revision::Legacy2025));
        let awaited = Awaited { call, cancel, offers, kept: Kept::default() };
        self.held = Some(can_cancel.then_some(Parting::AfterAnswer(awaited)));
    }

    /// From now on a drop cancels this task, whatever is open. Of a server that cannot cancel, the
    /// host is told the id then.
    pub fn follow_task(&mut self, task: &str, state: &JsonValue, can_cancel: bool) {
        self.renewed = false;
        self.followed = Some(Followed { id: task.to_owned(), status: None, message: None });
        self.task_is(state);
        let parting = Parting::Send(Outgoing::cancelling_task(self.reserve(), task));
        self.held = Some(can_cancel.then_some(parting));
        self.link.on_drop(self.parting());
    }

    /// The server named this state of the followed task.
    pub fn task_is(&mut self, state: &JsonValue) {
        let status = state.get("status").and_then(|status| status.as_str());
        if let (Some(followed), Some(status)) = (&mut self.followed, status) {
            followed.status = Some(status.into_owned());
            let message = state.get("statusMessage").and_then(|message| message.as_str());
            followed.message = message.map(|message| message.into_owned());
        }
    }

    /// The followed task, as the server named it last.
    pub fn followed(&self) -> Option<&Followed> {
        self.followed.as_ref()
    }

    /// The client gives up. No drop cancels the task, and the host is told that it is left. The
    /// task goes on in this session, unless the server called it cancelled.
    pub fn give_task_up(&mut self) -> Option<Followed> {
        let left = self.tell_left();
        self.leaves = !self.crowded && left.as_ref().is_some_and(|task| !task.is_cancelled());
        self.leave_task();
        left
    }

    /// Cancel the followed task, if the server can do that, and read what became of it. Whether the
    /// server said that it is cancelled. From the sending on, a drop sends nothing more and tells
    /// the host of the task.
    pub async fn cancel_task(&mut self, limit: Work<'_, ()>) -> bool {
        // An answer could let the tool go on, so none is given unless the task goes on anyway.
        self.takes_back = true;
        let offers = self.offers(Revision::Legacy2025);
        self.unsaid = self.questions.settle(&offers);
        self.unsaid.extend(self.keeping.iter_mut().flat_map(|keeping| keeping.settle(&offers)));
        let can_cancel = matches!(self.held.replace(None), Some(Some(_)));
        let task = self.followed.as_ref().map(|followed| wire::task_params(&followed.id));
        if let Some(params) = task.filter(|_| can_cancel) {
            let asked =
                self.ask_within(Revision::Legacy2025, "tasks/cancel", &params, Vec::new(), limit);
            if let Some(Answer::Result(state)) = asked.await {
                self.task_is(&state);
            }
        }
        self.followed.as_ref().is_some_and(Followed::is_cancelled)
    }

    /// The caller has the handle. The task is the caller's now, and goes on in this session.
    pub fn hand_task_over(&mut self) {
        self.leaves = true;
        self.leave_task();
    }

    /// The task has ended, or somebody else sees to it now. No drop cancels it any more.
    pub fn leave_task(&mut self) {
        self.followed = None;
        self.held = None;
        self.link.on_drop(self.parting());
    }

    /// What a drop does while no request is open.
    fn parting(&self) -> Option<Parting> {
        match &self.held {
            Some(held) => held.clone(),
            None if self.leaves => Some(Parting::Leave),
            // Nobody takes work back here, so the server still gets its last answers.
            None => self.stays.then(|| Parting::AnswerFirst(Vec::new(), None)),
        }
    }

    /// The next request is `resources/subscribe` for this address. What is withdrawn, and when, is
    /// decided when the session is dropped.
    pub fn subscribing(&mut self, address: &JsonValue, shared: bool) {
        let params = json::object([("uri", address.text().into_owned())]);
        let message = wire::request(self.reserve(), "resources/unsubscribe", &params);
        let address = key(address);
        self.common.enter(&address);
        self.subscribed = Some(Subscription {
            address,
            open: None,
            shared,
            stands: false,
            lost: false,
            withdrawal: Outgoing::new(message, legacy_fields()),
        });
    }

    /// The subscription stands. It ends with this invocation, or `kept` with the session.
    pub fn subscribed(&mut self, address: &JsonValue, kept: bool) {
        if kept {
            self.common.keep(&key(address));
        }
        if let Some(subscription) = &mut self.subscribed {
            subscription.stands = true;
        }
    }

    /// Whether no open invocation in this session needs the subscription to this address. Then the
    /// `resources/unsubscribe` that follows has its place in the order.
    pub fn may_unsubscribe(&mut self, address: &JsonValue) -> bool {
        let address = key(address);
        self.common.unneeded(&address, || self.link.take_place(&address))
    }

    /// A bound `resources/unsubscribe` succeeded.
    pub fn unsubscribed(&mut self, address: &JsonValue) {
        self.common.withdrawn(&key(address));
    }

    /// Nobody waits for this request any longer. A 2025-11-25 server is told by a message on every
    /// transport.
    pub async fn abandon(&mut self, id: u64) {
        self.over();
        self.given_up.insert(id);
        // Not for a question about a followed task, which goes on.
        self.takes_back |= self.held.is_none();
        let _ = self.hand_over(Outgoing::giving_up(id)).await;
    }

    /// The latest request is over, so nothing cancels it. A followed task still has its own end.
    fn over(&mut self) {
        if let Some(Some(Parting::AfterAnswer(_))) = self.held {
            self.held = None;
        }
        if let Some(subscription) = &mut self.subscribed {
            subscription.open = None;
        }
        self.open = false;
        self.link.on_drop(self.parting());
    }

    /// This link reads nothing more, and the session stands. What the server still does for this
    /// invocation is withdrawn on dropping, like at any other end that the client chooses: an open
    /// call, and a subscription. A handle that did not come is not waited for.
    fn fell_behind(&mut self) {
        (self.deaf, self.gone, self.behind) = (true, true, true);
        if self.held.is_some() {
            self.over();
        }
    }

    /// Whether this link lost messages in a session that stands.
    pub fn is_behind(&self) -> bool {
        self.behind
    }

    /// Whether anything that may belong to the latest request came before its answer. The server
    /// had then begun, so a rejection proves less.
    pub fn heard(&self) -> bool {
        self.heard
    }

    /// Whether the message that was read last came after a redirect.
    pub fn redirected(&self) -> bool {
        self.link.redirected()
    }

    /// Send a request under an id from [`Self::reserve`].
    pub async fn send(
        &mut self,
        id: u64,
        revision: Revision,
        method: &str,
        params: &str,
        fields: Vec<(String, String)>,
    ) -> Result<(), Failure> {
        self.speaking = Some(revision);
        self.method = Some(method.to_owned());
        if method == "tools/list" {
            self.same_listing_authorization = true;
        }
        self.heard = false;
        self.open = true;
        self.latest = id;
        self.replied_before |= std::mem::take(&mut self.replied);
        self.listens = method == "subscriptions/listen";
        // `initialize` must not be cancelled (`basic/utilities/cancellation`).
        if method != "initialize" {
            if let Some(subscription) = &mut self.subscribed {
                subscription.open = Some(id);
                // A connection of its own ends with the invocation, and the cancellation is enough.
                subscription.stands = subscription.shared;
                subscription.lost = false;
            }
            self.link.on_drop(self.held.clone().unwrap_or(Some(Parting::Cancel(id))));
        }
        let fields = match revision {
            Revision::Legacy2025 if method != "initialize" => legacy_fields(),
            _ => fields,
        };
        let message = wire::request(id, method, params);
        let (answers, withdraws) =
            (self.answers.take(), self.takes_back && method == "tasks/cancel");
        let outgoing = Outgoing { answers, withdraws, ..Outgoing::new(message, fields) };
        let sent = self.hand_over(outgoing).await;
        if let Err(failure) = &sent {
            // There is no request that a cancellation could name.
            self.over();
            self.unmade(failure);
        }
        sent
    }

    /// What a failed `resources/subscribe` leaves behind. Only a lost one may have worked.
    fn unmade(&mut self, failure: &Failure) {
        if let Some(subscription) = &mut self.subscribed {
            subscription.stands &= *failure == Failure::Lost;
        }
    }

    /// Send a notification of 2025-11-25.
    pub async fn notify(&mut self, method: &str) -> Result<(), Failure> {
        let message = wire::notification(method, None);
        self.hand_over(Outgoing::new(message, legacy_fields())).await
    }

    /// Send a notification and wait for what can be learned of it: the one that a caller names, or
    /// the one that opens the session. `params` is an object.
    pub async fn tell(&mut self, method: &str, params: Option<&JsonValue>) -> Result<(), Failure> {
        self.method = Some(method.to_owned());
        let params = params.filter(|params| params.view().is_empty() != Some(true));
        let text = params.map(|params| params.text());
        let message = wire::notification(method, text.as_deref());
        self.deaf = false;
        self.link.deliver(Outgoing::new(message, legacy_fields())).await
    }

    /// Read until the answer to `id`, or the next notification. Whether a notification is evidence
    /// or an output is for the caller of this function to say. It may go on reading after the
    /// answer.
    pub async fn next(&mut self, id: u64) -> Step {
        let mut never: Work<'_, ()> = Box::pin(std::future::pending());
        loop {
            if let Some(step) = self.next_until(id, &mut never).await {
                return step;
            }
        }
    }

    /// Like [`Self::next`], but `None` once `wait` completes first. A message that is already there
    /// wins, but no more than [`MOST_EAGER`] in a row. A reply that was begun is sent to its end.
    /// Meanwhile questions of the server are put to whoever answers, and their answers sent.
    ///
    /// **When the link has nothing more to report, everything else goes on.** Then this completes
    /// with `wait` or with a decision of the host, and with nothing else. A caller that waits for a
    /// message has to stop at [`Step::Idle`] and at a failure.
    pub async fn next_until(&mut self, id: u64, wait: &mut Work<'_, ()>) -> Option<Step> {
        loop {
            if self.stays && self.is_over() {
                return None;
            }
            let happened = {
                let mut receiving = if self.deaf { None } else { Some(self.link.receive()) };
                let undecided = self.undecided;
                let (eager, questions) = (&mut self.eager, &mut self.questions);
                let keeping = &mut self.keeping;
                let (changed, renewing) = (&mut self.changed, &mut self.renewing);
                poll_fn(|cx| {
                    if *eager == MOST_EAGER {
                        cx.waker().wake_by_ref();
                    } else if let Some(receiving) = &mut receiving
                        && let Poll::Ready(received) = receiving.as_mut().poll(cx)
                    {
                        *eager += 1;
                        return Poll::Ready(Happened::Received(received));
                    }
                    *eager = 0;
                    if wait.as_mut().poll(cx).is_ready() {
                        return Poll::Ready(Happened::Over);
                    }
                    if let Some(work) = renewing.as_mut()
                        && let Poll::Ready(decision) = work.as_mut().poll(cx)
                    {
                        return Poll::Ready(Happened::Decided(decision));
                    }
                    if let Poll::Ready(reply) = questions.poll(cx) {
                        return Poll::Ready(Happened::Due(vec![reply]));
                    }
                    if let Some(keeping) = keeping.as_mut()
                        && let Poll::Ready(replies) = keeping.poll(cx, undecided)
                    {
                        return Poll::Ready(Happened::Due(replies));
                    }
                    match changed.as_mut() {
                        Some(changed) => changed.as_mut().poll(cx).map(|()| Happened::Changed),
                        None => Poll::Pending,
                    }
                })
                .await
            };
            let received = match happened {
                Happened::Received(received) => received,
                Happened::Over => return None,
                Happened::Decided(decision) => {
                    self.renewing = None;
                    let given = self.renew(decision);
                    if self.ask_waiting() {
                        continue;
                    }
                    return Some(Step::Authorized(given));
                }
                Happened::Due(replies) => {
                    self.reply(replies).await;
                    continue;
                }
                Happened::Changed => {
                    let _ = self.notify("notifications/roots/list_changed").await;
                    self.opened();
                    continue;
                }
            };
            let (message, on, status) = match received {
                Received::Message { message, on, status } => (message, on, status),
                Received::Paused { status, challenges, attempt } => {
                    self.refused(&Failure::Unauthorized { status, challenges }, attempt);
                    continue;
                }
                Received::Behind => {
                    self.fell_behind();
                    return Some(Step::Answer(Answer::Failed(Failure::Lost)));
                }
                // The open request gets no answer then.
                Received::Idle if self.open => {
                    self.unmade(&Failure::Lost);
                    self.over();
                    return Some(Step::Answer(Answer::Failed(Failure::Lost)));
                }
                Received::Idle => {
                    self.deaf = true;
                    return Some(Step::Idle);
                }
                Received::Taken(mark) => {
                    if let Some(keeping) = &mut self.keeping {
                        keeping.taken(mark);
                    }
                    continue;
                }
                // A failure of a request that was given up earlier.
                Received::Failed { on: Some(on), .. } if on != id => continue,
                Received::Failed { on, failure } => {
                    // A second answer that says no more says nothing about the subscription.
                    if self.open {
                        self.unmade(&failure);
                    }
                    if on.is_none() {
                        (self.deaf, self.gone) = (true, true);
                        self.subscribed.iter_mut().for_each(|own| own.lost = true);
                    }
                    self.over();
                    return Some(Step::Answer(Answer::Failed(failure)));
                }
                Received::Finished { on, .. } if on != id => continue,
                Received::Finished { message, .. } => {
                    self.over();
                    return Some(match message.as_object() {
                        Ok(message) => Step::Finished(message),
                        Err(_) => Step::Answer(Answer::Failed(Failure::Lost)),
                    });
                }
            };
            let Ok(object) = message.as_object() else {
                self.heard = true;
                continue;
            };
            let (Ok(method), Ok(message_id)) = (object.member("method"), object.member("id"))
            else {
                return Some(Step::Answer(Answer::Failed(Failure::Lost)));
            };
            match (method, message_id) {
                // It came on the stream of another request, which decides under 2026-07-28 only. A
                // 2025-11-25 server may send any message on any stream, and sends it once.
                (Some(_), None)
                    if self.speaking == Some(Revision::Modern2026)
                        && on.is_some_and(|on| on != id)
                        && !self.is_progress(&object) => {}
                // A 2026-07-28 server has no requests of its own, so the id is one of ours.
                (Some(method), None)
                    if self.listens
                        && method.view().as_str().as_deref() == Some("notifications/cancelled")
                        && object
                            .value()
                            .at("/params/requestId")
                            .and_then(|request| request.as_number()?.to_u64())
                            == Some(id) =>
                {
                    // Nothing is left that this client could cancel.
                    self.over();
                    return Some(Step::Finished(object));
                }
                (Some(_), None) => {
                    self.heard = true;
                    self.begun |= self.is_progress(&object);
                    if self.speaking == Some(Revision::Legacy2025) {
                        self.withdraw(&object);
                        self.completed.hear(&object);
                    }
                    return Some(Step::Notification(object));
                }
                // A 2026-07-28 server sends no requests, and none is answered.
                (Some(_), Some(_))
                    if self.to_client || self.speaking == Some(Revision::Modern2026) =>
                {
                    self.heard = true;
                }
                (Some(_), Some(_)) => {
                    self.serve(message).await;
                    // Whoever takes the work back still waits for what becomes of it.
                    if self.crowded && !self.takes_back {
                        (self.stopped, self.gone) = (true, true);
                        return Some(Step::NoRoom);
                    }
                }
                (None, answered) => {
                    let ours = match answered.filter(|value| value.kind() != JsonKind::Null) {
                        Some(value) => {
                            let answered = value.view().as_number().and_then(|n| n.to_u64());
                            if let Some(answered) = answered {
                                // The late answer to a request that was given up.
                                self.given_up.remove(&answered);
                            }
                            answered == Some(id)
                        }
                        // The other side could not read an id.
                        None => object.value().get("error").is_some() && self.is_meant(on, id),
                    };
                    if !ours && self.is_stray(&object, on) {
                        self.heard = true;
                        if let Some(host) = self.host {
                            host.stray_error(self.authority.map(|(_, server)| server), &object);
                        }
                    }
                    if ours && self.open {
                        self.over();
                        self.replied_before = false;
                        let answer = read_answer(&object, status);
                        if let (Answer::Error { .. }, Some(subscription)) =
                            (&answer, &mut self.subscribed)
                        {
                            subscription.stands = false;
                        }
                        return Some(Step::Answer(answer));
                    }
                }
            }
        }
    }

    /// Whether a session that stays has nothing left to do.
    fn is_over(&self) -> bool {
        self.keeping.as_ref().is_none_or(|keeping| {
            let is_done = self.deaf && !self.undecided && !keeping.is_awaited();
            is_done || keeping.is_over()
        })
    }

    /// Whether an error without an id is about the request with this id: because of the stream that
    /// it came on, or because nothing else is without an answer.
    fn is_meant(&self, on: Option<u64>, id: u64) -> bool {
        match on {
            Some(on) => on == id,
            None => self.open && self.given_up.is_empty() && !self.may_be_a_reply(),
        }
    }

    /// Whether the server may not have dealt with somebody's answer yet.
    fn may_be_a_reply(&self) -> bool {
        self.replied || self.replied_before
    }

    /// Whether this is such an error and nobody can tell which message it is about.
    fn is_stray(&mut self, message: &JsonObject, on: Option<u64>) -> bool {
        let has_id = message.value().get("id").is_some_and(|id| id.kind() != JsonKind::Null);
        if has_id || message.value().get("error").is_none() {
            return false;
        }
        // Its stream says what it is about.
        if let Some(on) = on {
            self.given_up.remove(&on);
            return false;
        }
        // The only one is a request that was given up, and now it was answered.
        if !self.open && self.given_up.len() == 1 && !self.may_be_a_reply() {
            self.given_up.clear();
            return false;
        }
        true
    }

    /// Send a request and wait for its answer, ignoring notifications.
    async fn ask(
        &mut self,
        revision: Revision,
        method: &str,
        params: &str,
        fields: Vec<(String, String)>,
    ) -> Answer {
        let id = self.reserve();
        if let Err(failure) = self.send(id, revision, method, params, fields).await {
            return Answer::Failed(failure);
        }
        loop {
            if let Step::Answer(answer) = self.next(id).await {
                return answer;
            }
        }
    }

    /// Send a request and wait for its answer, ignoring notifications. `None` once `limit`
    /// completes first. An answer that is already there wins, and a later one is ignored.
    pub async fn ask_within(
        &mut self,
        revision: Revision,
        method: &str,
        params: &str,
        fields: Vec<(String, String)>,
        mut limit: Work<'_, ()>,
    ) -> Option<Answer> {
        let answer = within(self.ask(revision, method, params, fields), &mut limit).await;
        if answer.is_none() {
            self.given_up.insert(self.latest);
            if method == "server/discover" {
                // `initialize` must come first for a legacy server, so nothing cancels the trial.
                self.link.on_drop(None);
            }
        }
        answer
    }
}

/// What arrived while waiting for an answer.
pub enum Step {
    Notification(JsonObject),
    Answer(Answer),
    /// The server ended a listen on purpose, by this notification and without an answer.
    Finished(JsonObject),
    /// The host decided, and whether it gave new authorization. It may have been asked for
    /// something that the caller of the function does not know of.
    Authorized(bool),
    /// No message can arrive before something is sent.
    Idle,
    /// A question about a task found no room, and the session ends.
    NoRoom,
}

fn read_answer(message: &JsonObject, status: Option<u16>) -> Answer {
    match (message.member("result"), message.member("error")) {
        (Ok(Some(result)), Ok(None)) => Answer::Result(result),
        (Ok(None), Ok(Some(error))) => match error.as_object() {
            Ok(error) => Answer::Error {
                code: error
                    .member("code")
                    .ok()
                    .flatten()
                    .and_then(|code| code.view().as_number().and_then(|code| code.to_i64())),
                error,
                status,
            },
            Err(_) => Answer::Failed(Failure::Lost),
        },
        _ => Answer::Failed(Failure::Lost),
    }
}

#[cfg(all(test, feature = "native"))]
#[test]
fn a_private_tool_listing_expires_when_the_link_uses_new_authorization() {
    struct Peer;
    impl Link for Peer {
        fn send(&mut self, _: Outgoing) -> Work<'_, Result<(), Failure>> {
            Box::pin(async { Ok(()) })
        }
        fn receive(&mut self) -> Work<'_, Received> {
            unreachable!()
        }
        fn on_drop(&mut self, _: Option<Parting>) {}
        fn renew(&mut self, authorization: Option<Fields>) -> Result<(), NotUsed> {
            if authorization.is_some_and(|fields| fields.is_empty()) {
                Err(NotUsed { members: vec![] })
            } else {
                Ok(())
            }
        }
    }
    let mut peer = Peer;
    let mut session = Session::new(&mut peer, Arc::new(Common::default()));
    let send = |session: &mut Session<'_>, method: &str| {
        let request = session.send(session.reserve(), Revision::Modern2026, method, "{}", vec![]);
        crate::run::block_on(request).unwrap();
    };
    assert!(!session.same_listing_authorization());
    send(&mut session, "tools/list");
    send(&mut session, "tools/call");
    assert!(!session.renew(None));
    assert!(!session.renew(Some(vec![])));
    assert!(session.same_listing_authorization());
    assert!(session.renew(Some(vec![("X-Local".into(), "test".into())])));
    send(&mut session, "tools/call");
    assert!(!session.same_listing_authorization());
    send(&mut session, "tools/list");
    assert!(session.same_listing_authorization());
}
